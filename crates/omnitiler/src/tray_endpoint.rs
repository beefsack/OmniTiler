use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Deserialize;

use zbus::message::Sequence;
use zbus::object_server::SignalEmitter;

use crate::tray::TrayProjection;

mod auth;
mod service;

pub use service::run;

use auth::{TrayAuth, authorized_publisher, publisher_is_authorized};

pub const SERVICE: &str = "com.omnitiler.Tray";
pub const OBJECT: &str = "/com/omnitiler/Tray";
pub const INTERFACE: &str = "com.omnitiler.Tray1";
pub const METHOD: &str = "PublishSnapshot";
pub const KWIN_SERVICE: &str = "org.kde.KWin";
const NAME_HAS_NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";
const MAX_GENERATION_HISTORY: usize = 256;

pub const TRAY_SCHEMA: i32 = 4;
/// Maximum accepted workspace scope length. The scope is a live KWin
/// backing-desktop id, never logged; the bound keeps retained state bounded.
pub const MAX_SCOPE_LEN: usize = 256;
/// Maximum accepted roster JSON length (the eighth wire argument). The
/// roster is published only on menu change; the bound keeps the retained
/// render state and the strict parse bounded.
pub const MAX_ROSTER_JSON_LEN: usize = 1024 * 1024;
/// Maximum accepted roster outputs per snapshot.
pub const MAX_ROSTER_OUTPUTS: usize = 16;
/// Maximum accepted roster workspaces per output per snapshot.
pub const MAX_ROSTER_WORKSPACES_PER_OUTPUT: usize = 256;

const INVALID_SCHEMA_OR_GENERATION: &str = "schema or generation is invalid";
const INVALID_ROSTER: &str = "roster is invalid";

fn invalid_roster_error() -> TrayError {
    TrayError::InvalidSnapshot(INVALID_ROSTER.to_owned())
}

/// Rendered-world roster carried by the ninth `PublishSnapshot`
/// argument: the bound broker generation and the presentation revision
/// of the facts first drawn, plus the pager outputs in source order.
/// `generation`/`revision` here are rendered *world* values, distinct
/// from the outer tray publisher generation/revision fences. Keys and
/// workspace ids are logical opaque ids; native ids never cross.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roster {
    pub generation: String,
    pub revision: String,
    pub outputs: Vec<RosterOutput>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterOutput {
    pub key: String,
    pub origin: Option<(i32, i32)>,
    pub primary: bool,
    pub workspaces: Vec<RosterWorkspace>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterWorkspace {
    pub id: String,
    pub ordinal: u32,
    pub active: bool,
    pub spare: bool,
    pub selectable: bool,
    pub occupancy_unknown: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RosterWire {
    generation: String,
    revision: String,
    outputs: Vec<RosterOutputWire>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RosterOutputWire {
    key: String,
    #[serde(deserialize_with = "de_required_nullable_origin")]
    origin: Option<serde_json::Value>,
    primary: bool,
    workspaces: Vec<RosterWorkspaceWire>,
}

/// The `origin` key is required but nullable: `null` or `[x, y]`.
/// Plain `Option` fields would silently default a missing key to
/// `None`, which the wire contract refuses.
fn de_required_nullable_origin<'de, D>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<serde_json::Value>::deserialize(deserializer)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RosterWorkspaceWire {
    id: String,
    ordinal: u32,
    active: bool,
    spare: bool,
    selectable: bool,
    #[serde(rename = "occupancyUnknown")]
    occupancy_unknown: bool,
}

/// Strictly parse the eighth wire argument: JSON `null` before any
/// current rendered world, otherwise the exact roster object. Unknown
/// or duplicate fields, wrong types, and out-of-bound values refuse
/// before any state mutation.
pub(crate) fn parse_roster(roster_json: &str) -> Result<Option<Roster>, TrayError> {
    if roster_json.len() > MAX_ROSTER_JSON_LEN {
        return Err(invalid_roster_error());
    }
    let wire: Option<RosterWire> =
        serde_json::from_str(roster_json).map_err(|_| invalid_roster_error())?;
    let Some(wire) = wire else {
        return Ok(None);
    };
    let mut outputs = Vec::with_capacity(wire.outputs.len());
    for output in wire.outputs {
        let origin = match output.origin {
            None => None,
            Some(value) => {
                let items = value.as_array().ok_or_else(invalid_roster_error)?;
                if items.len() != 2 {
                    return Err(invalid_roster_error());
                }
                let coord = |index: usize| -> Result<i32, TrayError> {
                    items[index]
                        .as_i64()
                        .filter(|value| (i32::MIN as i64..=i32::MAX as i64).contains(value))
                        .map(|value| value as i32)
                        .ok_or_else(invalid_roster_error)
                };
                let point = (coord(0)?, coord(1)?);
                // Same carried-geometry bound as the v4 world report
                // and the TS bridge (`MENU_COORDINATE_BOUND`).
                if !tiler_core::bounds::valid_carried_point(point.0, point.1) {
                    return Err(invalid_roster_error());
                }
                Some(point)
            }
        };
        let mut workspaces = Vec::with_capacity(output.workspaces.len());
        for workspace in output.workspaces {
            workspaces.push(RosterWorkspace {
                id: workspace.id,
                ordinal: workspace.ordinal,
                active: workspace.active,
                spare: workspace.spare,
                selectable: workspace.selectable,
                occupancy_unknown: workspace.occupancy_unknown,
            });
        }
        outputs.push(RosterOutput {
            key: output.key,
            origin,
            primary: output.primary,
            workspaces,
        });
    }
    let roster = Roster {
        generation: wire.generation,
        revision: wire.revision,
        outputs,
    };
    validate_roster(&roster)?;
    Ok(Some(roster))
}

fn canonical_u64_text(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && (value.len() == 1 || !value.starts_with('0'))
        && value.parse::<u64>().is_ok()
}

/// Semantic roster validation shared by the wire parse and typed
/// snapshots: rendered-world identity shape, opaque exact-pair ids,
/// and per-output uniqueness unambiguous rows. Duplicate keys/ids or
/// ordinals, multiple actives per output, and out-of-bound counts
/// refuse as an invalid roster.
fn validate_roster(roster: &Roster) -> Result<(), TrayError> {
    if !tiler_core::ids::is_generation_id(&roster.generation)
        || !canonical_u64_text(&roster.revision)
        || roster.outputs.len() > MAX_ROSTER_OUTPUTS
    {
        return Err(invalid_roster_error());
    }
    let mut keys: Vec<&str> = Vec::with_capacity(roster.outputs.len());
    for output in &roster.outputs {
        if !tiler_core::bounds::is_opaque_id(&output.key)
            || keys.contains(&output.key.as_str())
            || output.workspaces.len() > MAX_ROSTER_WORKSPACES_PER_OUTPUT
        {
            return Err(invalid_roster_error());
        }
        keys.push(output.key.as_str());
        let mut ids: Vec<&str> = Vec::with_capacity(output.workspaces.len());
        let mut ordinals: Vec<u32> = Vec::with_capacity(output.workspaces.len());
        let mut active_count = 0_usize;
        for workspace in &output.workspaces {
            if !tiler_core::bounds::is_opaque_id(&workspace.id)
                || workspace.ordinal == 0
                || ids.contains(&workspace.id.as_str())
                || ordinals.contains(&workspace.ordinal)
            {
                return Err(invalid_roster_error());
            }
            ids.push(workspace.id.as_str());
            ordinals.push(workspace.ordinal);
            if workspace.active {
                active_count += 1;
            }
        }
        if active_count > 1 {
            return Err(invalid_roster_error());
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub generation: String,
    pub revision: i32,
    pub enabled: bool,
    pub current_output: String,
    pub current_scope: String,
    pub tiled: bool,
    pub default_tiled: bool,
    pub roster: Option<Roster>,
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

    // Schema-4 snapshot carries 9 wire args; the arity is the D-Bus contract.
    // `current_output` is the exact output the producer resolved its
    // current scope on (one read), so shared-mode toggles address the
    // shown pair instead of guessing among outputs carrying the same
    // logical workspace. No compatibility path: other schemas refuse.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_snapshot(
        &mut self,
        schema: i32,
        generation: String,
        revision: i32,
        enabled: bool,
        current_output: String,
        current_scope: String,
        tiled: bool,
        default_tiled: bool,
        roster_json: String,
        now_ms: u64,
    ) -> Result<(), TrayError> {
        let roster = parse_roster(&roster_json)?;
        self.apply_snapshot(
            schema,
            Snapshot {
                generation,
                revision,
                enabled,
                current_output,
                current_scope,
                tiled,
                default_tiled,
                roster,
            },
            now_ms,
        )
    }

    fn apply_snapshot(
        &mut self,
        schema: i32,
        incoming: Snapshot,
        now_ms: u64,
    ) -> Result<(), TrayError> {
        if schema != TRAY_SCHEMA
            || !valid_generation(&incoming.generation)
            || incoming.current_scope.len() > MAX_SCOPE_LEN
            || incoming.current_output.len() > MAX_SCOPE_LEN
        {
            return Err(TrayError::InvalidSnapshot(
                INVALID_SCHEMA_OR_GENERATION.to_owned(),
            ));
        }
        if let Some(roster) = incoming.roster.as_ref() {
            validate_roster(roster)?;
        }

        if self.owner.is_none() {
            return Ok(());
        }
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

    /// Collects the bounded refusal record for a strictly rejected
    /// roster through the change-driven tracker. Only the validated
    /// generation token, the `i32` revision, and the typed state labels
    /// are carried; roster ids are never logged. Diagnostic-only.
    pub(crate) fn collect_invalid_roster(
        &mut self,
        generation: Option<&str>,
        revision: i32,
        enabled: bool,
        tiled: bool,
        default_tiled: bool,
    ) -> Option<String> {
        let error = invalid_roster_error();
        publish_outcome_line(
            false,
            &Err(error),
            generation,
            revision,
            enabled,
            tiled,
            default_tiled,
        )
        .and_then(|line| self.diag.failure_line(line))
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
        let result = self.apply_snapshot(schema, snapshot, now_ms);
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
    } else if message == "roster is invalid" {
        "invalid-roster"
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
        Self::new_with_menu_path(initial_owner, crate::tray::unit_menu_path())
    }

    pub fn new_with_menu_path(initial_owner: Option<&str>, menu_path: String) -> Self {
        let mut state = TrayState::default();
        state.owner_changed(initial_owner);
        let state = Arc::new(Mutex::new(state));
        let last_status = Arc::new(Mutex::new(None));
        let started = Instant::now();
        let projection = TrayProjection::with_menu_path(
            Arc::clone(&state),
            started,
            Arc::clone(&last_status),
            menu_path,
        );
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
    // Schema-4 D-Bus arity is the wire contract (9 args + header/emitter).
    #[allow(clippy::too_many_arguments)]
    async fn publish_snapshot(
        &self,
        schema: i32,
        generation: String,
        revision: i32,
        enabled: bool,
        current_output: String,
        current_scope: String,
        tiled: bool,
        default_tiled: bool,
        roster_json: String,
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
        // Strict roster parse outside every lock, after authorization
        // and before any mutation: malformed or old wire refuses with
        // the bounded invalid-roster record and leaves state untouched.
        let roster = match parse_roster(&roster_json) {
            Ok(roster) => roster,
            Err(error) => {
                let logged_generation = valid_generation(&generation).then(|| generation.clone());
                let line = lock_tray_state(&self.state).collect_invalid_roster(
                    logged_generation.as_deref(),
                    revision,
                    enabled,
                    tiled,
                    default_tiled,
                );
                if let Some(line) = line {
                    emit_tray_diag(&line);
                }
                return Err(error);
            }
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
                    current_output,
                    current_scope,
                    tiled,
                    default_tiled,
                    roster,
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

#[cfg(test)]
mod tests {
    use super::{
        invalid_snapshot_reason, kwin_startup_query_failed_line, owner_outcome_line,
        publish_early_refusal_line, publish_outcome_line, status_projected_line,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::Duration;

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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            super::TRAY_SCHEMA,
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
            super::TRAY_SCHEMA,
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        super::lock_tray_state(&endpoint.state)
            .publish_snapshot_from(
                Some(":1.7"),
                super::TRAY_SCHEMA,
                snapshot("gen-1", 5, true),
                0,
            )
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
            super::TRAY_SCHEMA,
            snapshot("gen-1", 5, true),
            1,
        );
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        // Stale same-generation revision still refuses.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            super::TRAY_SCHEMA,
            snapshot("gen-1", 4, true),
            2,
        );
        assert!(result.is_err());
        // Fresh same-generation same-revision heartbeat recovers.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            super::TRAY_SCHEMA,
            snapshot("gen-1", 5, true),
            3,
        );
        assert!(result.is_ok(), "same-revision heartbeat must recover once");
        assert!(super::lock_tray_state(&endpoint.state).view(3).current);
        // One-shot is consumed: stale and mismatched-owner replays refuse again.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            super::TRAY_SCHEMA,
            snapshot("gen-1", 4, true),
            4,
        );
        assert!(
            result.is_err(),
            "ordinary revision floor returns after recovery"
        );
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.8"),
            super::TRAY_SCHEMA,
            snapshot("gen-1", 5, true),
            5,
        );
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        // A new generation still needs revision 0.
        let (result, _) = super::lock_tray_state(&endpoint.state).publish_snapshot_from(
            Some(":1.7"),
            super::TRAY_SCHEMA,
            snapshot("gen-2", 1, true),
            6,
        );
        assert!(result.is_err());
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "beta".to_owned(),
                        revision: 1,
                        enabled: false,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "beta".to_owned(),
                        revision: 0,
                        enabled: false,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
                    super::TRAY_SCHEMA,
                    super::Snapshot {
                        generation: "alpha".to_owned(),
                        revision: 1,
                        enabled: true,
                        current_output: String::new(),
                        current_scope: String::new(),
                        tiled: true,
                        default_tiled: true,
                        roster: None,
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        state
            .publish_snapshot_from(Some(":org.kwin"), super::TRAY_SCHEMA, snapshot(), 0)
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
                .publish_snapshot_from(Some(":org.kwin"), super::TRAY_SCHEMA, snapshot(), 1)
                .0
                .unwrap_err(),
            super::TrayError::UnauthorizedPublisher
        );
        state
            .publish_snapshot_from(Some(":org.new-kwin"), super::TRAY_SCHEMA, snapshot(), 1)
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
            super::TRAY_SCHEMA,
            super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 1,
                enabled: true,
                current_output: String::new(),
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
                roster: None,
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
                super::TRAY_SCHEMA,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 1,
                    enabled: true,
                    current_output: String::new(),
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                    roster: None,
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
                super::TRAY_SCHEMA,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 1,
                    enabled: true,
                    current_output: String::new(),
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                    roster: None,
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
                super::TRAY_SCHEMA,
                super::Snapshot {
                    generation: "alpha".to_owned(),
                    revision: 2,
                    enabled: true,
                    current_output: String::new(),
                    current_scope: String::new(),
                    tiled: true,
                    default_tiled: true,
                    roster: None,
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        // Any sender while unknown: refused, no resync from publication.
        let (result, _) =
            state.publish_snapshot_from(Some(":1.9"), super::TRAY_SCHEMA, snapshot(0), 0);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner, None);
        let (result, _) =
            state.publish_snapshot_from(Some(":1.7"), super::TRAY_SCHEMA, snapshot(0), 1);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner, None);
        // Owner signal resyncs the epoch; the same publisher now accepts,
        // with the accepted record as recovery evidence.
        state.owner_changed(Some(":1.7"));
        let (result, line) =
            state.publish_snapshot_from(Some(":1.7"), super::TRAY_SCHEMA, snapshot(0), 2);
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
        let (result, _) =
            state.publish_snapshot_from(Some(":1.8"), super::TRAY_SCHEMA, snapshot(0), 3);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(state.owner.as_deref(), Some(":1.7"));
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let triple = |state: &super::TrayState| {
            (
                state.generation.clone(),
                state.revision,
                state.snapshot.clone(),
            )
        };
        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                super::TRAY_SCHEMA,
                snapshot("alpha", 0, true),
                0,
            )
            .0
            .unwrap();
        assert_eq!(
            publish_outcome_line(true, &Ok(()), Some("alpha"), 0, true, true, true).unwrap(),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=0 enabled=true tiled=true defaultTiled=true"
        );

        let before = triple(&state);
        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                super::TRAY_SCHEMA,
                snapshot("alpha", 0, true),
                1,
            )
            .0
            .unwrap();
        assert_eq!(triple(&state), before);
        assert_eq!(
            publish_outcome_line(false, &Ok(()), Some("alpha"), 0, true, true, true),
            None
        );

        state
            .publish_snapshot_from(
                Some(":org.kwin"),
                super::TRAY_SCHEMA,
                snapshot("alpha", 1, false),
                2,
            )
            .0
            .unwrap();
        assert_ne!(triple(&state), before);
        assert_eq!(
            publish_outcome_line(true, &Ok(()), Some("alpha"), 1, false, true, true).unwrap(),
            "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=accepted generation=alpha revision=1 enabled=false tiled=true defaultTiled=true"
        );

        let (refusal, refusal_line) = state.publish_snapshot_from(
            Some(":org.kwin"),
            super::TRAY_SCHEMA,
            snapshot("alpha", 0, true),
            3,
        );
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

        let (unauthorized, _) = state.publish_snapshot_from(
            Some(":other"),
            super::TRAY_SCHEMA,
            snapshot("alpha", 2, true),
            4,
        );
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let publish =
            |state: &mut super::TrayState, generation: &str, revision: i32, enabled: bool| {
                state.publish_snapshot_from(
                    Some(":org.kwin"),
                    super::TRAY_SCHEMA,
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
        // schema 4 is the current contract).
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };

        let (result, line) =
            state.publish_snapshot_from(Some(":org.other"), super::TRAY_SCHEMA, snapshot(1), 0);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(
            line,
            Some(
                "omnitiler:route-diag component=tray-endpoint stage=publish event=publish outcome=refused reason=not-current-KWin-owner revision=1"
                    .to_owned()
            )
        );

        let (result, line) =
            state.publish_snapshot_from(Some(":org.other"), super::TRAY_SCHEMA, snapshot(1), 1);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert_eq!(line, None);

        let (result, line) =
            state.publish_snapshot_from(Some(":org.other"), super::TRAY_SCHEMA, snapshot(2), 2);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        assert!(
            line.as_deref()
                .is_some_and(|line| line.contains("revision=2")),
            "distinct revision was hidden: {line:?}"
        );

        // A real owner transition re-arms: the same refusal identity under
        // the new epoch logs again. The raw owner never appears in records.
        state.owner_changed(Some(":org.other"));
        let (result, line) =
            state.publish_snapshot_from(Some(":org.kwin"), super::TRAY_SCHEMA, snapshot(1), 3);
        assert_eq!(result.unwrap_err(), super::TrayError::UnauthorizedPublisher);
        let line = line.expect("owner change re-arms the refusal record");
        assert!(line.contains("revision=1"));
        assert!(!line.contains(":org.other"));
        assert!(!line.contains(":org.kwin"));

        // An idempotent owner signal does not re-arm: the repeat stays silent.
        state.owner_changed(Some(":org.other"));
        let (result, line) =
            state.publish_snapshot_from(Some(":org.kwin"), super::TRAY_SCHEMA, snapshot(1), 4);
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
            super::TRAY_SCHEMA,
            super::Snapshot {
                generation: "alpha".to_owned(),
                revision: 0,
                enabled: true,
                current_output: String::new(),
                current_scope: String::new(),
                tiled: true,
                default_tiled: true,
                roster: None,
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
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let (result, _) = endpoint.publish_authenticated_snapshot(
            ":org.kwin",
            super::TRAY_SCHEMA,
            snapshot(0, true),
        );
        result.unwrap();

        let (result, line) = endpoint.publish_authenticated_snapshot(
            ":org.kwin",
            super::TRAY_SCHEMA,
            snapshot(0, false),
        );
        assert!(result.is_err());
        let first = line.expect("first refusal collects a record");
        assert!(
            first.contains("reason=invalid-transition generation=alpha revision=0 enabled=false")
        );
        assert!(!first.contains(":org.kwin"));

        let (result, line) = endpoint.publish_authenticated_snapshot(
            ":org.kwin",
            super::TRAY_SCHEMA,
            snapshot(0, false),
        );
        assert!(result.is_err());
        assert_eq!(line, None);
    }
}
