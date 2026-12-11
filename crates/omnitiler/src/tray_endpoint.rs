use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::Duration;
use std::time::Instant;

use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::{Header, Message, Sequence};
use zbus::object_server::SignalEmitter;
use zbus::{MatchRule, message::Type};

use crate::tray::{DbusMenu, StatusNotifierItem, TrayProjection};

pub const SERVICE: &str = "com.omnitiler.Tray";
pub const OBJECT: &str = "/com/omnitiler/Tray";
pub const INTERFACE: &str = "com.omnitiler.Tray1";
pub const METHOD: &str = "PublishSnapshot";
pub const KWIN_SERVICE: &str = "org.kde.KWin";
const OWNER_HISTORY_CAPACITY: usize = 64;
const NAME_HAS_NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";
const KWIN_RECONFIGURE_PATH: &str = "/KWin";
const KWIN_RECONFIGURE_METHOD: &str = "reconfigure";
const WATCHER_REGISTRATION_ATTEMPTS: usize = 3;
const WATCHER_REGISTRATION_RETRY_DELAY: Duration = Duration::from_millis(100);
const STATUS_NOTIFIER_WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const STATUS_NOTIFIER_WATCHER_OBJECT: &str = "/StatusNotifierWatcher";
const STATUS_NOTIFIER_WATCHER_INTERFACE: &str = "org.kde.StatusNotifierWatcher";
const REGISTER_STATUS_NOTIFIER_ITEM: &str = "RegisterStatusNotifierItem";
const MAX_GENERATION_HISTORY: usize = 256;

pub const TRAY_SCHEMA: i32 = 2;
/// Maximum accepted workspace scope length. The scope is a live KWin
/// backing-desktop id, never logged; the bound keeps retained state bounded.
pub const MAX_SCOPE_LEN: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub generation: String,
    pub revision: i32,
    pub enabled: bool,
    pub current_scope: String,
    pub tiled: bool,
    pub default_tiled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateView {
    pub owner: bool,
    pub snapshot: Option<Snapshot>,
    pub refreshed_at: Option<u64>,
    pub current: bool,
}

#[derive(Debug, zbus::DBusError, PartialEq, Eq)]
#[zbus(prefix = "com.omnitiler.Tray1")]
pub enum TrayError {
    InvalidSnapshot(String),
    UnauthorizedPublisher,
    EmissionFailed(String),
}

#[derive(Debug, Default)]
pub struct TrayState {
    owner: Option<String>,
    generation: Option<String>,
    revision: Option<i32>,
    ordering_conflicted: bool,
    /// Row Q one-shot: after poison recovery the next fresh identical
    /// replay repeats the same generation/revision (KWin only bumps
    /// revision on change), which the ordinary equal-revision fence would
    /// refuse once the retained snapshot is gone. Allows exactly one
    /// same-generation same-revision acceptance; any other
    /// generation/revision still follows the ordinary fences. Cleared on
    /// accept or owner epoch change.
    poison_same_revision_once: bool,
    snapshot: Option<Snapshot>,
    refreshed_at: Option<u64>,
    retired_generations: VecDeque<String>,
    quarantined_generations: VecDeque<String>,
    /// Diagnostic-only failure memory (see [`TrayDiagTracker`]). It gates
    /// stderr records only and is never read by authorization, acceptance,
    /// ordering, freshness, or view logic.
    diag: TrayDiagTracker,
}

impl TrayState {
    pub fn owner_changed(&mut self, owner: Option<&str>) {
        if self.owner.as_deref() != owner {
            self.clear_snapshot();
            self.generation = None;
            self.revision = None;
            self.ordering_conflicted = false;
            self.poison_same_revision_once = false;
            self.retired_generations.clear();
            self.quarantined_generations.clear();
        }
        self.owner = owner.map(str::to_owned);
    }

    // Schema-2 snapshot carries 7 wire args; the arity is the D-Bus contract.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_snapshot(
        &mut self,
        schema: i32,
        generation: String,
        revision: i32,
        enabled: bool,
        current_scope: String,
        tiled: bool,
        default_tiled: bool,
        now_ms: u64,
    ) -> Result<(), TrayError> {
        if schema != TRAY_SCHEMA
            || !valid_generation(&generation)
            || current_scope.len() > MAX_SCOPE_LEN
        {
            return Err(TrayError::InvalidSnapshot(
                "schema or generation is invalid".to_owned(),
            ));
        }

        if self.owner.is_none() {
            return Ok(());
        }

        let incoming = Snapshot {
            generation,
            revision,
            enabled,
            current_scope,
            tiled,
            default_tiled,
        };
        let accept = match self.generation.as_deref() {
            None => true,
            Some(current) if current == incoming.generation => {
                self.revision.is_some_and(|revision| {
                    if self.poison_same_revision_once && incoming.revision == revision {
                        true
                    } else if self.ordering_conflicted {
                        incoming.revision > revision
                    } else {
                        incoming.revision > revision
                            || (incoming.revision == revision
                                && self.snapshot.as_ref() == Some(&incoming))
                    }
                })
            }
            Some(_) => {
                incoming.revision == 0
                    && !self.retired_generations.contains(&incoming.generation)
                    && !self.quarantined_generations.contains(&incoming.generation)
            }
        };

        if accept {
            if let Some(current) = self.generation.as_ref()
                && current != &incoming.generation
            {
                remember_generation(&mut self.retired_generations, current);
            }
            self.generation = Some(incoming.generation.clone());
            self.revision = Some(incoming.revision);
            self.ordering_conflicted = false;
            self.poison_same_revision_once = false;
            self.snapshot = Some(incoming);
            self.refreshed_at = Some(now_ms);
            Ok(())
        } else {
            // C4 option 2: a stale same-generation lower revision is a
            // refusal without state change (snapshot, refreshed_at,
            // revision, and conflict memory all survive). The refusal is
            // still logged by `publish_snapshot_from`.
            if self.generation.as_deref() == Some(incoming.generation.as_str())
                && self
                    .revision
                    .is_some_and(|revision| incoming.revision < revision)
            {
                return Err(TrayError::InvalidSnapshot(
                    "revision is not a valid state transition".to_owned(),
                ));
            }
            let retired_generation = self.retired_generations.contains(&incoming.generation);
            let quarantined_generation =
                self.quarantined_generations.contains(&incoming.generation);
            if !retired_generation && !quarantined_generation {
                self.clear_snapshot();
                if self.generation.as_deref() != Some(incoming.generation.as_str()) {
                    remember_generation(&mut self.quarantined_generations, &incoming.generation);
                }
                self.ordering_conflicted = true;
            }
            Err(TrayError::InvalidSnapshot(
                "revision is not a valid state transition".to_owned(),
            ))
        }
    }

    /// Collects a pre-authentication refusal record through the
    /// change-driven tracker. Returns the line on a first or distinct
    /// refusal, `None` on an identical repeat. Only the fixed reason and the
    /// `i32` revision are carried, so no sender, owner, or raw detail is ever
    /// retained or logged. Diagnostic-only.
    fn collect_early_refusal(&mut self, reason: &'static str, revision: i32) -> Option<String> {
        self.diag
            .failure_line(publish_early_refusal_line(reason, revision))
    }

    pub(crate) fn publish_snapshot_from(
        &mut self,
        publisher: Option<&str>,
        schema: i32,
        snapshot: Snapshot,
        now_ms: u64,
    ) -> (Result<(), TrayError>, Option<String>) {
        // Collection only: every diagnostic line below is returned to the
        // caller and emitted after the state mutex (and, on the D-Bus path,
        // the operation lock) are released. Logging never changes the result.
        // Same-UID session bus callers are trusted: the only authorization is
        // that the sender unique name equals the current org.kde.KWin owner
        // epoch cached from the receive-ordered serving stream (startup
        // baseline plus daemon NameOwnerChanged payloads applied in order;
        // the D-Bus handler additionally resolves the owner as of the
        // request's own receive position). No per-publication bus query, no
        // executable allowlist, no /proc or pidfd bindings. Fail-closed on
        // any mismatch or unknown epoch.
        let Some(publisher) = publisher else {
            let line = self.collect_early_refusal("missing-sender", snapshot.revision);
            return (Err(TrayError::UnauthorizedPublisher), line);
        };
        if !authorized_publisher(self.owner.as_deref(), Some(publisher)) {
            let line = self.collect_early_refusal("not-current-KWin-owner", snapshot.revision);
            return (Err(TrayError::UnauthorizedPublisher), line);
        }

        let before = (
            self.generation.clone(),
            self.revision,
            self.snapshot.clone(),
        );
        let revision = snapshot.revision;
        let enabled = snapshot.enabled;
        let tiled = snapshot.tiled;
        let default_tiled = snapshot.default_tiled;
        // Bounded join identity: the generation token is only carried when it
        // passes the existing protocol validation; otherwise only the `i32`
        // revision is logged, never untrusted text. The clone is bounded
        // (at most 32 bytes) and changes no validation or state. The workspace
        // scope id is never carried (native identifier).
        let logged_generation =
            valid_generation(&snapshot.generation).then(|| snapshot.generation.clone());
        let result = self.publish_snapshot(
            schema,
            snapshot.generation,
            snapshot.revision,
            snapshot.enabled,
            snapshot.current_scope,
            snapshot.tiled,
            snapshot.default_tiled,
            now_ms,
        );
        // Best-effort only: accepted-but-unchanged snapshots are identical
        // resync replays and stay silent. Recovery and suppression live
        // here: a visibly accepted change clears failure memory (the
        // accepted record is the recovery evidence); refusals are
        // change-driven (an identical repeat stays silent); silent
        // duplicates touch neither. Logging never changes the result below.
        let after = (
            self.generation.clone(),
            self.revision,
            self.snapshot.clone(),
        );
        let outcome = publish_outcome_line(
            before != after,
            &result,
            logged_generation.as_deref(),
            revision,
            enabled,
            tiled,
            default_tiled,
        );
        let line = match (&result, outcome) {
            (Ok(()), Some(accepted)) => {
                self.diag.note_accepted_change();
                Some(accepted)
            }
            (Ok(()), None) => None,
            (Err(_), Some(refusal)) => self.diag.failure_line(refusal),
            (Err(_), None) => None,
        };
        (result, line)
    }

    pub fn view(&self, _now_ms: u64) -> StateView {
        // Lifetime freshness: current while the KWin owner epoch stands and
        // a snapshot is retained. Owner loss/teardown revokes immediately
        // via `owner_changed`; elapsed time alone never expires a healthy
        // idle snapshot (that would require recurring republication).
        let current = self.owner.is_some() && self.snapshot.is_some();
        StateView {
            owner: self.owner.is_some(),
            snapshot: self.snapshot.clone(),
            refreshed_at: self.refreshed_at,
            current,
        }
    }

    fn clear_snapshot(&mut self) {
        self.snapshot = None;
        self.refreshed_at = None;
    }

    /// Row Q: poison recovery at the lock boundary. A previous panic under
    /// the state lock leaves the guarded snapshot untrusted, so recovery
    /// clears the served snapshot (forcing `NeedsAttention` until a fresh
    /// publish arrives) and re-arms diagnostic failure memory, while keeping
    /// the owner epoch and generation/revision replay floors so the next
    /// fresh publish is authorized and ordered correctly. Arms a one-shot
    /// same-generation same-revision acceptance for the next fresh identical
    /// replay from the current cached KWin owner (KWin repeats the same
    /// revision until the state changes); all other transitions keep the
    /// ordinary fences, and the one-shot clears on accept or owner epoch
    /// change.
    pub(crate) fn recover_poisoned(&mut self) {
        self.clear_snapshot();
        self.poison_same_revision_once = self.generation.is_some() && self.revision.is_some();
        self.diag = TrayDiagTracker::default();
    }
}

/// Row Q: lock the shared tray state, recovering a poisoned mutex at the
/// boundary instead of panicking. Recovery never serves the pre-poison
/// snapshot (see [`TrayState::recover_poisoned`]); the caller's fresh
/// observation (publish, owner change, or view) then proceeds normally.
pub(crate) fn lock_tray_state(
    state: &Arc<Mutex<TrayState>>,
) -> std::sync::MutexGuard<'_, TrayState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            let mut guard = poison.into_inner();
            guard.recover_poisoned();
            state.clear_poison();
            guard
        }
    }
}

fn valid_generation(generation: &str) -> bool {
    (1..=32).contains(&generation.len())
        && generation
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Fail-closed publisher check: the sender unique name must equal the
/// cached current org.kde.KWin owner epoch (receive-ordered serving
/// stream: startup baseline plus daemon NameOwnerChanged payloads). Any
/// missing value, mismatch, or non-unique name refuses. Same-UID session
/// bus callers are trusted beyond this: no executable allowlist, no /proc
/// or pidfd bindings.
fn authorized_publisher(cached_owner: Option<&str>, publisher: Option<&str>) -> bool {
    let (Some(cached), Some(publisher)) = (cached_owner, publisher) else {
        return false;
    };

    cached == publisher
        && zbus::names::UniqueName::try_from(cached).is_ok()
        && zbus::names::UniqueName::try_from(publisher).is_ok()
}

/// Fail-closed check of a sender against a resolved expected owner (the
/// receive-ordered owner as of the request's own position). The cached
/// epoch is checked separately inside [`TrayState::publish_snapshot_from`].
fn publisher_is_authorized(publisher: &str, expected_owner: Option<&str>) -> bool {
    let Some(expected) = expected_owner else {
        return false;
    };
    expected == publisher && zbus::names::UniqueName::try_from(publisher).is_ok()
}

fn remember_generation(history: &mut VecDeque<String>, generation: &str) {
    if history.iter().any(|known| known == generation) {
        return;
    }
    history.push_back(generation.to_owned());
    while history.len() > MAX_GENERATION_HISTORY {
        history.pop_front();
    }
}

/// Diagnostic-only failure memory. Records the last emitted failure line so
/// that refusal/failure records are change-driven: an identical repeat
/// stays silent, while a different
/// category, reason, or safe snapshot identity produces a different line and
/// logs again. The key is the exact line that would be emitted, so only
/// already-bounded content (fixed labels, `i32` revisions, validated
/// generation tokens, `enabled` labels) is ever retained: no owner, PID, raw
/// failure, or unvalidated generation data is stored. Bounded to a single
/// line. Never consulted by authorization, acceptance, ordering, freshness,
/// registration, signal, retry, or view logic.
#[derive(Clone, Debug, Default)]
struct TrayDiagTracker {
    last_failure_line: Option<String>,
}

impl TrayDiagTracker {
    /// Change-driven gate for failure records. Returns the line on a first
    /// or distinct failure and records it; returns `None` when this exact
    /// line was already reported, keeping identical repeats silent.
    fn failure_line(&mut self, line: String) -> Option<String> {
        if self.last_failure_line.as_deref() == Some(line.as_str()) {
            return None;
        }
        self.last_failure_line = Some(line);
        self.last_failure_line.clone()
    }

    /// Recovery: a visibly accepted state change clears failure memory, so a
    /// later failure logs again. The accepted record itself is the visible
    /// recovery evidence; silent duplicates and refusals never clear.
    fn note_accepted_change(&mut self) {
        self.last_failure_line = None;
    }

    /// Owner epochs bound suppression episodes: a real owner transition
    /// clears failure memory. Idempotent (silent) owner signals never clear.
    fn note_owner_change(&mut self) {
        self.last_failure_line = None;
    }

    /// Signal recovery clears only signal-stage suppression: a successful
    /// signal emission after an `emission-failed` record re-arms that
    /// record. Publish-stage suppression is untouched, so refusal storms
    /// spanning successful signal emissions stay bounded.
    fn note_signal_success(&mut self) {
        if self.last_failure_line.as_deref() == Some(signal_emission_failed_line().as_str()) {
            self.last_failure_line = None;
        }
    }
}

pub(crate) const TRAY_DIAG_PREFIX: &str = "omnitiler:route-diag";
const TRAY_DIAG_COMPONENT: &str = "tray-endpoint";

/// Bounded owner-transition record. Presence transitions only: the raw owner
/// (a D-Bus unique name) is never logged. Returns `None` when nothing
/// changed, keeping idempotent owner signals silent.
fn owner_outcome_line(changed: bool, before_present: bool, after_present: bool) -> Option<String> {
    if !changed {
        return None;
    }
    let outcome = match (before_present, after_present) {
        (false, true) => "acquired",
        (true, false) => "lost",
        (true, true) => "replaced",
        (false, false) => return None,
    };
    Some(format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=owner event=owner-changed outcome={outcome}"
    ))
}

/// Bounded startup owner-query failure record. Query failure is unknown,
/// never authoritative: the tray stays alive unregistered/unowned and
/// recovers via live-confirmed signals or an authenticated publish. Only
/// fixed labels are carried, never the queried identity or transport detail.
fn kwin_startup_query_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=owner event=startup outcome=query-failed"
    )
}

/// Maps an `InvalidSnapshot` message to a bounded refusal reason. Exact match
/// on the two internal literals; anything else degrades to the transition
/// label so refusal text is never echoed.
fn invalid_snapshot_reason(message: &str) -> &'static str {
    if message == "schema or generation is invalid" {
        "invalid-schema-or-generation"
    } else {
        "invalid-transition"
    }
}

/// Bounded publication record. `revision` is a plain `i32` snapshot marker
/// and `enabled`/`tiled`/`defaultTiled` the snapshot state labels;
/// `generation` is only carried when the caller attests it passed the
/// existing protocol validation (`valid_generation`), so unvalidated
/// (possibly attacker-controlled) tokens are omitted and never echoed. The
/// workspace scope id is never carried (native identifier).
/// Accepted identical replays stay silent (`None`); only genuine changes, refusals, and
/// failures produce a line. The generation/revision/enabled/tiled/default
/// tuple is a snapshot-identity join key only: equality with a KWin bridge
/// send line never implies endpoint acceptance and never claims correlation
/// or request ancestry.
fn publish_outcome_line(
    changed: bool,
    result: &Result<(), TrayError>,
    generation: Option<&str>,
    revision: i32,
    enabled: bool,
    tiled: bool,
    default_tiled: bool,
) -> Option<String> {
    match result {
        Ok(()) if changed => {
            let token = generation?;
            Some(format!(
                "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=accepted generation={token} revision={revision} enabled={enabled} tiled={tiled} defaultTiled={default_tiled}"
            ))
        }
        Ok(()) => None,
        Err(TrayError::InvalidSnapshot(message)) => {
            let reason = invalid_snapshot_reason(message);
            match generation {
                Some(token) => Some(format!(
                    "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=refused reason={reason} generation={token} revision={revision} enabled={enabled} tiled={tiled} defaultTiled={default_tiled}"
                )),
                None => Some(format!(
                    "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=refused reason={reason} revision={revision}"
                )),
            }
        }
        Err(TrayError::UnauthorizedPublisher) => Some(format!(
            "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision={revision}"
        )),
        Err(TrayError::EmissionFailed(_)) => Some(format!(
            "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=refused reason=emission-failed revision={revision}"
        )),
    }
}

/// Bounded refusal record for publications rejected before authentication.
/// `reason` must be a fixed label (`missing-sender`,
/// `not-current-KWin-owner`); only the `i32` revision is carried as snapshot
/// identity.
fn publish_early_refusal_line(reason: &'static str, revision: i32) -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=publish event=publish outcome=refused reason={reason} revision={revision}"
    )
}

/// Bounded signal-emission failure record. The transport error is never
/// carried, only the fixed failure category. Describes the failed signal
/// emission only; the publication result stands independently.
fn signal_emission_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=signal event=emit outcome=emission-failed"
    )
}

/// Bounded SNI projection record. Emitted only when the projected status
/// actually changes (the caller gates on the status cache); `status` is one
/// of the fixed `Active`/`Passive`/`NeedsAttention` labels. Describes the
/// emitted signal only, never final panel visibility.
pub(crate) fn status_projected_line(status: &str) -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=projection event=projected outcome={status}"
    )
}

/// Bounded menu projection record. Emitted only when the fresh menu state
/// (scope/tiled/default) actually changes while the SNI status stays put;
/// the scope id is never carried (native identifier), only the typed
/// `tiled`/`defaultTiled` labels. Describes the emitted LayoutUpdated only,
/// never final panel visibility.
pub(crate) fn menu_projected_line(tiled: bool, default_tiled: bool) -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=projection event=projected outcome=menu-updated tiled={tiled} defaultTiled={default_tiled}"
    )
}

/// Bounded service-name acquisition records. The well-known service name is
/// fixed, so no sender or unique name is ever carried. `acquired` is the
/// single-instance win; `taken` is the second instance exiting 0.
fn service_name_acquired_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=acquire outcome=acquired"
    )
}

/// Bounded single-instance record: another tray already owns the name, so
/// this instance exits 0 without serving.
fn service_name_taken_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=acquire outcome=taken"
    )
}

/// Bounded service-name loss record. Terminal: the serving loop exits after
/// emitting it.
fn service_name_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=name event=name-lost outcome=lost"
    )
}

/// Bounded invalid owner-signal args record. The decode error is never
/// carried, only the fixed failure category. The serving loop emits this and
/// continues; a later valid signal re-resolves and reprojects.
fn owner_signal_args_invalid_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=owner event=signal outcome=invalid-args"
    )
}

/// Single-instance decision over a `DoNotQueue` name request. `PrimaryOwner`
/// and `AlreadyOwner` proceed to serve; `Exists` (the `DoNotQueue` taken
/// reply) and `InQueue` (defensive: unreachable with `DoNotQueue`) exit 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameAcquire {
    Acquired,
    Taken,
}

fn classify_name_reply(reply: RequestNameReply) -> NameAcquire {
    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => NameAcquire::Acquired,
        RequestNameReply::Exists | RequestNameReply::InQueue => NameAcquire::Taken,
    }
}

/// Live well-known-name owner query. `Ok(owner)` is the current owner,
/// `Ok(None)` means the name presently has no owner, `Err` is a transport
/// or proxy failure. Never logs: callers carry only fixed labels, never
/// the queried identity.
fn query_name_owner(connection: &Connection, service: &str) -> zbus::Result<Option<String>> {
    let dbus = DBusProxy::new(connection)?;
    let name: zbus::names::BusName<'_> = service
        .try_into()
        .map_err(|_| zbus::Error::Failure("invalid service name".to_owned()))?;
    match dbus.get_name_owner(name) {
        Ok(owner) => Ok(Some(owner.to_string())),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Best-effort tray diagnostic writer. Standard printing panics on a stderr
/// write error, so tray diagnostics use this instead: the write result is
/// discarded and logging can never affect tray behavior. Records go to the
/// inherited stderr. Every launch path retains stderr as its queryable sink:
/// the systemd user unit captures it in the user journal (systemd default),
/// `just dev` tails it into the labeled tray stream and combined dev log,
/// and dogfood on-demand / manual terminal runs inherit it (redirectable).
pub(crate) fn emit_tray_diag(line: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Receive-ordered KWin-owner authority on the serving connection,
/// mirroring the broker admission pattern: an unfiltered armed iterator
/// observes every message in receive order, a drainer thread applies
/// daemon `NameOwnerChanged` payloads in that order, and a publication
/// resolves the owner as of its own request position (waiting until the
/// drainer has processed everything up to it). No per-publication live
/// bus query: the single fallback live fetch exists only while the
/// startup baseline is unknown, exactly like broker admission.
#[derive(Debug)]
struct TrayAuthInner {
    closed: bool,
    baseline_position: Option<Sequence>,
    baseline_unknown: bool,
    baseline_is_recovery: bool,
    owner_history: VecDeque<(Sequence, Option<String>)>,
    owner_history_evicted_through: Option<Sequence>,
    processed_through: Option<Sequence>,
    pending: HashMap<Sequence, Vec<Waker>>,
    requests: HashMap<(String, u32), RequestSlot>,
    next_request_id: u64,
}

#[derive(Debug)]
enum RequestSlot {
    Ticket { id: u64, position: Sequence },
    Ambiguous { outstanding: usize },
}

/// Registration guard for one in-flight publication (broker ticket
/// pattern): the serving wrapper registers the dispatched `Message`
/// (direct receive position) before the generated handler future starts
/// and retains the ticket until that future resolves. A duplicate
/// in-flight sender/serial becomes ambiguous and cannot claim a
/// position (fail closed).
struct TrayRequestTicket {
    auth: Arc<TrayAuth>,
    key: (String, u32),
    id: u64,
}

impl Drop for TrayRequestTicket {
    fn drop(&mut self) {
        let mut guard = self.auth.inner.lock().unwrap_or_else(|e| e.into_inner());
        let remove = match guard.requests.get_mut(&self.key) {
            Some(RequestSlot::Ticket { id, .. }) => *id == self.id,
            Some(RequestSlot::Ambiguous { outstanding }) => {
                *outstanding = outstanding.saturating_sub(1);
                *outstanding == 0
            }
            None => false,
        };
        if remove {
            guard.requests.remove(&self.key);
        }
    }
}

#[derive(Debug)]
struct TrayAuth {
    inner: Mutex<TrayAuthInner>,
    connection_unique: String,
    server_guid: String,
    recovery_lock: async_lock::Mutex<()>,
}

struct PendingWaiter<'a> {
    auth: &'a TrayAuth,
    target: Sequence,
}

impl Future for PendingWaiter<'_> {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut guard = self.auth.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Poll::Ready(false);
        }
        if guard
            .processed_through
            .is_some_and(|processed| processed >= self.target)
        {
            return Poll::Ready(true);
        }
        // Append-if-distinct on every Pending poll (broker pattern): a
        // future repolled with a changed waker (executor/task move)
        // registers the new one, and will_wake dedup keeps repeated
        // polls with the same waker from piling up entries. No
        // per-waiter removal: a shared waker entry may belong to
        // another still-pending waiter.
        let entry = guard.pending.entry(self.target).or_default();
        if !entry.iter().any(|waker| waker.will_wake(cx.waker())) {
            entry.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl TrayAuth {
    fn new(connection_unique: String, server_guid: String) -> Self {
        Self {
            inner: Mutex::new(TrayAuthInner {
                closed: false,
                baseline_position: None,
                baseline_unknown: false,
                baseline_is_recovery: false,
                owner_history: VecDeque::new(),
                owner_history_evicted_through: None,
                processed_through: None,
                pending: HashMap::new(),
                requests: HashMap::new(),
                next_request_id: 0,
            }),
            connection_unique,
            server_guid,
            recovery_lock: async_lock::Mutex::new(()),
        }
    }

    fn is_closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    fn close(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return;
        }
        guard.closed = true;
        let pending: Vec<Waker> = guard.pending.drain().flat_map(|(_, w)| w).collect();
        drop(guard);
        for waker in pending {
            waker.wake();
        }
    }

    fn register_request(self: &Arc<Self>, message: &Message) -> Option<TrayRequestTicket> {
        let key = (
            message.header().sender()?.to_string(),
            message.header().primary().serial_num().get(),
        );
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard.next_request_id = guard.next_request_id.wrapping_add(1);
        let id = guard.next_request_id;
        let position = message.recv_position();
        let slot = match guard.requests.get(&key) {
            None => RequestSlot::Ticket { id, position },
            Some(RequestSlot::Ticket { .. }) => RequestSlot::Ambiguous { outstanding: 2 },
            Some(RequestSlot::Ambiguous { outstanding }) => RequestSlot::Ambiguous {
                outstanding: outstanding.saturating_add(1),
            },
        };
        guard.requests.insert(key.clone(), slot);
        Some(TrayRequestTicket {
            auth: Arc::clone(self),
            key,
            id,
        })
    }

    /// Receive position of the request this handler is serving, or
    /// `None` when the registration is missing or ambiguous.
    fn is_bound_to(&self, connection: &zbus::Connection) -> bool {
        connection
            .unique_name()
            .is_some_and(|name| name.as_str() == self.connection_unique)
            && connection.server_guid().to_string() == self.server_guid
    }

    fn claim_request(&self, header: &Header<'_>) -> Option<Sequence> {
        let key = (
            header.sender()?.to_string(),
            header.primary().serial_num().get(),
        );
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        match guard.requests.get(&key) {
            Some(RequestSlot::Ticket { position, .. }) => Some(*position),
            _ => None,
        }
    }

    async fn wait_for_processed(&self, target: Sequence) -> bool {
        PendingWaiter { auth: self, target }.await
    }

    fn note_selected_owner_change(&self, position: Sequence, new_owner: Option<&str>) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed
            || guard
                .baseline_position
                .is_some_and(|baseline| position <= baseline)
            || guard
                .owner_history
                .back()
                .is_some_and(|(known, _)| *known >= position)
        {
            return false;
        }
        guard
            .owner_history
            .push_back((position, new_owner.map(str::to_owned)));
        if guard.owner_history.len() > OWNER_HISTORY_CAPACITY
            && let Some((evicted, _)) = guard.owner_history.pop_front()
        {
            guard.owner_history_evicted_through = Some(evicted);
        }
        true
    }

    /// A later transition revokes the historical owner. Return the owner
    /// and its position together, so a racing transition cannot attach
    /// a new epoch to the old owner.
    fn owner_at(&self, target: Sequence) -> Option<(Sequence, Option<String>)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard
            .owner_history
            .back()
            .filter(|(position, _)| *position <= target)
            .cloned()
    }

    /// Proven-ordering check for same-request baseline adoption: the
    /// latest entry is exactly the proven one, and no other entry sits
    /// after `target` (a transition between the request and the fallback
    /// reply refuses; a future state is never trusted for an earlier
    /// call).
    fn no_transition_since(
        &self,
        target: Sequence,
        proven_latest: Sequence,
        expected: Option<&str>,
    ) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        // Bounded history: an evicted entry inside (target, proven]
        // would hide a transition (including A->B->A) from the scan
        // below, so the proof refuses instead of trusting the suffix.
        if guard
            .owner_history_evicted_through
            .is_some_and(|evicted| evicted > target)
        {
            return false;
        }
        guard.owner_history.back().is_some_and(|(position, owner)| {
            *position == proven_latest && owner.as_deref() == expected
        }) && !guard
            .owner_history
            .iter()
            .any(|(position, _)| *position > target && *position != proven_latest)
    }

    fn baseline_unknown(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .baseline_unknown
    }

    fn mark_processed(&self, position: Sequence) {
        let wakers: Vec<Waker> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .processed_through
                .is_some_and(|processed| processed >= position)
            {
                return;
            }
            guard.processed_through = Some(position);
            let ready: Vec<Sequence> = guard
                .pending
                .keys()
                .copied()
                .filter(|target| *target <= position)
                .collect();
            ready
                .into_iter()
                .flat_map(|target| guard.pending.remove(&target).unwrap_or_default())
                .collect()
        };
        for waker in wakers {
            waker.wake();
        }
    }

    /// The single recovery baseline established by a handler fallback
    /// (never the startup baseline): its history entry must still be
    /// retained and the drainer must have processed through it, so the
    /// retained ordering proves every transition up to it.
    fn established_recovery_baseline(&self) -> Option<(Sequence, Option<String>)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        if !guard.baseline_is_recovery {
            return None;
        }
        let position = guard.baseline_position?;
        if !guard
            .processed_through
            .is_some_and(|processed| processed >= position)
        {
            return None;
        }
        guard
            .owner_history
            .iter()
            .find(|(known, _)| *known == position)
            .map(|(_, owner)| (position, owner.clone()))
    }

    /// Reuse the established recovery baseline for an earlier request:
    /// proven ordering (no transition since the request, per
    /// `no_transition_since`) shows the baseline owner was already the
    /// owner at the request's position. `publish_locked` revalidates
    /// the same proof under the operation lock, so a real transition
    /// noted after resolution still fails closed.
    fn recovery_baseline_reuse(
        &self,
        target: Sequence,
    ) -> Option<(Option<String>, Sequence, Sequence)> {
        let (position, owner) = self.established_recovery_baseline()?;
        self.no_transition_since(target, position, owner.as_deref())
            .then_some((owner, target, position))
    }

    fn store_baseline(&self, position: Sequence, owner: Option<String>, recovery: bool) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed || guard.baseline_position.is_some() {
            return false;
        }
        guard.baseline_position = Some(position);
        guard.baseline_unknown = false;
        if recovery {
            guard.baseline_is_recovery = true;
        }
        // Insert in receive order: a racing newer signal may already be
        // noted ahead of this reply position; appending behind it would
        // corrupt latest-owner ordering.
        let insert_at = guard
            .owner_history
            .iter()
            .position(|(known, _)| *known > position)
            .unwrap_or(guard.owner_history.len());
        guard.owner_history.insert(insert_at, (position, owner));
        true
    }

    fn mark_baseline_unknown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.baseline_position.is_none() {
            guard.baseline_unknown = true;
        }
    }

    fn latest_owner(&self) -> Option<Option<String>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard.owner_history.back().map(|(_, owner)| owner.clone())
    }

    /// Resolve the KWin owner expected for a publication holding this
    /// ticket: read the request's receive position, wait until everything
    /// up to it is processed, then read
    /// the receive-ordered owner at that position. Returns
    /// `(expected, target, proven_latest_position)`. The sole live-query
    /// fallback runs only while the startup baseline is unknown (broker
    /// admission pattern); its reply position then becomes the baseline,
    /// once, and this same request may proceed only under proven
    /// ordering (no transition since the request and the fallback).
    /// Overlapping publications reuse that single established recovery
    /// baseline under the same proven ordering instead of racing to
    /// store a second one.
    /// `None` refuses: closed (including later terminal loss — stale
    /// owners never authorize), ambiguous, revoked, or unknown. A known
    /// unowned name also refuses via the empty expected value.
    async fn resolve_authorized_owner(
        &self,
        header: &Header<'_>,
        connection: &zbus::Connection,
    ) -> Option<(Option<String>, Sequence, Sequence)> {
        let target = self.claim_request(header)?;
        if !self.wait_for_processed(target).await {
            return None;
        }
        if let Some((proven_latest, expected)) = self.owner_at(target) {
            return Some((expected, target, proven_latest));
        }
        // Owner miss: single flight through the recovery lock. Every
        // miss acquires it once (the steady valid path already
        // returned via owner_at above), so no reuse/unknown read
        // outside the lock can race a winner storing the baseline in
        // an unlock interval. The first publisher inside establishes
        // the one recovery baseline; the rest double-check (owner,
        // then proven reuse) and reuse it — including when this
        // publisher's own query would have failed after a racing one
        // succeeded. The drainer never takes this lock and resolution
        // precedes the operation lock, so the bounded query cannot
        // deadlock against either; cancelling this future drops the
        // guard and the next publisher retries the fallback.
        let _recovery_flight = self.recovery_lock.lock().await;
        if let Some((proven_latest, expected)) = self.owner_at(target) {
            return Some((expected, target, proven_latest));
        }
        // Reuse the established recovery baseline only under proven
        // ordering for this earlier request (transitions in between,
        // including A->B->A, fail closed here and again under the
        // operation lock in `publish_locked`).
        if let Some(reuse) = self.recovery_baseline_reuse(target) {
            return Some(reuse);
        }
        // Drain through the reply *before* recording the baseline,
        // or the cutoff could hide the intervening owner transitions.
        if self.baseline_unknown()
            && !self.is_closed()
            && let Some((position, owner)) = with_owner_deadline(OWNER_QUERY_TIMEOUT, async {
                query_kwin_owner_positioned(connection).await.ok()
            })
            .await
            && self.wait_for_processed(position).await
            && self.store_baseline(position, owner.clone(), true)
            && self.no_transition_since(target, position, owner.as_deref())
        {
            return Some((owner, target, position));
        }
        None
    }
}

fn arm(blocking: &Connection) -> zbus::Result<(Arc<TrayAuth>, MessageIterator)> {
    // Broker pattern verbatim: activate the unfiltered iterator here,
    // before the caller issues any blocking RPC, and start draining it
    // immediately (the caller spawns the drainer before AddMatch or any
    // owner query, so the bounded stream can never fill and stall the
    // socket reader).
    let unique = blocking
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("tray connection has no unique name".to_owned()))?
        .to_string();
    let guid = blocking.inner().server_guid().to_string();
    let auth = Arc::new(TrayAuth::new(unique, guid));
    Ok((auth, MessageIterator::from(blocking)))
}

/// Namespace-scoped owner-change subscriptions (broker AddMatch pattern):
/// `org.kde.*` covers KWin and the watcher, `com.omnitiler.*` covers our
/// own service name. Runs only after the drainer is consuming the stream.
/// Each rule is one synchronous AddMatch call; the drainer ignores other
/// namespaces' names.
fn subscribe_owner_changes(connection: &Connection) -> zbus::Result<()> {
    for rule in tray_owner_match_rules()? {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &(rule,),
            )
            .map(|_| ())?;
    }
    Ok(())
}

fn tray_owner_match_rules() -> zbus::Result<Vec<String>> {
    let mut rules = Vec::new();
    for namespace in ["org.kde", "com.omnitiler"] {
        rules.push(
            MatchRule::builder()
                .msg_type(Type::Signal)
                .sender("org.freedesktop.DBus")?
                .interface("org.freedesktop.DBus")?
                .member("NameOwnerChanged")?
                .arg0ns(namespace)?
                .build()
                .to_string(),
        );
    }
    Ok(rules)
}

fn is_name_owner_changed_signal(message: &Message) -> bool {
    // Exact daemon origin only: the armed stream is unfiltered, so a
    // direct unicast forged NameOwnerChanged from any sender must never
    // count (AddMatch routing does not protect this stream).
    let header = message.header();
    header.message_type() == Type::Signal
        && header
            .sender()
            .is_some_and(|s| s.as_str() == "org.freedesktop.DBus")
        && header
            .path()
            .is_some_and(|p| p.as_str() == "/org/freedesktop/DBus")
        && header
            .interface()
            .is_some_and(|i| i.as_str() == "org.freedesktop.DBus")
        && header
            .member()
            .is_some_and(|m| m.as_str() == "NameOwnerChanged")
}

/// Decode a GetNameOwner reply (broker pattern): the reply's receive
/// position orders the observation; a `NameHasNoOwner` method error is a
/// known unowned answer at that error message's position.
fn decode_name_owner(reply: zbus::Result<Message>) -> zbus::Result<(Sequence, Option<String>)> {
    match reply {
        Ok(message) => {
            let position = message.recv_position();
            let owner: String = message.body().deserialize()?;
            if owner.is_empty() || owner == NAME_HAS_NO_OWNER {
                Ok((position, None))
            } else {
                Ok((position, Some(owner)))
            }
        }
        Err(zbus::Error::MethodError(name, _, message)) if name.as_str() == NAME_HAS_NO_OWNER => {
            Ok((message.recv_position(), None))
        }
        Err(error) => Err(error),
    }
}

fn query_kwin_owner_blocking(connection: &Connection) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &(KWIN_SERVICE,),
    ))
}

/// Capture the startup KWin baseline on the serving connection: one
/// blocking owner query whose reply receive position becomes the baseline.
/// Signals at or before it are already reflected and ignored by the
/// ordered history. Returns `true` on failure (unknown: fail-closed with
/// one bounded diagnostic, handler fallback recovers later). Must run
/// only while the drainer consumes the stream.
fn capture_kwin_baseline(connection: &Connection, auth: &TrayAuth) -> bool {
    match query_kwin_owner_blocking(connection) {
        Ok((position, owner)) => {
            auth.store_baseline(position, owner, false);
            false
        }
        Err(_) => {
            auth.mark_baseline_unknown();
            true
        }
    }
}

async fn query_kwin_owner_positioned(
    connection: &zbus::Connection,
) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(KWIN_SERVICE,),
            )
            .await,
    )
}

fn tray_name_lost_after_acquire(
    name: &str,
    new_owner: Option<&str>,
    our_unique: Option<&str>,
    acquired: bool,
) -> bool {
    acquired && name == SERVICE && our_unique.is_some() && new_owner != our_unique
}

#[derive(Clone, Debug)]
pub struct TrayEndpoint {
    state: Arc<Mutex<TrayState>>,
    started: Instant,
    projection: TrayProjection,
    operation_lock: Arc<async_lock::Mutex<()>>,
    auth: Option<Arc<TrayAuth>>,
}

impl TrayEndpoint {
    pub fn new(initial_owner: Option<&str>) -> Self {
        let mut state = TrayState::default();
        state.owner_changed(initial_owner);
        let state = Arc::new(Mutex::new(state));
        let last_status = Arc::new(Mutex::new(None));
        let started = Instant::now();
        let projection =
            TrayProjection::with_last_status(Arc::clone(&state), started, Arc::clone(&last_status));
        Self {
            state,
            started,
            projection,
            operation_lock: Arc::new(async_lock::Mutex::new(())),
            auth: None,
        }
    }

    /// Arm the serving-connection owner authority (startup `run` only;
    /// unit-constructed endpoints stay unarmed and fail closed).
    fn with_serving_auth(mut self, auth: Arc<TrayAuth>) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn owner_changed(&self, owner: Option<&str>) {
        // State transition first; the bounded lifecycle line (if any) is
        // emitted after the locks are released. Logging never changes the
        // result below. The raw owner is never logged, only presence. A real
        // owner transition starts a new suppression episode; idempotent
        // signals leave failure memory untouched.
        let line = {
            let _operation_guard = self.operation_lock.lock_blocking();
            self.owner_changed_locked(owner)
        };
        if let Some(line) = line {
            emit_tray_diag(&line);
        }
    }

    /// Owner transition with the operation lock already held (startup
    /// baseline application racing the drainer). Returns the bounded
    /// lifecycle line for emission after lock release, like
    /// [`Self::owner_changed`].
    fn owner_changed_locked(&self, owner: Option<&str>) -> Option<String> {
        let mut state = lock_tray_state(&self.state);
        let before_present = state.owner.is_some();
        let changed = state.owner.as_deref() != owner;
        state.owner_changed(owner);
        if changed {
            state.diag.note_owner_change();
        }
        owner_outcome_line(changed, before_present, owner.is_some())
    }

    pub fn projection(&self) -> TrayProjection {
        self.projection.clone()
    }

    fn publish_authenticated_snapshot(
        &self,
        publisher: &str,
        schema: i32,
        snapshot: Snapshot,
    ) -> (Result<(), TrayError>, Option<String>) {
        // State transition only; the pending diagnostic line (if any) is
        // returned for the caller to emit after the state mutex (and, on the
        // D-Bus path, the operation lock) are released. Logging never changes
        // the result below. Authorization here is the cached owner epoch;
        // the receive-ordered position check already ran in the handler.
        let mut state = lock_tray_state(&self.state);
        state.publish_snapshot_from(
            Some(publisher),
            schema,
            snapshot,
            self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        )
    }

    /// Adopt a proven owner into the cached epoch while it is still
    /// unknown, under the operation lock (caller holds it). Only the
    /// receive-ordered proven state may move an unknown epoch — never an
    /// unverified sender, and never a known owner. Returns the bounded
    /// lifecycle line for emission after lock release.
    fn adopt_unknown_epoch_locked(
        &self,
        expected: &str,
        target: Sequence,
        proven_latest: Sequence,
    ) -> Option<String> {
        if lock_tray_state(&self.state).owner.is_some() {
            return None;
        }
        let proven = self
            .auth
            .as_ref()
            .is_some_and(|auth| auth.no_transition_since(target, proven_latest, Some(expected)));
        if !proven {
            return None;
        }
        self.owner_changed_locked(Some(expected))
    }

    /// Locked publish step: publishes against the cached owner epoch and
    /// signals while holding the operation lock, collecting (never
    /// emitting) diagnostic lines. The receive-ordered authorization
    /// already resolved in the handler; when the cached epoch is still
    /// unknown (failed startup capture), the proven owner is adopted
    /// first under proven ordering. The cached-epoch check inside
    /// `publish_snapshot_from` stays fail-closed if a later owner change
    /// was applied between resolution and lock acquisition (the drainer
    /// serializes owner changes on this same lock and clears+re-emits).
    /// The caller emits the returned lines after the operation lock and
    /// the state mutex are released.
    async fn publish_locked(
        &self,
        publisher: &str,
        target: Sequence,
        proven_latest: Sequence,
        schema: i32,
        snapshot: Snapshot,
        emitter: &SignalEmitter<'_>,
    ) -> (Result<(), TrayError>, Vec<String>) {
        let _operation_guard = self.operation_lock.lock().await;
        let mut pending: Vec<String> = Vec::new();
        // Revalidate the proven epoch under the operation lock for every
        // publication: a transition noted since resolution (including
        // A->B->A and terminal loss) fails closed instead of trusting
        // the handler-time snapshot.
        let proven_now = self
            .auth
            .as_ref()
            .is_some_and(|auth| auth.no_transition_since(target, proven_latest, Some(publisher)));
        if !proven_now {
            pending.extend(
                lock_tray_state(&self.state)
                    .collect_early_refusal("not-current-KWin-owner", snapshot.revision),
            );
            return (Err(TrayError::UnauthorizedPublisher), pending);
        }
        if let Some(line) = self.adopt_unknown_epoch_locked(publisher, target, proven_latest) {
            pending.push(line);
        }
        let (result, line) = self.publish_authenticated_snapshot(publisher, schema, snapshot);
        pending.extend(line);
        if let Err(error) = self.projection().emit_changed(emitter.connection()).await {
            // Best-effort only: the transport error is never logged, only the
            // bounded failure category. The publication result above stands.
            pending.extend(
                lock_tray_state(&self.state)
                    .diag
                    .failure_line(signal_emission_failed_line()),
            );
            return (Err(TrayError::EmissionFailed(error.to_string())), pending);
        }
        // Signal recovery re-arms only signal-stage suppression; the state
        // mutex is held for this diagnostic-only decision alone.
        lock_tray_state(&self.state).diag.note_signal_success();
        (result, pending)
    }
}

/// Object-server adapter (broker pattern): records each inbound method
/// call's direct receive position before the generated handler future
/// starts, retaining the ticket until that future resolves. Every other
/// `Interface` operation delegates unchanged, so wire behavior is the
/// generated implementation's.
struct ServingTrayEndpoint {
    endpoint: TrayEndpoint,
}

#[zbus::interface(name = "com.omnitiler.Tray1")]
impl TrayEndpoint {
    // Schema-2 D-Bus arity is the wire contract (7 args + header/emitter).
    #[allow(clippy::too_many_arguments)]
    async fn publish_snapshot(
        &self,
        schema: i32,
        generation: String,
        revision: i32,
        enabled: bool,
        current_scope: String,
        tiled: bool,
        default_tiled: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), TrayError> {
        let publisher = header.sender().map(ToString::to_string);
        let Some(publisher) = publisher.as_deref() else {
            // Change-driven like every other refusal record: the line is
            // collected under the state mutex alone (the operation lock is
            // never taken on this path) and emitted after release, so
            // repeated sender-less calls stay bounded consistently.
            let line =
                lock_tray_state(&self.state).collect_early_refusal("missing-sender", revision);
            if let Some(line) = line {
                emit_tray_diag(&line);
            }
            return Err(TrayError::UnauthorizedPublisher);
        };
        // Receive-ordered authorization: register the request, wait until
        // the drainer processed everything up to it, and require the sender
        // to be the KWin owner at that position. Resolution happens before
        // the operation lock so the drainer (and any baseline-fallback live
        // fetch) can never deadlock against a publication in flight. An
        // unarmed endpoint or a closed authority refuses fail-closed.
        let resolved = match self.auth.as_ref() {
            Some(auth) => {
                auth.resolve_authorized_owner(&header, emitter.connection())
                    .await
            }
            None => None,
        };
        let Some((_, target, proven_latest)) = resolved
            .filter(|(expected, _, _)| publisher_is_authorized(publisher, expected.as_deref()))
        else {
            let line = lock_tray_state(&self.state)
                .collect_early_refusal("not-current-KWin-owner", revision);
            if let Some(line) = line {
                emit_tray_diag(&line);
            }
            return Err(TrayError::UnauthorizedPublisher);
        };
        // Diagnostic lines are collected under the locks and emitted only
        // after both the operation lock and the state mutex are released.
        let (result, pending) = self
            .publish_locked(
                publisher,
                target,
                proven_latest,
                schema,
                Snapshot {
                    generation,
                    revision,
                    enabled,
                    current_scope,
                    tiled,
                    default_tiled,
                },
                &emitter,
            )
            .await;
        for line in &pending {
            emit_tray_diag(line);
        }
        result
    }
}

#[zbus::export::async_trait::async_trait]
impl zbus::object_server::Interface for ServingTrayEndpoint {
    fn name() -> zbus::names::InterfaceName<'static> {
        <TrayEndpoint as zbus::object_server::Interface>::name()
    }

    fn spawn_tasks_for_methods(&self) -> bool {
        <TrayEndpoint as zbus::object_server::Interface>::spawn_tasks_for_methods(&self.endpoint)
    }

    async fn get(
        &self,
        property_name: &str,
        server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<zbus::zvariant::OwnedValue>> {
        <TrayEndpoint as zbus::object_server::Interface>::get(
            &self.endpoint,
            property_name,
            server,
            connection,
            header,
            emitter,
        )
        .await
    }

    async fn get_all(
        &self,
        object_server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::fdo::Result<std::collections::HashMap<String, zbus::zvariant::OwnedValue>> {
        <TrayEndpoint as zbus::object_server::Interface>::get_all(
            &self.endpoint,
            object_server,
            connection,
            header,
            emitter,
        )
        .await
    }

    fn set<'call>(
        &'call self,
        property_name: &'call str,
        value: &'call zbus::zvariant::Value<'_>,
        object_server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        header: Option<&'call zbus::message::Header<'_>>,
        emitter: &'call zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        <TrayEndpoint as zbus::object_server::Interface>::set(
            &self.endpoint,
            property_name,
            value,
            object_server,
            connection,
            header,
            emitter,
        )
    }

    async fn set_mut(
        &mut self,
        property_name: &str,
        value: &zbus::zvariant::Value<'_>,
        object_server: &zbus::object_server::ObjectServer,
        connection: &zbus::Connection,
        header: Option<&zbus::message::Header<'_>>,
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> Option<zbus::fdo::Result<()>> {
        <TrayEndpoint as zbus::object_server::Interface>::set_mut(
            &mut self.endpoint,
            property_name,
            value,
            object_server,
            connection,
            header,
            emitter,
        )
        .await
    }

    fn call<'call>(
        &'call self,
        server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        msg: &'call zbus::message::Message,
        name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        let Some(auth) = self
            .endpoint
            .auth
            .as_ref()
            .filter(|auth| auth.is_bound_to(connection))
        else {
            return <TrayEndpoint as zbus::object_server::Interface>::call(
                &self.endpoint,
                server,
                connection,
                msg,
                name,
            );
        };
        let ticket = TrayAuth::register_request(auth, msg);
        match <TrayEndpoint as zbus::object_server::Interface>::call(
            &self.endpoint,
            server,
            connection,
            msg,
            name,
        ) {
            zbus::object_server::DispatchResult2::Async(future) => {
                zbus::object_server::DispatchResult2::Async(Box::pin(async move {
                    let result = future.await;
                    // Release only after the handler future resolves (or
                    // when cancellation drops this block).
                    drop(ticket);
                    result
                }))
            }
            other => {
                drop(ticket);
                other
            }
        }
    }

    fn call_mut<'call>(
        &'call mut self,
        server: &'call zbus::object_server::ObjectServer,
        connection: &'call zbus::Connection,
        msg: &'call zbus::message::Message,
        name: zbus::names::MemberName<'call>,
    ) -> zbus::object_server::DispatchResult2<'call> {
        <TrayEndpoint as zbus::object_server::Interface>::call_mut(
            &mut self.endpoint,
            server,
            connection,
            msg,
            name,
        )
    }

    fn introspect_to_writer(&self, writer: &mut dyn std::fmt::Write, level: usize) {
        <TrayEndpoint as zbus::object_server::Interface>::introspect_to_writer(
            &self.endpoint,
            writer,
            level,
        )
    }
}

/// Single-instance tray endpoint. Acquires `com.omnitiler.Tray` with
/// `DoNotQueue`: a taken name means another tray is already serving, so this
/// instance logs one bounded record and exits 0. No PID records, no locks, no
/// executable allowlist. Snapshots are accepted only from the sender unique
/// name equal to the current `org.kde.KWin` owner, resolved
/// receive-ordered on the serving connection (startup baseline plus daemon
/// owner-change payloads in order; race fail-closed).
pub fn run() -> zbus::Result<()> {
    let connection = Connection::session()?;
    // Broker ordering, verbatim: arm the unfiltered iterator, spawn the
    // drainer immediately, and only then subscribe and issue owner RPCs.
    // The iterator is bounded, so any blocking RPC (AddMatch, owner
    // queries) before the drainer runs can fill the stream and stall the
    // socket reader — the exact broker deadlock. Baseline application
    // takes the operation lock and applies the latest ordered owner, so
    // a racing drainer-applied change can never be overwritten. No
    // monitor connection, no watchdog: owner changes are event-driven,
    // and the baseline-unknown handler fallback (broker admission
    // pattern) is the only live owner query. RPCs issued from the
    // watcher poll run on their own threads, never on the drainer.
    let (auth, messages) = arm(&connection)?;
    let our_unique = connection.unique_name().map(|name| name.to_string());
    let endpoint = TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
    let projection = endpoint.projection();
    let registered_watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
    let observer = spawn_tray_observer(
        &connection,
        messages,
        endpoint.clone(),
        Arc::clone(&auth),
        our_unique,
        Arc::clone(&registered_watcher_owner),
    )?;
    if let Err(error) = subscribe_owner_changes(&connection) {
        observer.shutdown();
        return Err(error);
    }
    // C2: startup owner queries are never terminal. Failure is unknown,
    // never authoritative: the tray stays alive, the watcher retries via
    // signal-driven polls, and KWin authority recovers via the next owner
    // signal or the handler's baseline-unknown fallback fetch. Only our own
    // service name/connection loss below stays terminal.
    let kwin_startup_query_failed = capture_kwin_baseline(&connection, &auth);
    if kwin_startup_query_failed {
        // One bounded redacted record per episode, armed in the existing
        // change-driven tracker so recovery (accepted change or owner change)
        // re-arms it. Emission happens after the state mutex releases.
        let line = lock_tray_state(&endpoint.state)
            .diag
            .failure_line(kwin_startup_query_failed_line());
        if let Some(line) = line {
            emit_tray_diag(&line);
        }
    } else {
        // Apply the latest receive-ordered owner (baseline, or a racing
        // change the drainer already noted) under the operation lock the
        // drainer's transitions serialize on, so convergence is exact.
        let line = {
            let _operation_guard = endpoint.operation_lock.lock_blocking();
            match auth.latest_owner() {
                Some(owner) => endpoint.owner_changed_locked(owner.as_deref()),
                None => None,
            }
        };
        if let Some(line) = line {
            emit_tray_diag(&line);
        }
    }
    let kwinrc_path = crate::kwinrc::user_kwinrc_path();
    let kwinrc_paths = crate::kwinrc::kwinrc_cascade_paths();
    // Watch before the first read so a change racing startup is queued by
    // the kernel watch instead of missed between reading and watching.
    let kwinrc_watcher = match crate::kwinrc::KwinrcWatcher::new(&kwinrc_path) {
        Ok(watcher) => Some(watcher),
        Err(_) => {
            // Bounded redacted record: never the path or transport
            // error. The tray keeps serving from the startup read; no
            // kwinrc thread starts and nothing retries or polls.
            emit_tray_diag(&kwinrc_watch_setup_failed_line());
            None
        }
    };
    if let Some(conflict) = crate::kwinrc::read_window_conflicts_cascaded(&kwinrc_paths) {
        projection.set_conflict(conflict);
    }
    let startup =
        register_tray_objects_and_request_name(&connection, &endpoint, &projection, &auth);
    let acquired = match startup {
        Ok(NameAcquire::Acquired) => true,
        Ok(NameAcquire::Taken) => false,
        Err(error) => {
            observer.shutdown();
            return Err(error);
        }
    };
    if !acquired {
        observer.shutdown();
        return Ok(());
    }
    // One-shot startup seeding: exactly one broad KWin reconfigure after
    // name acquisition, independent of the planner, so the script's
    // existing `options.configChanged` route publishes its initial
    // snapshot. Fire-and-forget: KWin may be absent, and the script
    // start-publish plus planner-bind resync seed the same tray without
    // it. Ordinary publishing stays change-filtered; nothing republishes
    // per reconfigure or per world reply.
    send_kwin_reconfigure(&connection);

    // Observe and register against the live watcher under the same lock
    // used on owner events, only after our service name is ours.
    refresh_watcher_registration(&connection, &registered_watcher_owner, true);
    // `kwinrc` changes are event-driven: this thread blocks in `poll` on
    // the directory watch and wakes only when the file actually changes.
    let kwinrc_watch_thread = kwinrc_watcher.as_ref().map(|watcher| {
        let mut watcher = watcher.clone();
        let kwinrc_projection = projection.clone();
        let kwinrc_connection = connection.clone();
        let kwinrc_read_paths = kwinrc_paths.clone();
        thread::spawn(move || {
            let mut emission_failed = false;
            loop {
                let mut terminal = false;
                match watcher.wait_for_change() {
                    crate::kwinrc::KwinrcWaitOutcome::Changed => {}
                    crate::kwinrc::KwinrcWaitOutcome::WatchLost => {
                        // Target watch lost (already re-armed in the
                        // same batch, or awaiting a replacement): one
                        // bounded redacted record, then the rescan
                        // below. The watcher returns this at most once
                        // per loss episode, so no second loss line can
                        // follow for the same loss. The path is never
                        // carried.
                        emit_tray_diag(&kwinrc_watch_lost_line());
                    }
                    crate::kwinrc::KwinrcWaitOutcome::WatchLostTerminal => {
                        emit_tray_diag(&kwinrc_watch_lost_line());
                        terminal = true;
                    }
                    crate::kwinrc::KwinrcWaitOutcome::Terminal
                    | crate::kwinrc::KwinrcWaitOutcome::Shutdown => break,
                }
                if let Some(conflict) =
                    crate::kwinrc::read_window_conflicts_cascaded(&kwinrc_read_paths)
                {
                    kwinrc_projection.set_conflict(conflict);
                }
                if zbus::block_on(kwinrc_projection.emit_changed(kwinrc_connection.inner()))
                    .is_err()
                {
                    if !emission_failed {
                        emit_tray_diag(&signal_emission_failed_line());
                    }
                    emission_failed = true;
                } else {
                    emission_failed = false;
                }
                if terminal {
                    break;
                }
            }
        })
    });
    // Serving lifetime is the drainer's: it ends on connection loss or our
    // own name loss (terminal), in receive order on the serving connection.
    let result = observer.finish();
    if let Some(watcher) = &kwinrc_watcher {
        watcher.wake();
    }
    if let Some(handle) = kwinrc_watch_thread {
        let _ = handle.join();
    }
    result
}

/// Drainer thread body: applies daemon `NameOwnerChanged` payloads in
/// receive order on the serving connection. KWin payloads update the
/// cached epoch (clearing+re-emitting on change); watcher payloads
/// trigger the live-confirmed registration helper under the shared lock
/// (the payload owner is never trusted for registration); our own name
/// acquisition is marked and post-acquisition loss is terminal. Every
/// message is marked processed after its effects, in order, so a handler
/// barrier at the request's position proves all earlier owner changes
/// are already applied. Malformed signals log one bounded record and
/// continue; transport loss is terminal.
fn run_tray_receive_loop(
    connection: Connection,
    messages: MessageIterator,
    endpoint: TrayEndpoint,
    auth: Arc<TrayAuth>,
    our_unique: Option<String>,
    registered_watcher_owner: Arc<Mutex<WatcherState>>,
) -> zbus::Result<()> {
    let projection = endpoint.projection();
    let mut acquired = false;
    for message in messages {
        if auth.is_closed() {
            return Ok(());
        }
        if connection.inner().is_closed() {
            auth.close();
            return Err(zbus::Error::Failure(
                "tray serving connection was lost".to_owned(),
            ));
        }
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                auth.close();
                return Err(error);
            }
        };
        let position = message.recv_position();
        if is_name_owner_changed_signal(&message) {
            let parsed: zbus::Result<(String, Option<String>)> = (|| {
                let (name, _old, new): (String, String, String) = message.body().deserialize()?;
                if new.is_empty() || new == NAME_HAS_NO_OWNER {
                    Ok((name, None))
                } else {
                    Ok((name, Some(new)))
                }
            })();
            match parsed {
                Err(_) => emit_tray_diag(&owner_signal_args_invalid_line()),
                Ok((name, new_owner)) => match name.as_str() {
                    KWIN_SERVICE => {
                        // Receive-ordered payload application: on the serving
                        // connection signals arrive in bus order, so folding
                        // payloads in order converges exactly (no stale replay
                        // or overflow drop is possible past the barrier).
                        let line = {
                            let _guard = endpoint.operation_lock.lock_blocking();
                            if auth.note_selected_owner_change(position, new_owner.as_deref()) {
                                endpoint.owner_changed_locked(new_owner.as_deref())
                            } else {
                                None
                            }
                        };
                        if let Some(line) = line {
                            emit_tray_diag(&line);
                        }
                        if zbus::block_on(projection.emit_changed(connection.inner())).is_err() {
                            emit_tray_diag(&signal_emission_failed_line());
                        }
                    }
                    STATUS_NOTIFIER_WATCHER_SERVICE if acquired => {
                        // Never block the sole drainer on RPC replies (the
                        // socket reader could stall behind this thread):
                        // the live-confirmed poll+registration runs on its
                        // own thread under the same shared lock.
                        let watcher_connection = connection.clone();
                        let watcher_state = Arc::clone(&registered_watcher_owner);
                        thread::spawn(move || {
                            refresh_watcher_registration(
                                &watcher_connection,
                                &watcher_state,
                                false,
                            );
                        });
                    }
                    SERVICE if new_owner.as_deref() == our_unique.as_deref() => {
                        acquired = true;
                    }
                    SERVICE
                        if tray_name_lost_after_acquire(
                            SERVICE,
                            new_owner.as_deref(),
                            our_unique.as_deref(),
                            acquired,
                        ) =>
                    {
                        emit_tray_diag(&service_name_lost_line());
                        auth.close();
                        return Err(zbus::Error::Failure(
                            "tray service name ownership was lost".to_owned(),
                        ));
                    }
                    _ => {}
                },
            }
        }
        auth.mark_processed(position);
    }
    if auth.is_closed() {
        Ok(())
    } else {
        auth.close();
        Err(zbus::Error::Failure(
            "tray serving connection was lost".to_owned(),
        ))
    }
}

struct TrayObserver {
    handle: Option<thread::JoinHandle<zbus::Result<()>>>,
    auth: Arc<TrayAuth>,
    connection: Connection,
}

impl TrayObserver {
    fn finish(mut self) -> zbus::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap_or_else(|_| {
                Err(zbus::Error::Failure(
                    "tray receive thread panicked".to_owned(),
                ))
            })
        } else {
            Ok(())
        }
    }

    fn shutdown(mut self) {
        self.auth.close();
        let _ = zbus::block_on(self.connection.inner().clone().close());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_tray_observer(
    connection: &Connection,
    messages: MessageIterator,
    endpoint: TrayEndpoint,
    auth: Arc<TrayAuth>,
    our_unique: Option<String>,
    registered_watcher_owner: Arc<Mutex<WatcherState>>,
) -> zbus::Result<TrayObserver> {
    // The drainer owns a clone of the blocking connection; the serving
    // connection stays with dispatch/registration/emission in `run`.
    let drainer_connection = connection.clone();
    let drainer_auth = Arc::clone(&auth);
    let handle = thread::Builder::new()
        .name("omnitiler-tray-receive".to_owned())
        .spawn(move || {
            run_tray_receive_loop(
                drainer_connection,
                messages,
                endpoint,
                drainer_auth,
                our_unique,
                registered_watcher_owner,
            )
        })
        .map_err(|error| {
            zbus::Error::Failure(format!("failed to start tray receive thread: {error}"))
        })?;
    Ok(TrayObserver {
        handle: Some(handle),
        auth,
        connection: connection.clone(),
    })
}

/// One-shot startup seeding request to KWin: `org.kde.KWin.reconfigure`
/// on `/KWin`, fire-and-forget (`NoReplyExpected`). This is a broad KWin
/// reconfigure (it reloads KWin configuration/script state), sent exactly
/// once after our name acquisition so the script's existing
/// `options.configChanged` route publishes its initial snapshot; the
/// script start-publish and planner-bind resync seed the same way without
/// it. Tests assert only the message shape and never send it, so no test
/// triggers a real reload.
fn request_kwin_reconfigure_message() -> zbus::Result<Message> {
    Message::method_call(KWIN_RECONFIGURE_PATH, KWIN_RECONFIGURE_METHOD)?
        .destination(KWIN_SERVICE)?
        .interface(KWIN_SERVICE)?
        .with_flags(zbus::message::Flags::NoReplyExpected)?
        .build(&())
}

fn send_kwin_reconfigure(connection: &Connection) {
    if let Ok(message) = request_kwin_reconfigure_message() {
        let _ = connection.send(&message);
    }
}

/// Overall bound for proving dispatch readiness during tray startup
/// publication: if dispatch never registers, startup fails closed
/// instead of publishing the service name. Twin:
/// `crates/tiler-broker/src/planner_service/serving.rs`
/// (`await_dispatch_live`) — keep the attempt and deadline in step.
const DISPATCH_READY_DEADLINE: Duration = Duration::from_secs(10);

/// How long one readiness Ping attempt waits for its reply before the
/// attempt is dropped (cancelling its pending-call registration) and a
/// fresh Ping is sent. A Ping sent before registration is skipped by
/// the dispatch stream and its serial will never be answered, so
/// retrying promptly matters more than waiting on any single attempt;
/// once registered, the next Ping is answered within milliseconds.
const DISPATCH_READY_ATTEMPT: Duration = Duration::from_millis(250);

/// Prove the object-server dispatch channel is registered by pinging
/// ourselves until a Ping is answered, bounded by
/// [`DISPATCH_READY_DEADLINE`]. Aborts fail-closed if the tray auth
/// barrier closes or the connection drops while waiting. Dispatch
/// generates replies only once its channel is registered, so a reply
/// is positive proof — rechecked against closure and the deadline at
/// the reply, so a barrier closed during the Ping cannot pass. Every
/// other outcome is an error and startup does not publish the name.
fn await_dispatch_live(
    connection: &Connection,
    auth: &TrayAuth,
    our_unique: &str,
) -> zbus::Result<()> {
    async_io::block_on(async {
        let mut deadline = std::pin::pin!(async_io::Timer::after(DISPATCH_READY_DEADLINE));
        loop {
            if auth.is_closed() || connection.inner().is_closed() {
                return Err(zbus::Error::Failure(
                    "tray serving connection was lost".to_owned(),
                ));
            }
            let mut ping = std::pin::pin!(connection.inner().call_method(
                Some(our_unique),
                "/",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ));
            let mut attempt = std::pin::pin!(async_io::Timer::after(DISPATCH_READY_ATTEMPT));
            enum Outcome {
                Replied(zbus::Result<zbus::message::Message>),
                Retry,
                Expired,
            }
            let outcome = std::future::poll_fn(|cx| {
                if deadline.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Outcome::Expired);
                }
                if let Poll::Ready(reply) = ping.as_mut().poll(cx) {
                    return Poll::Ready(Outcome::Replied(reply));
                }
                match attempt.as_mut().poll(cx) {
                    Poll::Ready(_) => Poll::Ready(Outcome::Retry),
                    Poll::Pending => Poll::Pending,
                }
            })
            .await;
            match outcome {
                Outcome::Replied(reply) => {
                    // Recheck closure at the reply: a barrier closed
                    // while the Ping was in flight must not publish.
                    if auth.is_closed() || connection.inner().is_closed() {
                        return Err(zbus::Error::Failure(
                            "tray serving connection was lost".to_owned(),
                        ));
                    }
                    return reply.map(|_| ());
                }
                Outcome::Retry => {}
                Outcome::Expired => {
                    return Err(zbus::Error::Failure(
                        "object-server dispatch did not become ready before the deadline".into(),
                    ));
                }
            }
        }
    })
}

/// Post-build startup publication: register every tray object with
/// `at`, prove dispatch readiness with a self-addressed Ping, and
/// only then request the well-known name. `at` registers the
/// dispatch channel asynchronously; the Ping proof ensures the
/// first `PublishSnapshot` after publication dispatches rather
/// than hanging. No unique name means no proof: fail closed.
fn register_tray_objects_and_request_name(
    connection: &Connection,
    endpoint: &TrayEndpoint,
    projection: &TrayProjection,
    auth: &TrayAuth,
) -> zbus::Result<NameAcquire> {
    connection.object_server().at(
        OBJECT,
        ServingTrayEndpoint {
            endpoint: endpoint.clone(),
        },
    )?;
    connection.object_server().at(
        StatusNotifierItem::OBJECT,
        projection.status_notifier_item(),
    )?;
    connection
        .object_server()
        .at(DbusMenu::OBJECT, projection.menu())?;
    let Some(our_unique) = connection.unique_name() else {
        return Err(zbus::Error::Failure(
            "tray serving connection has no unique name; dispatch readiness cannot be proven"
                .into(),
        ));
    };
    await_dispatch_live(connection, auth, our_unique.as_str())?;
    request_service_name(connection)
}

/// Maps a `DoNotQueue` name-request outcome to the single-instance decision.
/// `Exists` never surfaces as `Ok` here: zbus 5.19 converts it to
/// `Err(Error::NameTaken)` before returning (see `Connection::request_name`
/// internals). `InQueue` is unreachable with `DoNotQueue` but stays fail-safe
/// (exiting 0 drops the connection, releasing the queue slot).
fn classify_name_request(result: zbus::Result<RequestNameReply>) -> zbus::Result<NameAcquire> {
    match result {
        Ok(reply) => Ok(classify_name_reply(reply)),
        // Another tray already serves: the caller logs one bounded record
        // and exits 0. Every other error propagates and exits non-zero.
        Err(zbus::Error::NameTaken) => Ok(NameAcquire::Taken),
        Err(error) => Err(error),
    }
}

fn request_service_name(connection: &Connection) -> zbus::Result<NameAcquire> {
    // No `?` on the request itself: `Exists` arrives as `Err(NameTaken)`
    // and only that error maps to exit 0 inside `classify_name_request`.
    let decision = classify_name_request(
        connection.request_name_with_flags(SERVICE, RequestNameFlags::DoNotQueue.into()),
    );
    match decision {
        Ok(NameAcquire::Acquired) => emit_tray_diag(&service_name_acquired_line()),
        Ok(NameAcquire::Taken) => emit_tray_diag(&service_name_taken_line()),
        Err(_) => {}
    }
    decision
}

fn register_status_notifier_item(
    connection: &Connection,
    expected_owner: &str,
) -> zbus::Result<()> {
    connection
        .call_method(
            Some(expected_owner),
            STATUS_NOTIFIER_WATCHER_OBJECT,
            Some(STATUS_NOTIFIER_WATCHER_INTERFACE),
            REGISTER_STATUS_NOTIFIER_ITEM,
            &(SERVICE,),
        )
        .map(|_| ())?;
    let owner = DBusProxy::new(connection)?
        .get_name_owner(STATUS_NOTIFIER_WATCHER_SERVICE.try_into().unwrap())?;
    if owner.as_str() != expected_owner {
        return Err(zbus::Error::Failure(
            "status notifier watcher owner changed during registration".to_owned(),
        ));
    }
    Ok(())
}

fn register_status_notifier_item_with_retry(
    connection: &Connection,
    expected_owner: &str,
) -> zbus::Result<()> {
    retry_registration(
        || register_status_notifier_item(connection, expected_owner),
        || thread::sleep(WATCHER_REGISTRATION_RETRY_DELAY),
    )
}

fn refresh_watcher_registration(
    connection: &Connection,
    state: &Mutex<WatcherState>,
    startup: bool,
) {
    let pending = {
        let mut state = lock_watcher_state(state);
        poll_watcher_once(
            &mut state,
            || match query_name_owner(connection, STATUS_NOTIFIER_WATCHER_SERVICE) {
                Ok(None) if startup => {
                    emit_tray_diag(&watcher_absent_line());
                    Ok(None)
                }
                result => result,
            },
            |owner| register_status_notifier_item_with_retry(connection, owner),
        )
    };
    if let Some(line) = pending {
        emit_tray_diag(&line);
    }
}

/// Bounded watcher registration records. The D-Bus unique name is never
/// carried: only presence transitions and fixed outcome labels are logged.
/// `registered` is emitted on a confirmed registration (the recovery
/// evidence); `lost` on a live-confirmed absence that clears a prior
/// registration; `registration-failed` on the first transient registration
/// failure per owner episode; `query-failed` on the first live-query transport
/// failure. Steady-state repeats stay silent (no per-tick spam).
fn watcher_registered_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=register outcome=registered"
    )
}

/// Bounded watcher-loss record. Emitted once per live-confirmed transition
/// from a registered owner to no owner; steady-state absence stays silent.
fn watcher_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=owner-changed outcome=lost"
    )
}

fn watcher_absent_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=startup outcome=absent"
    )
}

/// Bounded watcher registration-failure record. The transport error is never
/// carried, only the fixed failure category.
fn watcher_registration_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=register outcome=registration-failed"
    )
}

/// Bounded watcher live-query failure record. The transport error is never
/// carried; the existing registration is kept until another owner event.
fn watcher_query_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=watcher event=query outcome=query-failed"
    )
}

/// Bounded kwinrc directory-watch setup-failure record. The transport
/// error and the watched path are never carried, only the fixed failure
/// category. Emitted once at startup when the watch cannot be created;
/// the tray serves from its startup read and starts no watch thread.
fn kwinrc_watch_setup_failed_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=kwinrc-watch event=setup outcome=setup-failed"
    )
}

/// Bounded kwinrc directory-watch loss record. Emitted once when the
/// watch thread's wait reports the terminal loss (the directory was
/// deleted or moved, or the kernel removed the watch); the thread then
/// stops cleanly — no polling re-arm exists under the single
/// parent-directory watch topology. The error and path are never
/// carried.
fn kwinrc_watch_lost_line() -> String {
    format!(
        "{TRAY_DIAG_PREFIX} component={TRAY_DIAG_COMPONENT} stage=kwinrc-watch event=watch-lost outcome=lost"
    )
}

/// Shared watcher registration state. Guarded by a single mutex in `run` so
/// the live query, transition, and registration serialize on every path
/// (startup and owner changes). `last_failure_line` gates failure records
/// only and is never read by transition, retry, or terminal logic.
#[derive(Debug, Default)]
struct WatcherState {
    registered: Option<String>,
    last_failure_line: Option<String>,
}

fn lock_watcher_state(state: &Mutex<WatcherState>) -> std::sync::MutexGuard<'_, WatcherState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            let mut guard = poison.into_inner();
            *guard = WatcherState::default();
            state.clear_poison();
            emit_tray_diag(&watcher_registration_failed_line());
            guard
        }
    }
}

impl WatcherState {
    fn failure_line(&mut self, line: String) -> Option<String> {
        if self.last_failure_line.as_deref() == Some(line.as_str()) {
            return None;
        }
        self.last_failure_line = Some(line);
        self.last_failure_line.clone()
    }

    fn note_registered(&mut self) {
        self.last_failure_line = None;
    }
}

/// Audit M (option 2) watcher registration: stay alive unregistered when
/// there is no live-confirmed owner; register whenever one appears; a
/// transient registration failure stays retryable while the owner remains
/// and never claims success until confirmed. Callers must pass a fresh live
/// query result (subscribe-before-query is established in `run`), never the
/// stale signal payload. Returns a bounded redacted diagnostic line on
/// transition, first failure, or recovery, and `None` when nothing changed.
/// Only loss of our own service name/connection terminates the tray.
fn handle_watcher_owner_change<Register>(
    state: &mut WatcherState,
    live_owner: Option<String>,
    register: Register,
) -> Option<String>
where
    Register: FnOnce(&str) -> zbus::Result<()>,
{
    if live_owner.as_deref() == state.registered.as_deref() {
        return None;
    }

    state.registered = None;
    let Some(live_owner) = live_owner else {
        state.last_failure_line = None;
        return Some(watcher_lost_line());
    };

    match register(&live_owner) {
        Ok(()) => {
            state.registered = Some(live_owner);
            state.note_registered();
            Some(watcher_registered_line())
        }
        Err(_) => state.failure_line(watcher_registration_failed_line()),
    }
}

/// Bounded live-query failure path. Keeps the existing registration (a
/// transient bus error never evicts a healthy owner) and returns the query
/// failure record once per episode; identical repeats stay silent.
fn note_watcher_query_failure(state: &mut WatcherState) -> Option<String> {
    state.failure_line(watcher_query_failed_line())
}

/// Re-check the live watcher on startup and owner changes. Live query,
/// transition, and registration run under the caller's shared lock.
fn poll_watcher_once<Query, Register>(
    state: &mut WatcherState,
    query: Query,
    register: Register,
) -> Option<String>
where
    Query: FnOnce() -> zbus::Result<Option<String>>,
    Register: FnOnce(&str) -> zbus::Result<()>,
{
    match query() {
        Ok(live) => handle_watcher_owner_change(state, live, register),
        Err(_) => note_watcher_query_failure(state),
    }
}

/// Bounded deadline for the one remaining owner lookup path: the
/// baseline-unknown fallback fetch during receive-ordered authorization.
/// zbus has no built-in timeout on the query, so a hang becomes `None`
/// (fail-closed refusal): the hung query future is dropped and a later
/// publication retries. Generic over the query output.
const OWNER_QUERY_TIMEOUT: Duration = Duration::from_secs(2);

async fn with_owner_deadline<T>(
    timeout: Duration,
    query: impl Future<Output = Option<T>>,
) -> Option<T> {
    use std::pin::pin;
    let mut query = pin!(query);
    let mut timer = pin!(async_io::Timer::after(timeout));
    // A timer win yields the outer `None`, which `flatten` maps to the same
    // fail-closed `None` as a genuine result; the hung query is dropped on
    // cancellation.
    std::future::poll_fn(|cx| {
        if let Poll::Ready(value) = query.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        Poll::Pending
    })
    .await
    .flatten()
}

fn retry_registration<T, E, Register, Delay>(
    mut register: Register,
    mut delay: Delay,
) -> Result<T, E>
where
    Register: FnMut() -> Result<T, E>,
    Delay: FnMut(),
{
    let mut last_error = None;
    for attempt in 0..WATCHER_REGISTRATION_ATTEMPTS {
        match register() {
            Ok(value) => return Ok(value),
            Err(error) => {
                last_error = Some(error);
                if attempt + 1 < WATCHER_REGISTRATION_ATTEMPTS {
                    delay();
                }
            }
        }
    }

    Err(last_error.expect("watcher registration attempts are non-empty"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;
    use std::time::Duration;

    use crate::test_private_bus::PrivateBus;

    use super::{
        REGISTER_STATUS_NOTIFIER_ITEM, SERVICE, STATUS_NOTIFIER_WATCHER_INTERFACE,
        STATUS_NOTIFIER_WATCHER_OBJECT, STATUS_NOTIFIER_WATCHER_SERVICE, WatcherState,
        authorized_publisher, classify_name_reply, handle_watcher_owner_change,
        invalid_snapshot_reason, kwin_startup_query_failed_line, note_watcher_query_failure,
        owner_outcome_line, owner_signal_args_invalid_line, poll_watcher_once,
        publish_early_refusal_line, publish_outcome_line, publisher_is_authorized,
        retry_registration, service_name_acquired_line, service_name_lost_line,
        service_name_taken_line, status_projected_line, watcher_lost_line,
        watcher_query_failed_line, watcher_registered_line, watcher_registration_failed_line,
    };

    #[test]
    fn single_instance_taken_name_exits_zero_without_serving() {
        use zbus::fdo::RequestNameReply;
        assert_eq!(
            classify_name_reply(RequestNameReply::PrimaryOwner),
            super::NameAcquire::Acquired
        );
        assert_eq!(
            classify_name_reply(RequestNameReply::AlreadyOwner),
            super::NameAcquire::Acquired
        );
        // DoNotQueue taken reply: the second instance exits 0.
        assert_eq!(
            classify_name_reply(RequestNameReply::Exists),
            super::NameAcquire::Taken
        );
        assert_eq!(
            classify_name_reply(RequestNameReply::InQueue),
            super::NameAcquire::Taken
        );
        // zbus 5.19 surfaces the taken reply as Err(NameTaken): only that
        // error maps to exit 0, every other error propagates.
        assert_eq!(
            super::classify_name_request(Err(zbus::Error::NameTaken)),
            Ok(super::NameAcquire::Taken)
        );
        assert_eq!(
            super::classify_name_request(Ok(RequestNameReply::PrimaryOwner)),
            Ok(super::NameAcquire::Acquired)
        );
        assert_eq!(
            super::classify_name_request(Ok(RequestNameReply::Exists)),
            Ok(super::NameAcquire::Taken)
        );
        assert!(
            super::classify_name_request(Err(zbus::Error::Failure("boom".to_owned()))).is_err()
        );
    }

    #[test]
    fn service_name_lines_are_bounded_without_identity() {
        assert_eq!(
            service_name_acquired_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=acquire outcome=acquired"
        );
        assert_eq!(
            service_name_taken_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=acquire outcome=taken"
        );
        assert_eq!(
            service_name_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=name event=name-lost outcome=lost"
        );
    }

    #[test]
    fn malformed_owner_signal_lines_are_bounded_and_non_owner_message_is_detected() {
        // Invalid arguments log a fixed redacted record; non-daemon
        // messages are not owner signals in the first place.
        assert_eq!(
            owner_signal_args_invalid_line(),
            "omnitiler:route-diag component=tray-endpoint stage=owner event=signal outcome=invalid-args"
        );
        // Actual behavior: a non-owner message never parses as an owner
        // signal, so the serving loop takes the log-and-continue path.
        let message = zbus::message::Message::method_call(
            STATUS_NOTIFIER_WATCHER_OBJECT,
            REGISTER_STATUS_NOTIFIER_ITEM,
        )
        .unwrap()
        .destination(STATUS_NOTIFIER_WATCHER_SERVICE)
        .unwrap()
        .interface(STATUS_NOTIFIER_WATCHER_INTERFACE)
        .unwrap()
        .build(&("arg",))
        .unwrap();
        assert!(!super::is_name_owner_changed_signal(&message));
        // Failed owner-change notification reuses the bounded signal record
        // without transport detail; the next valid event reprojects.
        let emission = super::signal_emission_failed_line();
        assert_eq!(
            emission,
            "omnitiler:route-diag component=tray-endpoint stage=signal event=emit outcome=emission-failed"
        );
        assert!(!emission.contains('\n'));
    }

    #[test]
    fn publisher_must_equal_the_resolved_kwin_owner() {
        assert!(publisher_is_authorized(":1.1", Some(":1.1")));
        assert!(!publisher_is_authorized(":1.1", Some(":1.2")));
        assert!(!publisher_is_authorized(":1.1", None));
        assert!(!publisher_is_authorized(
            "not-a-unique-name",
            Some("not-a-unique-name")
        ));
    }

    #[test]
    fn owner_query_deadline_fails_closed_and_releases_the_operation_lock() {
        // Row P: a hung KWin-owner lookup awaited under the publication lock
        // times out to `None` (fail-closed), drops the hung query, and
        // releases the lock; a later fresh query still resolves.
        let endpoint = super::TrayEndpoint::new(Some(":org.kwin"));
        zbus::block_on(async {
            let _operation_guard = endpoint.operation_lock.lock().await;
            let owner = super::with_owner_deadline(
                Duration::from_millis(20),
                std::future::pending::<Option<String>>(),
            )
            .await;
            assert_eq!(owner, None, "hung owner query must fail closed");
            drop(_operation_guard);
        });
        assert!(
            endpoint.operation_lock.try_lock().is_some(),
            "deadline must release the operation lock"
        );
        let owner = zbus::block_on(super::with_owner_deadline(Duration::from_secs(2), async {
            Some(":org.kwin".to_owned())
        }));
        assert_eq!(owner.as_deref(), Some(":org.kwin"));
    }

    #[test]
    fn poisoned_tray_state_recovers_and_serves_only_fresh_snapshots() {
        // Row Q: a poisoned tray state lock recovers at the boundary instead
        // of panicking; recovery serves no stale snapshot and the next fresh
        // publish round-trips to current.
        let endpoint = super::TrayEndpoint::new(Some(":1.7"));
        let snapshot = |revision| super::Snapshot {
            generation: "gen-1".to_owned(),
            revision,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot(0),
            0,
        );
        assert!(result.is_ok());
        assert!(super::lock_tray_state(&endpoint.state).view(0).current);
        let state = Arc::clone(&endpoint.state);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = state.lock().unwrap();
            panic!("inject tray state poison");
        }));
        assert!(poisoned.is_err());
        assert!(endpoint.state.is_poisoned());
        let recovered = super::lock_tray_state(&endpoint.state).view(0);
        assert!(
            !endpoint.state.is_poisoned(),
            "boundary lock must clear poison"
        );
        assert!(recovered.owner, "owner epoch survives recovery");
        assert!(
            !recovered.current,
            "recovered state must not serve the pre-poison snapshot"
        );
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot(1),
            1,
        );
        assert!(result.is_ok(), "next fresh publish converges");
        let view = super::lock_tray_state(&endpoint.state).view(1);
        assert!(view.current);
        assert_eq!(view.snapshot.map(|snapshot| snapshot.enabled), Some(true));
    }

    #[test]
    fn poison_recovery_accepts_next_same_revision_heartbeat_once() {
        // Row Q narrow fix: KWin heartbeats repeat the SAME revision until
        // the state changes, so after poison recovery (snapshot cleared but
        // generation/revision floors kept) the next fresh same-generation
        // same-revision heartbeat from the current live owner must recover
        // once, without weakening ordinary replay.
        let endpoint = super::TrayEndpoint::new(Some(":1.7"));
        let snapshot = |generation: &str, revision: i32, enabled: bool| super::Snapshot {
            generation: generation.to_owned(),
            revision,
            enabled,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        super::lock_tray_state(&endpoint.state)
            .publish_snapshot_from(Some(":1.7"), 2, snapshot("gen-1", 5, true), 0)
            .0
            .unwrap();
        let state = Arc::clone(&endpoint.state);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = state.lock().unwrap();
            panic!("inject tray state poison");
        }));
        assert!(poisoned.is_err());
        let recovered = super::lock_tray_state(&endpoint.state).view(0);
        assert!(recovered.owner);
        assert!(!recovered.current);
        // Mismatched owner still refuses and does not consume the one-shot.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.8"),
            2,
            snapshot("gen-1", 5, true),
            1,
        );
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        // Stale same-generation revision still refuses.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot("gen-1", 4, true),
            2,
        );
        assert!(result.is_err());
        // Fresh same-generation same-revision heartbeat recovers.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot("gen-1", 5, true),
            3,
        );
        assert!(result.is_ok(), "same-revision heartbeat must recover once");
        assert!(super::lock_tray_state(&endpoint.state).view(3).current);
        // One-shot is consumed: stale and mismatched-owner replays refuse again.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot("gen-1", 4, true),
            4,
        );
        assert!(
            result.is_err(),
            "ordinary revision floor returns after recovery"
        );
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.8"),
            2,
            snapshot("gen-1", 5, true),
            5,
        );
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        // A new generation still needs revision 0.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            2,
            snapshot("gen-2", 1, true),
            6,
        );
        assert!(result.is_err());
    }

    #[test]
    fn authorization_requires_sender_equal_to_cached_owner() {
        assert!(authorized_publisher(Some(":1.1"), Some(":1.1")));
        // Cached epoch moved: the stale sender refuses fail-closed.
        assert!(!authorized_publisher(Some(":1.2"), Some(":1.1")));
        assert!(!authorized_publisher(Some(":1.1"), Some(":1.2")));
        assert!(!authorized_publisher(Some(":1.1"), None));
        assert!(!authorized_publisher(None, Some(":1.1")));
        assert!(!authorized_publisher(
            Some("not-a-unique-name"),
            Some("not-a-unique-name")
        ));
    }

    #[test]
    fn snapshot_acceptance_requires_sender_equal_to_cached_kwin_owner() {
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));

        // Missing sender refuses fail-closed.
        assert_eq!(
            state
                .publish_snapshot_from(
                    None,
                    2,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    0,
                )
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        // Cached owner missing (unknown/absent epoch) refuses.
        state.owner_changed(None);
        assert_eq!(
            state
                .publish_snapshot_from(
                    Some(":org.kwin"),
                    2,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    0,
                )
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        // Sender differs from the owners refuses.
        assert_eq!(
            state
                .publish_snapshot_from(
                    Some(":other"),
                    2,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    0,
                )
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        state.owner_changed(Some(":org.kwin"));
        // Sender and cached owner agree: accept.
        assert_eq!(
            state
                .publish_snapshot_from(
                    Some(":org.kwin"),
                    2,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    0,
                )
                .0,
            Ok(())
        );

        // Owner epoch moved: the stale sender refuses against the new
        // cached epoch.
        state.owner_changed(Some(":org.new-kwin"));
        assert_eq!(
            state
                .publish_snapshot_from(
                    Some(":org.kwin"),
                    2,
                    super::Snapshot {
                        generation: "beta".to_owned(),
                        revision: 1,
                        enabled: false,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    1,
                )
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        // New owner publishes under the new epoch: accept.
        assert_eq!(
            state
                .publish_snapshot_from(
                    Some(":org.new-kwin"),
                    2,
                    super::Snapshot {
                        generation: "beta".to_owned(),
                        revision: 0,
                        enabled: false,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    1,
                )
                .0,
            Ok(())
        );
    }

    #[test]
    fn snapshot_acceptance_rejects_ambiguous_owner_identity() {
        let mut state = super::TrayState::default();
        state.owner_changed(Some("not-a-unique-name"));

        assert_eq!(
            state
                .publish_snapshot_from(
                    Some("not-a-unique-name"),
                    2,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                    },
                    0,
                )
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
    }

    #[test]
    fn owner_change_after_publish_revokes_and_clears_snapshot() {
        // Race fail-closed without any post-publish re-query: a later
        // owner change (applied in receive order under the operation
        // lock) clears the served snapshot immediately; the stale
        // publisher refuses under the new epoch and the new owner
        // republishes from revision 0.
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));
        let snapshot = || super::Snapshot {
            generation: "alpha".to_owned(),
            revision: 0,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        state
            .publish_snapshot_from(Some(":org.kwin"), 2, snapshot(), 0)
            .0
            .unwrap();
        assert!(state.view(0).current);
        state.owner_changed(Some(":org.new-kwin"));
        assert_eq!(
            state.view(0),
            super::StateView {
                owner: true,
                snapshot: None,
                refreshed_at: None,
                current: false,
            }
        );
        assert_eq!(
            state
                .publish_snapshot_from(Some(":org.kwin"), 2, snapshot(), 1)
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        state
            .publish_snapshot_from(Some(":org.new-kwin"), 2, snapshot(), 1)
            .0
            .expect("new owner republishes under the new epoch");
        assert!(state.view(1).current);
    }

    #[test]
    fn owner_transition_waits_for_in_flight_publication_authorization() {
        let endpoint = super::TrayEndpoint::new(Some(":old.kwin"));
        let started = Arc::new(Barrier::new(2));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_endpoint = endpoint.clone();
        let worker_started = Arc::clone(&started);
        let worker_finished = Arc::clone(&finished);
        let worker = thread::spawn(move || {
            worker_started.wait();
            worker_endpoint.owner_changed(Some(":new.kwin"));
            worker_finished.store(true, Ordering::Release);
        });

        let operation_guard = endpoint.operation_lock.lock_blocking();
        started.wait();
        thread::yield_now();
        assert!(!finished.load(Ordering::Acquire));
        drop(operation_guard);
        worker.join().unwrap();
        assert!(finished.load(Ordering::Acquire));
        assert_eq!(
            endpoint.state.lock().unwrap().owner.as_deref(),
            Some(":new.kwin")
        );

        let operation_guard = endpoint.operation_lock.lock_blocking();
        let before = endpoint.started.elapsed().as_millis() as u64;
        thread::sleep(Duration::from_millis(5));
        // Collection happens under the locks and returns the pending line to
        // the caller: the caller (here, the test, standing in for the D-Bus
        // handler) owns emission after release. The accepted record pins the
        // exact line collected for this publication.
        let (result, pending) = endpoint.publish_authenticated_snapshot(
            ":new.kwin",
            2,
            super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 1,
                enabled: true,
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
            },
        );
        result.unwrap();
        assert_eq!(
            pending,
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=1 enabled=true tiled=true defaultTiled=true"
                    .to_owned()
            )
        );
        // Both locks are still acquirable-or-held in the documented order
        // here; emission belongs after this guard drops.
        assert!(endpoint.state.try_lock().is_ok());
        drop(operation_guard);
        let refreshed_at = endpoint.state.lock().unwrap().view(before).refreshed_at;
        assert!(refreshed_at.is_some_and(|refreshed_at| refreshed_at > before));
    }

    #[test]
    fn steady_state_duplicate_publish_leaves_observable_state_unchanged_for_coalescing() {
        // Finding 7: the endpoint stays silent on steady-state duplicates
        // (no state change) and emits only on state changes or refusals,
        // using existing state only with no new timing/state behavior and no
        // raw snapshot logging. The duplicate heartbeat below must leave the
        // observable (generation, revision, enabled) triple unchanged, which
        // is the silence signal the endpoint gates `eprintln` on.
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));
        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                2,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 1,
                    enabled: true,
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                },
                0,
            )
            .0
            .unwrap();
        let before = (
            state.generation.clone(),
            state.revision,
            state.snapshot.as_ref().map(|current| current.enabled),
        );
        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                2,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 1,
                    enabled: true,
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                },
                1,
            )
            .0
            .unwrap();
        // Same generation/revision/enabled is accepted but changes nothing
        // observable: the endpoint treats this as a silent heartbeat.
        let after_duplicate = (
            state.generation.clone(),
            state.revision,
            state.snapshot.as_ref().map(|current| current.enabled),
        );
        assert_eq!(after_duplicate.0, before.0);
        assert_eq!(after_duplicate.1, before.1);
        assert_eq!(after_duplicate.2, before.2);
        // A genuine state change alters the triple: the endpoint emits one
        // bounded lifecycle line for it.
        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                2,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 2,
                    enabled: true,
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                },
                2,
            )
            .0
            .unwrap();
        let after_change = (
            state.generation.clone(),
            state.revision,
            state.snapshot.as_ref().map(|current| current.enabled),
        );
        assert_ne!(after_change, before);
    }

    #[test]
    fn watcher_registration_retry_is_bounded_and_retries_transient_failures() {
        let mut attempts = 0;
        let mut delays = 0;
        let result = retry_registration(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err("transient")
                } else {
                    Ok(())
                }
            },
            || delays += 1,
        );

        assert_eq!(result, Ok(()));
        assert_eq!(attempts, 3);
        assert_eq!(delays, 2);

        attempts = 0;
        delays = 0;
        let result = retry_registration(
            || {
                attempts += 1;
                Err::<(), _>("permanent")
            },
            || delays += 1,
        );
        assert_eq!(result, Err("permanent"));
        assert_eq!(attempts, 3);
        assert_eq!(delays, 2);
    }

    #[test]
    fn watcher_absence_and_loss_stay_alive_unregistered_without_claiming() {
        // Audit M (option 2): no live owner clears registration and never
        // fails; the carrier stays alive for a later live-confirmed owner.
        // The loss transition emits one bounded record; steady absence stays
        // silent (no per-tick spam).
        let mut state = WatcherState {
            registered: Some(":watcher".to_owned()),
            last_failure_line: None,
        };
        let mut registration_attempts = 0;
        let line = handle_watcher_owner_change(&mut state, None, |_| {
            registration_attempts += 1;
            Ok(())
        });

        assert_eq!(line, Some(watcher_lost_line()));
        assert_eq!(state.registered, None);
        assert_eq!(registration_attempts, 0);

        // Steady-state absence: idempotent, silent.
        let line = handle_watcher_owner_change(&mut state, None, |_| {
            registration_attempts += 1;
            Ok(())
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        assert_eq!(registration_attempts, 0);
    }

    #[test]
    fn watcher_transient_failure_stays_retryable_and_never_claims_until_confirmed() {
        // Audit M (option 2): a transient registration failure leaves the
        // carrier unregistered (retryable while the owner remains) and only
        // a confirmed registration is claimed. The first failure emits one
        // bounded record; an identical repeat stays silent; recovery emits
        // the registered record and re-arms failure logging.
        let mut state = WatcherState::default();
        let mut attempts = 0;
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Err(zbus::Error::Failure("transient".to_owned()))
        });
        assert_eq!(line, Some(watcher_registration_failed_line()));
        assert_eq!(state.registered, None);
        assert_eq!(attempts, 1);

        // Identical repeat: still unregistered, still one attempt, silent.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Err(zbus::Error::Failure("transient".to_owned()))
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        assert_eq!(attempts, 2);

        // Retry while the same live owner remains succeeds and claims.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |owner| {
            attempts += 1;
            assert_eq!(owner, ":watcher");
            Ok(())
        });
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(attempts, 3);

        // Idempotent: the confirmed owner never re-registers.
        let line = handle_watcher_owner_change(&mut state, Some(":watcher".to_owned()), |_| {
            attempts += 1;
            Ok(())
        });
        assert_eq!(line, None);
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(attempts, 3);
    }

    #[test]
    fn watcher_stale_confirmation_recovers_on_live_recheck() {
        // A stale `Some(old)` never blocks recovery: every poll re-checks
        // the live owner, so a moved owner re-registers instead of wedging.
        let mut state = WatcherState {
            registered: Some(":old".to_owned()),
            last_failure_line: None,
        };
        let mut seen = Vec::new();
        let line = poll_watcher_once(
            &mut state,
            || Ok(Some(":new".to_owned())),
            |owner| {
                seen.push(owner.to_owned());
                Ok(())
            },
        );
        assert_eq!(seen, [":new"]);
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered, Some(":new".to_owned()));

        // Steady confirmation stays silent without re-registering.
        let line = poll_watcher_once(
            &mut state,
            || Ok(Some(":new".to_owned())),
            |_| {
                seen.push("unexpected".to_owned());
                Ok(())
            },
        );
        assert_eq!(line, None);
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn watcher_query_failure_keeps_registration_and_stays_bounded() {
        // A transient live-query failure never evicts a healthy owner; the
        // first failure emits one bounded record and repeats stay silent.
        let mut state = WatcherState {
            registered: Some(":watcher".to_owned()),
            last_failure_line: None,
        };
        let line = note_watcher_query_failure(&mut state);
        assert_eq!(line, Some(watcher_query_failed_line()));
        assert_eq!(state.registered, Some(":watcher".to_owned()));
        assert_eq!(note_watcher_query_failure(&mut state), None);

        // Recovery (a confirmed registration) re-arms failure logging.
        let line = handle_watcher_owner_change(&mut state, Some(":other".to_owned()), |_| Ok(()));
        assert_eq!(line, Some(watcher_registered_line()));
        let line = note_watcher_query_failure(&mut state);
        assert_eq!(line, Some(watcher_query_failed_line()));
    }

    #[test]
    fn watcher_lines_are_bounded_without_identity() {
        assert_eq!(
            watcher_registered_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=register outcome=registered"
        );
        assert_eq!(
            watcher_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=owner-changed outcome=lost"
        );
        assert_eq!(
            watcher_registration_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=register outcome=registration-failed"
        );
        assert_eq!(
            watcher_query_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=watcher event=query outcome=query-failed"
        );
        assert_eq!(
            super::kwinrc_watch_setup_failed_line(),
            "omnitiler:route-diag component=tray-endpoint stage=kwinrc-watch event=setup outcome=setup-failed"
        );
        assert_eq!(
            super::kwinrc_watch_lost_line(),
            "omnitiler:route-diag component=tray-endpoint stage=kwinrc-watch event=watch-lost outcome=lost"
        );
        for line in [
            watcher_registered_line(),
            watcher_lost_line(),
            watcher_registration_failed_line(),
            watcher_query_failed_line(),
            super::kwinrc_watch_setup_failed_line(),
            super::kwinrc_watch_lost_line(),
        ] {
            assert!(!line.contains(":watcher"));
            assert!(!line.contains('\n'));
        }
    }

    #[test]
    fn watcher_shared_lock_serializes_concurrent_polls_to_one_registration() {
        // Watchdog tick and signal path share one mutex: concurrent polls
        // with the same live owner register exactly once; the rest observe
        // the confirmed owner idempotently instead of re-registering (the
        // pre-fix watchdog queried outside the lock and could store stale
        // owners or duplicate registrations).
        use std::sync::atomic::AtomicUsize;

        let state = Arc::new(std::sync::Mutex::new(WatcherState::default()));
        let attempts = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let state = Arc::clone(&state);
            let attempts = Arc::clone(&attempts);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut guard = state.lock().expect("watcher state mutex poisoned");
                poll_watcher_once(
                    &mut guard,
                    || Ok(Some(":watcher".to_owned())),
                    |_| {
                        attempts.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    },
                )
            }));
        }
        let mut lines = Vec::new();
        for handle in handles {
            lines.push(handle.join().expect("poll thread panicked"));
        }
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            state
                .lock()
                .expect("watcher state mutex poisoned")
                .registered,
            Some(":watcher".to_owned())
        );
        assert_eq!(
            lines.iter().filter(|line| line.is_some()).count(),
            1,
            "exactly one transition record, no per-thread spam"
        );
    }

    #[test]
    fn poisoned_watcher_lock_recovers_and_registers_on_next_poll() {
        let state = std::sync::Mutex::new(WatcherState::default());
        let _ = std::panic::catch_unwind(|| {
            let _guard = state.lock().unwrap();
            panic!("inject watcher poison");
        });
        let line = poll_watcher_once(
            &mut super::lock_watcher_state(&state),
            || Ok(Some(":watcher".to_owned())),
            |_| Ok(()),
        );
        assert_eq!(line, Some(watcher_registered_line()));
        assert!(!state.is_poisoned());
        assert_eq!(
            state.lock().unwrap().registered.as_deref(),
            Some(":watcher")
        );
    }

    #[test]
    fn status_notifier_registration_uses_the_standard_watcher_contract() {
        let message = zbus::message::Message::method_call(
            STATUS_NOTIFIER_WATCHER_OBJECT,
            REGISTER_STATUS_NOTIFIER_ITEM,
        )
        .unwrap()
        .destination(STATUS_NOTIFIER_WATCHER_SERVICE)
        .unwrap()
        .interface(STATUS_NOTIFIER_WATCHER_INTERFACE)
        .unwrap()
        .build(&(SERVICE,))
        .unwrap();

        assert_eq!(
            message.header().destination().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_SERVICE
        );
        assert_eq!(
            message.header().path().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_OBJECT
        );
        assert_eq!(
            message.header().interface().unwrap().to_string(),
            STATUS_NOTIFIER_WATCHER_INTERFACE
        );
        assert_eq!(
            message.header().member().unwrap().to_string(),
            REGISTER_STATUS_NOTIFIER_ITEM
        );
        assert_eq!(message.body().signature().to_string(), "s");
        let body: (String,) = message.body().deserialize().unwrap();
        assert_eq!(body, (SERVICE.to_owned(),));
    }

    #[test]
    fn helper_name_request_contract_disallows_replacement_and_queueing() {
        let flags = zbus::fdo::RequestNameFlags::DoNotQueue as u32;
        assert_eq!(flags, 0x04);
        assert_eq!(flags & (0x01 | 0x02), 0);
    }

    #[test]
    fn startup_unknown_owner_refuses_until_owner_signal_resyncs() {
        // C2: startup KWin query failure is unknown, never terminal. The cache
        // starts empty with one bounded query-failed record; publishes refuse
        // fail-closed while unknown (no per-publish live resync at the state
        // level), and recovery arrives via the receive-ordered stream: an
        // owner signal (or the handler's one-time baseline fallback) resyncs
        // the epoch, after which the same publisher accepts.
        let failure = kwin_startup_query_failed_line();
        assert_eq!(
            failure,
            "omnitiler:route-diag component=tray-endpoint stage=owner event=startup outcome=query-failed"
        );
        assert!(!failure.contains(":1."));
        assert!(!failure.contains('\n'));
        let mut state = super::TrayState::default();
        assert_eq!(
            state.diag.failure_line(failure.clone()),
            Some(failure.clone())
        );
        assert_eq!(state.diag.failure_line(failure.clone()), None);
        let snapshot = |revision| super::Snapshot {
            generation: "alpha".to_owned(),
            revision,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        // Any sender while unknown: refused, no resync from publication.
        let (result, _) = state.publish_snapshot_from(Some(":1.9"), 2, snapshot(0), 0);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner, None);
        let (result, _) = state.publish_snapshot_from(Some(":1.7"), 2, snapshot(0), 1);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner, None);
        // Owner signal resyncs the epoch; the same publisher now accepts,
        // with the accepted record as recovery evidence.
        state.owner_changed(Some(":1.7"));
        let (result, line) = state.publish_snapshot_from(Some(":1.7"), 2, snapshot(0), 2);
        assert!(result.is_ok());
        assert_eq!(state.owner.as_deref(), Some(":1.7"));
        assert!(
            line.as_deref()
                .is_some_and(|line| line
                    .contains("outcome=accepted generation=alpha revision=0 enabled=true")),
            "recovery record missing: {line:?}"
        );
        assert!(state.view(2).current);
        // Stale epoch never auto-moves: cached Some(old) with publisher new
        // stays fail-closed until an owner-changed signal resyncs.
        let (result, _) = state.publish_snapshot_from(Some(":1.8"), 2, snapshot(0), 3);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner.as_deref(), Some(":1.7"));
    }

    #[test]
    fn startup_watcher_query_failure_stays_retryable_and_recovers() {
        // C2: startup watcher query failure is unknown, never terminal. The
        // carrier stays alive unregistered with one bounded record; the
        // existing watchdog/signal poll retries while the live owner remains.
        let mut state = WatcherState::default();
        let line = poll_watcher_once(
            &mut state,
            || Err(zbus::Error::Failure("boom".to_owned())),
            |_| Ok(()),
        );
        assert_eq!(line, Some(watcher_query_failed_line()));
        assert_eq!(state.registered, None);
        // Identical repeat stays silent.
        let line = poll_watcher_once(
            &mut state,
            || Err(zbus::Error::Failure("boom".to_owned())),
            |_| panic!("must not register without a live owner"),
        );
        assert_eq!(line, None);
        assert_eq!(state.registered, None);
        // Later live owner appears: the same poll registers once (recovery).
        let line = poll_watcher_once(&mut state, || Ok(Some(":watcher".to_owned())), |_| Ok(()));
        assert_eq!(line, Some(watcher_registered_line()));
        assert_eq!(state.registered.as_deref(), Some(":watcher"));
    }

    #[test]
    fn owner_transition_lines_cover_presence_only_and_stay_silent_without_change() {
        assert_eq!(owner_outcome_line(false, false, false), None);
        assert_eq!(owner_outcome_line(false, true, true), None);
        assert_eq!(
            owner_outcome_line(true, false, true),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=owner event=owner-changed outcome=acquired"
                    .to_owned()
            )
        );
        assert_eq!(
            owner_outcome_line(true, true, false),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=owner event=owner-changed outcome=lost"
                    .to_owned()
            )
        );
        assert_eq!(
            owner_outcome_line(true, true, true),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=owner event=owner-changed outcome=replaced"
                    .to_owned()
            )
        );
    }

    #[test]
    fn publication_lines_accept_change_refuse_and_keep_heartbeat_duplicates_silent() {
        // Steady-state duplicate: accepted but observably unchanged, so the
        // 1 Hz heartbeat stays silent.
        assert_eq!(
            publish_outcome_line(false, &Ok(()), Some("alpha"), 1, true, true, true),
            None
        );
        // Genuine state change: one bounded acceptance line carrying the
        // validated generation token plus the i32 revision and the enabled
        // state label. The triple joins with the KWin bridge send line on
        // equality only, with no ancestry claim.
        assert_eq!(
            publish_outcome_line(true, &Ok(()), Some("beta"), 2, false, true, true),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=beta revision=2 enabled=false tiled=true defaultTiled=true"
                    .to_owned()
            )
        );
        // Ordering refusal: bounded reason plus validated generation,
        // revision, and enabled, never raw detail.
        let transition = Err(super::TrayError::InvalidSnapshot(
            "revision is not a valid state transition".to_owned(),
        ));
        let line = publish_outcome_line(false, &transition, Some("alpha"), 3, true, true, true)
            .expect("refusal is logged");
        assert_eq!(
            line,
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=invalid-transition generation=alpha revision=3 enabled=true tiled=true defaultTiled=true"
        );
        assert!(!line.contains("valid state transition"));
        // Schema/generation refusal carries no generation: the token failed
        // validation and is never echoed, only the bounded reason.
        let schema = Err(super::TrayError::InvalidSnapshot(
            "schema or generation is invalid".to_owned(),
        ));
        let line = publish_outcome_line(false, &schema, None, 0, true, true, true).unwrap();
        assert!(line.contains("reason=invalid-schema-or-generation"));
        assert!(!line.contains("generation="));
        // Unknown refusal text degrades to the transition label, never echo.
        let hostile = Err(super::TrayError::InvalidSnapshot(
            "alpha\ninjected".to_owned(),
        ));
        let line = publish_outcome_line(false, &hostile, None, 5, true, true, true).unwrap();
        assert!(line.contains("reason=invalid-transition"));
        assert!(!line.contains("alpha"));
        assert!(!line.contains("generation="));
        // Authorization refusal: bounded label plus revision only.
        let unauthorized = Err(super::TrayError::UnauthorizedPublisher);
        assert_eq!(
            publish_outcome_line(false, &unauthorized, None, 4, true, true, true),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision=4"
                    .to_owned()
            )
        );
    }

    #[test]
    fn invalid_snapshot_reason_never_echoes_refusal_text() {
        assert_eq!(
            invalid_snapshot_reason("schema or generation is invalid"),
            "invalid-schema-or-generation"
        );
        assert_eq!(
            invalid_snapshot_reason("revision is not a valid state transition"),
            "invalid-transition"
        );
        assert_eq!(
            invalid_snapshot_reason("anything-else"),
            "invalid-transition"
        );
    }

    #[test]
    fn early_refusal_and_projection_lines_use_fixed_labels() {
        assert_eq!(
            publish_early_refusal_line("not-current-KWin-owner", 7),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision=7"
        );
        assert_eq!(
            publish_early_refusal_line("missing-sender", 7),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=missing-sender revision=7"
        );
        for status in ["Active", "Passive", "NeedsAttention"] {
            assert_eq!(
                status_projected_line(status),
                format!(
                    "omnitiler:route-diag component=tray-endpoint stage=projection event=projected outcome={status}"
                )
            );
        }
    }

    #[test]
    fn authenticated_publication_state_machine_pins_the_silence_boundary() {
        // Exercises publish_snapshot_from through accept, steady-state
        // duplicate, genuine change, and refusal: the observable triple is
        // the behavior, and publish_outcome_line records exactly the
        // transitions (duplicates silent) without asserting external logs.
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));
        let snapshot = |generation: &str, revision: i32, enabled: bool| super::Snapshot {
            generation: generation.to_owned(),
            revision,
            enabled,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let triple = |state: &super::TrayState| {
            (
                state.generation.clone(),
                state.revision,
                state.snapshot.clone(),
            )
        };
        state
            .publish_snapshot_from(Some(":org.kwin"), 2, snapshot("alpha", 0, true), 0)
            .0
            .unwrap();
        assert_eq!(
            publish_outcome_line(true, &Ok(()), Some("alpha"), 0, true, true, true).unwrap(),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=0 enabled=true tiled=true defaultTiled=true"
        );

        let before = triple(&state);
        state
            .publish_snapshot_from(Some(":org.kwin"), 2, snapshot("alpha", 0, true), 1)
            .0
            .unwrap();
        assert_eq!(triple(&state), before);
        assert_eq!(
            publish_outcome_line(false, &Ok(()), Some("alpha"), 0, true, true, true),
            None
        );

        state
            .publish_snapshot_from(Some(":org.kwin"), 2, snapshot("alpha", 1, false), 2)
            .0
            .unwrap();
        assert_ne!(triple(&state), before);
        assert_eq!(
            publish_outcome_line(true, &Ok(()), Some("alpha"), 1, false, true, true).unwrap(),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=1 enabled=false tiled=true defaultTiled=true"
        );

        let (refusal, refusal_line) =
            state.publish_snapshot_from(Some(":org.kwin"), 2, snapshot("alpha", 0, true), 3);
        assert!(refusal.is_err());
        // The collected refusal line matches the pure line builder: the
        // endpoint collects (never emits) the record for the caller.
        assert!(
            refusal_line
                .as_deref()
                .is_some_and(|line| line.contains("reason=invalid-transition"))
        );
        assert!(
            publish_outcome_line(false, &refusal, Some("alpha"), 0, true, true, true)
                .unwrap()
                .contains("reason=invalid-transition")
        );

        let (unauthorized, _) =
            state.publish_snapshot_from(Some(":other"), 2, snapshot("alpha", 2, true), 4);
        assert_eq!(
            unauthorized.unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        assert_eq!(
            publish_early_refusal_line("not-current-KWin-owner", 2),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision=2"
        );
    }

    #[test]
    fn repeated_invalid_transition_refusals_stay_silent_until_distinct_or_recovered() {
        // 1 Hz heartbeat flooding: the first invalid-transition refusal for
        // one safe snapshot identity collects a line; identical repeats
        // collect nothing; a different reason or identity collects again; a
        // later accepted change visibly recovers and re-arms the record.
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));
        let snapshot = |generation: &str, revision: i32, enabled: bool| super::Snapshot {
            generation: generation.to_owned(),
            revision,
            enabled,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let publish =
            |state: &mut super::TrayState, generation: &str, revision: i32, enabled: bool| {
                state.publish_snapshot_from(
                    Some(":org.kwin"),
                    2,
                    snapshot(generation, revision, enabled),
                    0,
                )
            };

        let (result, line) = publish(&mut state, "alpha", 0, true);
        result.unwrap();
        assert_eq!(
            line,
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=0 enabled=true tiled=true defaultTiled=true"
                    .to_owned()
            )
        );

        // Same revision, flipped enabled: not a valid transition.
        let (result, line) = publish(&mut state, "alpha", 0, false);
        assert!(result.is_err());
        assert_eq!(
            line,
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=invalid-transition generation=alpha revision=0 enabled=false tiled=true defaultTiled=true"
                    .to_owned()
            )
        );

        // Identical heartbeat repeats stay silent.
        let (result, line) = publish(&mut state, "alpha", 0, false);
        assert!(result.is_err());
        assert_eq!(line, None);
        let (result, line) = publish(&mut state, "alpha", 0, false);
        assert!(result.is_err());
        assert_eq!(line, None);

        // A different safe snapshot identity logs again.
        let (result, line) = publish(&mut state, "alpha", -1, true);
        assert!(result.is_err());
        assert!(
            line.as_deref()
                .is_some_and(|line| line.contains("revision=-1")),
            "distinct identity was hidden: {line:?}"
        );

        // A different failure category logs again (schema 1 is now invalid;
        // schema 2 is the current contract).
        let (result, line) =
            state.publish_snapshot_from(Some(":org.kwin"), 1, snapshot("alpha", 5, true), 0);
        assert!(result.is_err());
        assert!(
            line.as_deref()
                .is_some_and(|line| line.contains("reason=invalid-schema-or-generation")),
            "distinct category was hidden: {line:?}"
        );

        // A later accepted change visibly recovers (the accepted record is
        // the recovery evidence) and re-arms refusal records.
        let (result, line) = publish(&mut state, "alpha", 1, true);
        result.unwrap();
        assert!(
            line.as_deref()
                .is_some_and(|line| line
                    .contains("outcome=accepted generation=alpha revision=1 enabled=true")),
            "recovery record missing: {line:?}"
        );
        let (result, line) = publish(&mut state, "alpha", 0, false);
        assert!(result.is_err());
        assert!(
            line.as_deref().is_some_and(|line| line
                .contains("reason=invalid-transition generation=alpha revision=0 enabled=false")),
            "post-recovery refusal was hidden: {line:?}"
        );
    }

    #[test]
    fn early_unauthorized_refusals_are_change_driven_and_rearmed_by_owner_change() {
        // Pre-authentication refusals carry only the fixed reason and the
        // `i32` revision: identical repeats stay silent, a distinct revision
        // logs, and a real owner transition starts a new episode.
        let mut state = super::TrayState::default();
        state.owner_changed(Some(":org.kwin"));
        let snapshot = |revision: i32| super::Snapshot {
            generation: "alpha".to_owned(),
            revision,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };

        let (result, line) = state.publish_snapshot_from(Some(":org.other"), 2, snapshot(1), 0);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(
            line,
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision=1"
                    .to_owned()
            )
        );

        let (result, line) = state.publish_snapshot_from(Some(":org.other"), 2, snapshot(1), 1);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(line, None);

        let (result, line) = state.publish_snapshot_from(Some(":org.other"), 2, snapshot(2), 2);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert!(
            line.as_deref()
                .is_some_and(|line| line.contains("revision=2")),
            "distinct revision was hidden: {line:?}"
        );

        // A real owner transition re-arms: the same refusal identity under
        // the new epoch logs again. The raw owner never appears in records.
        state.owner_changed(Some(":org.other"));
        let (result, line) = state.publish_snapshot_from(Some(":org.kwin"), 2, snapshot(1), 3);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        let line = line.expect("owner change re-arms the refusal record");
        assert!(line.contains("revision=1"));
        assert!(!line.contains(":org.other"));
        assert!(!line.contains(":org.kwin"));

        // An idempotent owner signal does not re-arm: the repeat stays silent.
        state.owner_changed(Some(":org.other"));
        let (result, line) = state.publish_snapshot_from(Some(":org.kwin"), 2, snapshot(1), 4);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(line, None);
    }

    #[test]
    fn missing_sender_refusals_are_change_driven_and_rearmed_by_acceptance() {
        // The sender-less refusal shares the change-driven tracker with every
        // other refusal record: identical repeats stay silent, a distinct
        // revision or reason logs, and a visibly accepted change re-arms.
        // Only the fixed reason and the `i32` revision are ever carried.
        let mut state = super::TrayState::default();
        assert_eq!(
            state.collect_early_refusal("missing-sender", 3),
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=missing-sender revision=3"
                    .to_owned()
            )
        );
        assert_eq!(state.collect_early_refusal("missing-sender", 3), None);
        assert!(
            state
                .collect_early_refusal("missing-sender", 4)
                .as_deref()
                .is_some_and(|line| line.contains("revision=4")),
            "distinct revision was hidden"
        );
        assert!(
            state
                .collect_early_refusal("not-current-KWin-owner", 4)
                .as_deref()
                .is_some_and(|line| line.contains("reason=not-current-KWin-owner")),
            "distinct reason was hidden"
        );

        // A visibly accepted change re-arms the sender-less record.
        state.owner_changed(Some(":org.kwin"));
        let (result, _) = state.publish_snapshot_from(
            Some(":org.kwin"),
            2,
            super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 0,
                enabled: true,
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
            },
            0,
        );
        result.unwrap();
        let line = state
            .collect_early_refusal("missing-sender", 3)
            .expect("acceptance re-arms the sender-less record");
        assert!(line.contains("revision=3"));
        assert!(!line.contains(":org.kwin"));
    }

    #[test]
    fn diag_tracker_suppresses_repeats_and_scopes_recovery() {
        // Pure diagnostic-memory semantics: repeats suppress, accepted
        // changes and owner transitions clear everything, and signal success
        // re-arms only signal-stage suppression.
        let mut tracker = super::TrayDiagTracker::default();
        let signal = super::signal_emission_failed_line();
        assert_eq!(
            signal,
            "omnitiler:route-diag component=tray-endpoint stage=signal event=emit outcome=emission-failed"
        );
        assert_eq!(tracker.failure_line(signal.clone()), Some(signal.clone()));
        assert_eq!(tracker.failure_line(signal.clone()), None);
        tracker.note_signal_success();
        assert_eq!(
            tracker.failure_line(signal.clone()),
            Some(signal.clone()),
            "signal recovery must re-arm the signal record"
        );

        let refusal = super::publish_early_refusal_line("not-current-KWin-owner", 7);
        assert_eq!(tracker.failure_line(refusal.clone()), Some(refusal.clone()));
        tracker.note_signal_success();
        assert_eq!(
            tracker.failure_line(refusal.clone()),
            None,
            "signal success must not clear publish-stage suppression"
        );
        tracker.note_accepted_change();
        assert_eq!(
            tracker.failure_line(refusal.clone()),
            Some(refusal.clone()),
            "accepted change must clear failure memory"
        );
        tracker.note_owner_change();
        assert_eq!(
            tracker.failure_line(refusal.clone()),
            Some(refusal.clone()),
            "owner change must clear failure memory"
        );
    }

    #[test]
    fn endpoint_level_repeated_refusals_collect_once_then_silence() {
        // Collection through the endpoint (no caller locks held): the first
        // refusal for one identity returns its pending record, the identical
        // repeat returns none, and the record leaks no owner or raw detail.
        let endpoint = super::TrayEndpoint::new(Some(":org.kwin"));
        let snapshot = |revision: i32, enabled: bool| super::Snapshot {
            generation: "alpha".to_owned(),
            revision,
            enabled,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let (result, _) =
            endpoint.publish_authenticated_snapshot(":org.kwin", 2, snapshot(0, true));
        result.unwrap();

        let (result, line) =
            endpoint.publish_authenticated_snapshot(":org.kwin", 2, snapshot(0, false));
        assert!(result.is_err());
        let first = line.expect("first refusal collects a record");
        assert!(
            first.contains("reason=invalid-transition generation=alpha revision=0 enabled=false")
        );
        assert!(!first.contains(":org.kwin"));

        let (result, line) =
            endpoint.publish_authenticated_snapshot(":org.kwin", 2, snapshot(0, false));
        assert!(result.is_err());
        assert_eq!(line, None);
    }

    #[test]
    fn private_bus_second_request_surfaces_name_taken() {
        // End-to-end proof of the zbus 5.19 behavior the single-instance
        // path depends on: a taken `DoNotQueue` name arrives as
        // `Err(NameTaken)`, and only that error maps to exit 0.
        let bus = PrivateBus::start();
        let first = bus.session();
        first
            .request_name_with_flags(
                super::SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("first holder acquires the tray name");
        let second = bus.session();
        let taken = second.request_name_with_flags(
            super::SERVICE,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        );
        assert!(
            matches!(&taken, Err(zbus::Error::NameTaken)),
            "zbus must surface a taken DoNotQueue name as Err(NameTaken), got: {taken:?}"
        );
        assert_eq!(
            super::classify_name_request(taken),
            Ok(super::NameAcquire::Taken)
        );
    }

    #[test]
    fn post_subscribe_owner_change_is_visible_on_armed_serving_stream() {
        // Pins the mechanism behind subscribe-after-arm: a KWin change after
        // subscription is sequenced on the armed serving stream, and folding
        // its payload in receive order (after the baseline floor) converges
        // the cached epoch exactly.
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::capture_kwin_baseline(&serving, &auth));
        assert_eq!(auth.latest_owner(), Some(None));
        let mut state = super::TrayState::default();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let mut seen_position = None;
        for message in messages {
            let message = message.expect("queued message reads");
            let position = message.recv_position();
            if super::is_name_owner_changed_signal(&message) {
                let (name, _old, new): (String, String, String) =
                    message.body().deserialize().expect("owner signal parses");
                if name == super::KWIN_SERVICE {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    auth.note_selected_owner_change(position, owner);
                    state.owner_changed(owner);
                    seen_position = Some(position);
                    auth.mark_processed(position);
                    break;
                }
            }
            auth.mark_processed(position);
        }
        let seen_position = seen_position.expect("post-subscribe acquire is queued");
        assert_eq!(state.owner.as_deref(), Some(holder_unique.as_str()));
        assert_eq!(
            auth.owner_at(seen_position),
            Some((seen_position, Some(holder_unique.clone())))
        );
    }

    #[test]
    fn kwin_signal_application_converges_in_receive_order() {
        // Ordered payload fold on the serving connection: acquire/release/
        // acquire converges to the final owner at quiescence (positions are
        // bus-ordered, so no stale replay can wedge the epoch), and a real
        // loss clears it fail-closed.
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        let endpoint = super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        let watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
        let our_unique = serving
            .unique_name()
            .map(|name| name.to_string())
            .expect("serving connection has a unique name");
        let observer = super::spawn_tray_observer(
            &serving,
            messages,
            endpoint.clone(),
            Arc::clone(&auth),
            Some(our_unique),
            Arc::clone(&watcher_owner),
        )
        .expect("spawn drainer");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::capture_kwin_baseline(&serving, &auth));
        let h1 = bus.session();
        h1.request_name_with_flags(
            super::KWIN_SERVICE,
            zbus::fdo::RequestNameFlags::DoNotQueue.into(),
        )
        .expect("holder one acquires the KWin name");
        drop(h1);
        let h2 = bus.session();
        let start = std::time::Instant::now();
        loop {
            match h2.request_name_with_flags(
                super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            ) {
                Ok(_) => break,
                Err(_) if start.elapsed() < std::time::Duration::from_secs(5) => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(error) => panic!("holder two never acquires the KWin name: {error:?}"),
            }
        }
        let h2_unique = h2
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder two has a unique name");
        let converged = |endpoint: &super::TrayEndpoint, auth: &super::TrayAuth| {
            auth.latest_owner() == Some(Some(h2_unique.clone()))
                && super::lock_tray_state(&endpoint.state).owner.as_deref()
                    == Some(h2_unique.as_str())
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !converged(&endpoint, &auth) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(converged(&endpoint, &auth), "drainer must converge to h2");
        // Lifetime freshness: far-future views stay current while the epoch
        // and snapshot stand (no elapsed expiry, no heartbeat needed).
        let (result, _) = endpoint.publish_authenticated_snapshot(
            &h2_unique,
            2,
            super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 0,
                enabled: true,
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
            },
        );
        result.unwrap();
        assert!(
            super::lock_tray_state(&endpoint.state)
                .view(u64::MAX / 2)
                .current
        );
        h2.release_name(super::KWIN_SERVICE)
            .expect("holder two releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while super::lock_tray_state(&endpoint.state).owner.is_some()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(super::lock_tray_state(&endpoint.state).owner, None);
        assert!(!super::lock_tray_state(&endpoint.state).view(0).current);
        observer.shutdown();
    }

    #[test]
    fn private_bus_first_publish_snapshot_immediately_after_startup_name_publication() {
        // Regression for the post-build dispatch race: `at` registers
        // the dispatch channel asynchronously, so publishing the tray
        // name first would leave the first `PublishSnapshot`
        // undispatched forever. The holder subscribes to the tray's
        // `NameOwnerChanged` and publishes immediately when the
        // acquisition arrives — before startup returns — so no
        // post-publication scheduling gap can hide the race. A
        // watchdog turns a never-dispatched call into a failure
        // instead of a hang.
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        let endpoint = super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        let projection = endpoint.projection();
        let watcher_owner = Arc::new(Mutex::new(WatcherState::default()));
        let our_unique = serving
            .unique_name()
            .map(|name| name.to_string())
            .expect("serving connection has a unique name");
        let observer = super::spawn_tray_observer(
            &serving,
            messages,
            endpoint.clone(),
            Arc::clone(&auth),
            Some(our_unique),
            Arc::clone(&watcher_owner),
        )
        .expect("spawn drainer");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::capture_kwin_baseline(&serving, &auth));
        // Apply the startup baseline exactly as `run` does, so the
        // cached epoch is the holder before the first publish.
        let baseline_owner = auth.latest_owner().expect("baseline captured");
        endpoint.owner_changed(baseline_owner.as_deref());
        assert_eq!(
            super::lock_tray_state(&endpoint.state).owner.as_deref(),
            Some(holder_unique.as_str())
        );
        // Arm the holder before startup so the publisher reacts to the
        // acquisition signal, not to a later readiness query.
        let messages = zbus::blocking::MessageIterator::from(&holder);
        super::subscribe_owner_changes(&holder).expect("subscribe publisher before startup");
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let result = (|| -> Result<(), String> {
                let mut acquired = false;
                for message in messages {
                    let message =
                        message.map_err(|error| format!("holder stream failed: {error:?}"))?;
                    if super::is_name_owner_changed_signal(&message)
                        && let Ok((name, _old, new)) =
                            message.body().deserialize::<(String, String, String)>()
                        && name == super::SERVICE
                        && !new.is_empty()
                        && new != super::NAME_HAS_NO_OWNER
                    {
                        acquired = true;
                        break;
                    }
                }
                if !acquired {
                    return Err("holder stream ended before tray acquisition".to_owned());
                }
                holder
                    .call_method(
                        Some(super::SERVICE),
                        super::OBJECT,
                        Some(super::INTERFACE),
                        super::METHOD,
                        &(super::TRAY_SCHEMA, "alpha", 0, true, "", true, true),
                    )
                    .map(|_| ())
                    .map_err(|error| format!("first PublishSnapshot failed: {error:?}"))
            })();
            let _ = reply_tx.send(result);
        });
        let acquired =
            super::register_tray_objects_and_request_name(&serving, &endpoint, &projection, &auth)
                .expect("startup registration and name publication succeed");
        assert_eq!(acquired, super::NameAcquire::Acquired);
        let first_publish = reply_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("first PublishSnapshot must be dispatched and answered, not hung");
        first_publish.expect("first PublishSnapshot must be accepted");
        let view = super::lock_tray_state(&endpoint.state).view(0);
        assert!(view.current, "first publication must activate the tray");
        assert_eq!(
            view.snapshot.map(|snapshot| snapshot.generation),
            Some("alpha".to_owned())
        );
        observer.shutdown();
    }

    #[test]
    fn service_loss_decision_uses_ordered_acquire_state() {
        // The drainer marks acquisition only from the ordered stream and
        // decides loss purely from (name, new owner, ours, acquired):
        // pre-acquisition signals never count, post-acquisition loss is
        // terminal, and a closed authority refuses instead of retaining a
        // stale owner.
        assert!(!super::tray_name_lost_after_acquire(
            super::SERVICE,
            Some(":1.9"),
            Some(":1.9"),
            false
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::SERVICE,
            Some(":1.9"),
            Some(":1.9"),
            true
        ));
        assert!(super::tray_name_lost_after_acquire(
            super::SERVICE,
            None,
            Some(":1.9"),
            true
        ));
        assert!(super::tray_name_lost_after_acquire(
            super::SERVICE,
            Some(":1.2"),
            Some(":1.9"),
            true
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::KWIN_SERVICE,
            None,
            Some(":1.9"),
            true
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::SERVICE,
            None,
            None,
            true
        ));
        let auth = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth.close();
        assert!(auth.is_closed());
        assert_eq!(auth.latest_owner(), None);
        let probe = zbus::Message::method_call(super::OBJECT, super::METHOD)
            .expect("method call builds")
            .build(&())
            .expect("message builds");
        assert_eq!(auth.owner_at(probe.recv_position()), None);
    }

    #[test]
    fn pending_waiter_refreshes_changed_waker() {
        // A waiter repolled with a changed waker (task/executor move)
        // must register the new waker (append-if-distinct by will_wake,
        // broker pattern): it is woken exactly once despite repeated
        // same-waker polls, rather than never.
        use std::pin::Pin;
        use std::sync::atomic::AtomicUsize;
        use std::task::{Context, Poll, Wake, Waker};

        struct CountingWaker(Arc<AtomicUsize>);

        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }

            fn wake_by_ref(self: &Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let auth = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        let probe = zbus::Message::method_call(super::OBJECT, super::METHOD)
            .expect("method call builds")
            .build(&())
            .expect("message builds");
        let target = probe.recv_position();
        let first_wakes = Arc::new(AtomicUsize::new(0));
        let second_wakes = Arc::new(AtomicUsize::new(0));
        let first = Waker::from(Arc::new(CountingWaker(Arc::clone(&first_wakes))));
        let second = Waker::from(Arc::new(CountingWaker(Arc::clone(&second_wakes))));
        let mut waiter = super::PendingWaiter {
            auth: &auth,
            target,
        };
        let mut first_cx = Context::from_waker(&first);
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut first_cx),
            Poll::Pending
        ));
        let mut second_cx = Context::from_waker(&second);
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Pending
        ));
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Pending
        ));
        auth.mark_processed(target);
        assert_eq!(
            second_wakes.load(Ordering::SeqCst),
            1,
            "changed waker must be woken exactly once (deduped)"
        );
        assert_eq!(
            first_wakes.load(Ordering::SeqCst),
            1,
            "earlier distinct waker registration is retained under append-if-distinct"
        );
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Ready(true)
        ));
    }

    #[test]
    fn request_ticket_claims_direct_message_position() {
        // The serving wrapper registers the dispatched Message directly
        // (broker pattern): the handler claims that exact receive
        // position by sender/serial, a duplicate registration makes the
        // slot ambiguous (fail closed), and ticket drop releases it.
        use std::num::NonZeroU32;
        let auth = Arc::new(super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned()));
        let message = zbus::Message::method_call(super::OBJECT, super::METHOD)
            .expect("method call builds")
            .interface(super::INTERFACE)
            .expect("interface sets")
            .sender(":1.7")
            .expect("sender sets")
            .serial(NonZeroU32::new(9).expect("nonzero serial"))
            .build(&(2, "alpha", 0, true, "", true, true))
            .expect("message builds");
        let position = message.recv_position();
        let ticket = super::TrayAuth::register_request(&auth, &message).expect("ticket registers");
        assert_eq!(auth.claim_request(&message.header()), Some(position));
        let duplicate =
            super::TrayAuth::register_request(&auth, &message).expect("duplicate registers");
        assert_eq!(
            auth.claim_request(&message.header()),
            None,
            "duplicate in-flight sender/serial must fail closed"
        );
        drop(ticket);
        drop(duplicate);
        assert_eq!(auth.claim_request(&message.header()), None);
        let fresh = super::TrayAuth::register_request(&auth, &message)
            .expect("fresh ticket registers after release");
        assert_eq!(auth.claim_request(&message.header()), Some(position));
        drop(fresh);
    }

    #[test]
    fn failed_baseline_fallback_adopts_proven_owner_and_publication_activates() {
        // Regression: startup capture failed (baseline unknown), so the
        // first authenticated publication triggers the one live fallback.
        // With proven ordering (no transition since the request and the
        // fallback, drainer-processed), the proven owner is adopted into
        // the still-unknown cached epoch under the operation lock and the
        // publication activates. A transition noted after the fallback
        // refuses adoption instead (never trust a future state for an
        // earlier call, never move a known owner from an unverified
        // sender).
        use std::num::NonZeroU32;
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        auth.mark_baseline_unknown();
        let endpoint = super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        // Drainer-lite: notes KWin transitions and marks every message
        // processed, exactly the ordering the fallback barrier waits on.
        let drain_auth = Arc::clone(&auth);
        let drainer = thread::spawn(move || {
            for message in messages {
                if drain_auth.is_closed() {
                    break;
                }
                let Ok(message) = message else { break };
                let position = message.recv_position();
                if super::is_name_owner_changed_signal(&message)
                    && let Ok((name, _old, new)) =
                        message.body().deserialize::<(String, String, String)>()
                    && name == super::KWIN_SERVICE
                {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    drain_auth.note_selected_owner_change(position, owner);
                }
                drain_auth.mark_processed(position);
            }
        });
        let snapshot = || super::Snapshot {
            generation: "alpha".to_owned(),
            revision: 0,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let message = zbus::Message::method_call(super::OBJECT, super::METHOD)
            .expect("method call builds")
            .interface(super::INTERFACE)
            .expect("interface sets")
            .sender(holder_unique.as_str())
            .expect("sender sets")
            .serial(NonZeroU32::new(9).expect("nonzero serial"))
            .build(&(2, "alpha", 0, true, "", true, true))
            .expect("message builds");
        let ticket = super::TrayAuth::register_request(&auth, &message).expect("ticket registers");
        auth.mark_processed(message.recv_position());
        let (expected, target, proven_latest) =
            zbus::block_on(auth.resolve_authorized_owner(&message.header(), serving.inner()))
                .expect("fallback resolves the proven owner");
        assert_eq!(expected.as_deref(), Some(holder_unique.as_str()));
        let emitter = zbus::object_server::SignalEmitter::new(serving.inner(), super::OBJECT)
            .expect("publication emitter");
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            2,
            snapshot(),
            &emitter,
        ));
        result.unwrap();
        drop(ticket);
        let view = super::lock_tray_state(&endpoint.state).view(u64::MAX / 2);
        assert!(view.owner && view.current, "publication must activate");

        // Negative: a transition noted after the proven fallback blocks
        // adopting that now-stale proof into a fresh unknown epoch.
        holder
            .release_name(super::KWIN_SERVICE)
            .expect("holder releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while auth.latest_owner() != Some(None) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(auth.latest_owner(), Some(None), "loss must be noted");
        let endpoint2 = super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        {
            let _operation_guard = endpoint2.operation_lock.lock_blocking();
            assert!(
                endpoint2
                    .adopt_unknown_epoch_locked(&holder_unique, target, proven_latest)
                    .is_none(),
                "later transition must refuse stale adoption"
            );
        }
        let (result, _) = endpoint2.publish_authenticated_snapshot(&holder_unique, 2, snapshot());
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(super::lock_tray_state(&endpoint2.state).owner, None);
        auth.close();
        let _ = zbus::block_on(serving.inner().clone().close());
        let _ = drainer.join();
    }

    #[test]
    fn overlapping_publication_reuses_established_recovery_baseline() {
        // Regression: after a failed startup capture, concurrent
        // publications race the one live fallback. The first publisher
        // establishes the single recovery baseline; an overlapping
        // earlier publisher must reuse it under proven ordering instead
        // of being refused by the store-once boolean. A transition
        // between the earlier request and the baseline (including
        // A->B->A), an evicted history prefix covering that interval,
        // or a real transition after resolution all stay fail-closed
        // (the last through operation-lock revalidation).
        use std::num::NonZeroU32;
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        auth.mark_baseline_unknown();
        let endpoint = super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        // Drainer-lite: notes KWin transitions and marks every message
        // processed, exactly the ordering the fallback barrier waits on.
        let drain_auth = Arc::clone(&auth);
        let drainer = thread::spawn(move || {
            for message in messages {
                if drain_auth.is_closed() {
                    break;
                }
                let Ok(message) = message else { break };
                let position = message.recv_position();
                if super::is_name_owner_changed_signal(&message)
                    && let Ok((name, _old, new)) =
                        message.body().deserialize::<(String, String, String)>()
                    && name == super::KWIN_SERVICE
                {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    drain_auth.note_selected_owner_change(position, owner);
                }
                drain_auth.mark_processed(position);
            }
        });
        let snapshot = || super::Snapshot {
            generation: "alpha".to_owned(),
            revision: 0,
            enabled: true,
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
        };
        let make_message = |serial: u32| {
            zbus::Message::method_call(super::OBJECT, super::METHOD)
                .expect("method call builds")
                .interface(super::INTERFACE)
                .expect("interface sets")
                .sender(holder_unique.as_str())
                .expect("sender sets")
                .serial(NonZeroU32::new(serial).expect("nonzero serial"))
                .build(&(2, "alpha", 0, true, "", true, true))
                .expect("message builds")
        };
        let emitter = zbus::object_server::SignalEmitter::new(serving.inner(), super::OBJECT)
            .expect("publication emitter");

        // Contended overlap: register both publications (distinct
        // serials), poll the first resolve until it holds the
        // single-flight lock at its live query (Pending), then poll
        // the second — it must queue on the lock (Pending) instead of
        // racing its own query or reading stale unknown state.
        // Completing the first establishes the baseline; the second
        // then rechecks under the lock and reuses the same proven
        // baseline, and publish activates.
        let first_message = make_message(11);
        let first_ticket =
            super::TrayAuth::register_request(&auth, &first_message).expect("ticket registers");
        let overlapping_message = make_message(12);
        let overlapping_ticket = super::TrayAuth::register_request(&auth, &overlapping_message)
            .expect("ticket registers");
        auth.mark_processed(first_message.recv_position());
        let first_header = first_message.header();
        let overlapping_header = overlapping_message.header();
        let mut first_resolve =
            Box::pin(auth.resolve_authorized_owner(&first_header, serving.inner()));
        let mut overlapping_resolve =
            Box::pin(auth.resolve_authorized_owner(&overlapping_header, serving.inner()));
        let mut poll_cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            matches!(
                first_resolve.as_mut().poll(&mut poll_cx),
                std::task::Poll::Pending
            ),
            "first resolve must pend at its fallback query holding the flight lock"
        );
        assert!(
            matches!(
                overlapping_resolve.as_mut().poll(&mut poll_cx),
                std::task::Poll::Pending
            ),
            "overlapping resolve must queue on the flight lock"
        );
        let (first_expected, _first_target, first_proven_latest) =
            zbus::block_on(first_resolve).expect("fallback resolves the proven owner");
        assert_eq!(first_expected.as_deref(), Some(holder_unique.as_str()));
        let (expected, target, proven_latest) = zbus::block_on(overlapping_resolve)
            .expect("overlapping publisher must reuse the established recovery baseline");
        assert_eq!(expected.as_deref(), Some(holder_unique.as_str()));
        assert_eq!(
            proven_latest, first_proven_latest,
            "overlapping publisher must reuse the single established baseline"
        );
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            2,
            snapshot(),
            &emitter,
        ));
        result.unwrap();
        let view = super::lock_tray_state(&endpoint.state).view(u64::MAX / 2);
        assert!(
            view.owner && view.current,
            "reused publication must activate"
        );

        // A real transition after resolution fails closed under the
        // operation lock instead of trusting the reused proof.
        holder
            .release_name(super::KWIN_SERVICE)
            .expect("holder releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while auth.latest_owner() != Some(None) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(auth.latest_owner(), Some(None), "loss must be noted");
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            2,
            snapshot(),
            &emitter,
        ));
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);

        // Unit-level negatives on fresh authorities, using real serving
        // positions as opaque receive-order ordinals.
        let query_position = |serving: &zbus::blocking::Connection| {
            super::query_kwin_owner_blocking(serving)
                .expect("owner query succeeds")
                .0
        };
        let early = query_position(&serving);
        let transition_b = query_position(&serving);
        let transition_a = query_position(&serving);
        let baseline = query_position(&serving);
        assert!(early < transition_b);
        assert!(transition_b < transition_a);
        assert!(transition_a < baseline);

        // No transition between request and baseline: reuse succeeds.
        let auth_reuse = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_reuse.mark_processed(baseline);
        assert!(auth_reuse.store_baseline(baseline, Some(":1.101".to_owned()), true));
        assert_eq!(
            auth_reuse.recovery_baseline_reuse(early),
            Some((Some(":1.101".to_owned()), early, baseline))
        );

        // A->B->A between request and baseline refuses reuse.
        let auth_aba = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_aba.mark_processed(baseline);
        assert!(auth_aba.note_selected_owner_change(transition_b, Some(":1.102")));
        assert!(auth_aba.note_selected_owner_change(transition_a, Some(":1.101")));
        assert!(auth_aba.store_baseline(baseline, Some(":1.101".to_owned()), true));
        assert!(!auth_aba.no_transition_since(early, baseline, Some(":1.101")));
        assert_eq!(auth_aba.recovery_baseline_reuse(early), None);

        // A single transition between request and baseline refuses reuse.
        let auth_step = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_step.mark_processed(baseline);
        assert!(auth_step.note_selected_owner_change(transition_b, Some(":1.102")));
        assert!(auth_step.store_baseline(baseline, Some(":1.102".to_owned()), true));
        assert_eq!(auth_step.recovery_baseline_reuse(early), None);

        // Evicted prefix: more transitions than the bounded history
        // after the request push the interval's early entries out;
        // reuse must refuse rather than trust the retained suffix.
        let auth_evicted = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        let evict_target = query_position(&serving);
        let mut last_position = evict_target;
        for index in 0..70 {
            last_position = query_position(&serving);
            let owner = if index % 2 == 0 { ":1.201" } else { ":1.202" };
            assert!(auth_evicted.note_selected_owner_change(last_position, Some(owner)));
        }
        let evict_baseline = query_position(&serving);
        assert!(evict_target < last_position);
        assert!(last_position < evict_baseline);
        auth_evicted.mark_processed(evict_baseline);
        assert!(auth_evicted.store_baseline(evict_baseline, Some(":1.202".to_owned()), true));
        assert!(!auth_evicted.no_transition_since(evict_target, evict_baseline, Some(":1.202")));
        assert_eq!(auth_evicted.recovery_baseline_reuse(evict_target), None);

        drop(first_ticket);
        drop(overlapping_ticket);
        auth.close();
        let _ = zbus::block_on(serving.inner().clone().close());
        let _ = drainer.join();
    }

    #[test]
    fn startup_reconfigure_message_shape_is_kwin_no_reply() {
        // Shape only: tests must never send this (a real send reloads KWin
        // configuration). The production path sends exactly one, after
        // service-name acquisition.
        let message = super::request_kwin_reconfigure_message().expect("message builds");
        let header = message.header();
        assert_eq!(header.message_type(), zbus::message::Type::MethodCall);
        assert_eq!(header.path().expect("path").as_str(), "/KWin");
        assert_eq!(
            header.interface().expect("interface").as_str(),
            "org.kde.KWin"
        );
        assert_eq!(header.member().expect("member").as_str(), "reconfigure");
        assert_eq!(
            header.destination().expect("destination").as_str(),
            "org.kde.KWin"
        );
        assert!(
            header
                .primary()
                .flags()
                .contains(zbus::message::Flags::NoReplyExpected),
            "startup seeding must be fire-and-forget"
        );
    }
}
