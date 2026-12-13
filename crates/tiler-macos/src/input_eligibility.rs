#![forbid(unsafe_code)]

//! macOS explicit-chord input admission: one gate for every armed chord.
//!
//! Normal `tile --input tap` must not act outside the configured bundle
//! scope, under a lock / Secure Input, or without a readable typed
//! topology. Owned chords consume while interception is held; the owner
//! forwards admitted hits and refuses denied hits without restoring native
//! passthrough (consume-first, Windows parity).
//!
//! Ownership and isolation (no new threads, no new channels):
//! - The tap callback consumes every owned exact chord while interception
//!   is held (suppress when armed, forward the hit) without consulting the
//!   cache.
//! - The input owner triages each consumed hit owner-side from one
//!   [`AdmissionCache`]. A fresh cached grant is reused (bounded by
//!   [`STALE_AFTER`]) only while the receipt snapshot still names that
//!   same front subject; a scoped owned KeyDown received with no cached
//!   grant, a stale one, or a different current front re-attests once at
//!   receipt from cheap live reads OUTSIDE the callback (session verdict,
//!   Secure Input, NSWorkspace frontmost identity, SLPS front, exact
//!   scope, and a plain store read of typed topology). There is no idle
//!   attest cadence, and unrelated or key-up edges read nothing. A denied
//!   hit drops with a static token and no effects. Each scoped owned
//!   KeyDown is also re-bound to the grant at receipt: the live SLPS
//!   front PID must still equal the NSWorkspace PID the grant checked
//!   (no second NSWorkspace read, no AX), and a grant-left topology
//!   invalidation denies immediately. A different agreeing front instead
//!   re-attests from that same snapshot and publishes as the new grant;
//!   a failed changed-front proof revokes the old grant.
//! - After a global-release interval only, the owner drops its old guard
//!   and installs a fresh guard on return to held interception
//!   to avoid a disabled sticky cycle. Scoped denial never releases the
//!   tap (denied foregrounds consume, then refuse per-hit). A recorded hard
//!   creation denial still fails closed and is never auto-overridden;
//!   transient disable notifications recover (see [`crate::input_policy`]).
//! - Scoped sources start denied until attested. The `input-session`
//!   fixture uses an explicit unrestricted test gate for its known post
//!   targets (strict per-edge oracle still enforced in `gated_post`);
//!   normal tile stays scoped by default.
//!
//! Admission facts (plain data; unknown/stale denies):
//! - session: unlocked, Secure Input not active, frontmost readable and not
//!   the lock screen;
//! - exact scope: the foreground is not our own process and the bundle
//!   passes `allows_effect` (Ghostty, own bundle, protected terminals and
//!   unknown never pass);
//! - live foreground identity: the NSWorkspace frontmost PID is readable
//!   and the SLPS front PID agrees with it;
//! - readable typed topology: the tile has published at least one typed
//!   topology snapshot since the last failed read. A KNOWN but empty
//!   current user topology admits every armed chord (`Ctrl+Y` on an empty
//!   Space, directional focus with no subject); only an unknown topology
//!   denies.
//!
//! Publisher/AX window facts (focused window, show state, Space membership,
//! bundles, revisions, TTLs) are NOT admission facts. They only drive
//! observation and presentation through their own stores; native effects
//! on an accepted reply still run every existing target fence.
//!
//! Staleness bounds: a published grant is reused for [`STALE_AFTER`]
//! (500ms); past that the next scoped owned KeyDown re-attests once before
//! forwarding, and unknown or still-stale evidence denies. There is no idle
//! attest cadence. Initially deny; unknown reads deny. The callback never
//! blocks; production main performs no AX.

use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Past this age without a fresh attest, the input cache denies (stale). A
/// scoped owned KeyDown received past the bound re-attests once at receipt;
/// there is no idle refresh cadence.
pub const STALE_AFTER: Duration = Duration::from_millis(500);
/// Publisher-record freshness for the border/drag fact stores (each app
/// refreshes on notifications with a ~1s backstop). Never consulted by the
/// input admission gate: an absent or lagging publisher cannot deny an
/// armed chord.
pub const FACTS_TTL: Duration = Duration::from_millis(2000);

/// Bounded reason one consumed owned KeyDown is refused at cached attest,
/// owner dequeue, or receipt bind. Fixed diagnostic vocabulary: no key,
/// flag, bundle, PID, or free-form error text ever appears in a log or a
/// serialized tally row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum AdmissionRefusal {
    NoAttestation,
    GrantExpired,
    SessionNotUnlocked,
    SecureInputActive,
    LockScreen,
    FrontmostUnknown,
    ForegroundDisagreement,
    OutOfScope,
    TopologyUnknown,
    ReceiptGrantPidInvalid,
    ReceiptForegroundUnknown,
    ReceiptForegroundChanged,
    ReceiptTopologyUnknown,
}

impl AdmissionRefusal {
    /// Every reason in fixed discriminant/tally order.
    pub const ALL: [Self; 13] = [
        Self::NoAttestation,
        Self::GrantExpired,
        Self::SessionNotUnlocked,
        Self::SecureInputActive,
        Self::LockScreen,
        Self::FrontmostUnknown,
        Self::ForegroundDisagreement,
        Self::OutOfScope,
        Self::TopologyUnknown,
        Self::ReceiptGrantPidInvalid,
        Self::ReceiptForegroundUnknown,
        Self::ReceiptForegroundChanged,
        Self::ReceiptTopologyUnknown,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    /// Fixed sanitized token for the bounded log line and serialized rows.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::NoAttestation => "no-attestation",
            Self::GrantExpired => "grant-expired",
            Self::SessionNotUnlocked => "session-not-unlocked",
            Self::SecureInputActive => "secure-input-active",
            Self::LockScreen => "lock-screen",
            Self::FrontmostUnknown => "frontmost-unknown",
            Self::ForegroundDisagreement => "foreground-disagreement",
            Self::OutOfScope => "out-of-scope",
            Self::TopologyUnknown => "topology-unknown",
            Self::ReceiptGrantPidInvalid => "receipt-grant-pid-invalid",
            Self::ReceiptForegroundUnknown => "receipt-foreground-unknown",
            Self::ReceiptForegroundChanged => "receipt-foreground-changed",
            Self::ReceiptTopologyUnknown => "receipt-topology-unknown",
        }
    }
}

/// Immutable monotonic origin for cache deadlines and publisher timestamps.
fn origin() -> &'static Instant {
    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    &ORIGIN
}

/// Monotonic milliseconds since the eligibility origin. Callback-safe:
/// atomics plus a clock read only (no `Mutex`, no allocation, no OS calls).
#[must_use]
pub fn now_ms() -> u64 {
    origin().elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

/// Pure freshness check over explicit millisecond clocks (fake-clock
/// testable, no sleeps): true only when `now_ms` is at or past `updated_ms`
/// (never the future) and within `ttl_ms`.
#[must_use]
pub fn is_fresh_at(updated_ms: u64, now_ms: u64, ttl_ms: u64) -> bool {
    now_ms >= updated_ms && now_ms.saturating_sub(updated_ms) <= ttl_ms
}

/// Session leg of one [`AttestSnapshot`]: the three-way lock verdict,
/// kept split (never collapsed to a single unlocked boolean) so a proven
/// `Locked` session and an `Unknown` (unreadable) session can carry
/// distinct release tokens downstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotSession {
    /// Readable session, login done, on console, screen unlocked.
    Unlocked,
    /// Screen locked, login not done, or off console.
    Locked,
    /// Unreadable session dictionary or malformed marker.
    Unknown,
}

/// Pure admission snapshot: cheap live session/foreground outcomes plus one
/// typed topology-store read. The input owner gathers these outside the tap
/// callback; tests supply the same facts without OS reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestSnapshot {
    pub session: SnapshotSession,
    pub secure_active: Option<bool>,
    pub lock_screen: bool,
    /// NSWorkspace frontmost PID (None when unreadable).
    pub frontmost_pid: Option<u32>,
    /// Whether NSWorkspace returned a nonempty foreground bundle identity.
    pub frontmost_bundle_known: bool,
    /// The tiler's own process is not an input-admission subject.
    pub own_pid: u32,
    /// SLPS front PID (None when unreadable; must agree with the
    /// NSWorkspace frontmost PID).
    pub slps_pid: Option<u32>,
    /// Whether the frontmost bundle passes the exact scope allowlist
    /// (`allows_effect`; Ghostty/own/protected/unknown already false).
    pub scope_allowed: bool,
    /// Whether the tile published a readable typed topology snapshot since
    /// the last failed read. A known-empty topology admits.
    pub topology_known: bool,
}

/// Pure admission verdict over one snapshot. Denies with fixed reasons:
/// locked/unknown session, known-active Secure Input, lock screen,
/// unreadable frontmost identity, SLPS/NSWorkspace disagreement,
/// out-of-scope, and unknown topology. Known fullscreen, empty current
/// Spaces, and an absent/lagging AX focus do not deny an armed chord.
pub fn attest_verdict(s: &AttestSnapshot) -> Result<(), AdmissionRefusal> {
    if s.session != SnapshotSession::Unlocked {
        return Err(AdmissionRefusal::SessionNotUnlocked);
    }
    if s.secure_active == Some(true) {
        return Err(AdmissionRefusal::SecureInputActive);
    }
    if s.lock_screen {
        return Err(AdmissionRefusal::LockScreen);
    }
    let frontmost = s.frontmost_pid.ok_or(AdmissionRefusal::FrontmostUnknown)?;
    if frontmost <= 1 || !s.frontmost_bundle_known {
        return Err(AdmissionRefusal::FrontmostUnknown);
    }
    if s.slps_pid != Some(frontmost) {
        return Err(AdmissionRefusal::ForegroundDisagreement);
    }
    if frontmost == s.own_pid || !s.scope_allowed {
        return Err(AdmissionRefusal::OutOfScope);
    }
    if !s.topology_known {
        return Err(AdmissionRefusal::TopologyUnknown);
    }
    Ok(())
}

/// Owner-side post-receipt verdict for one scoped consumed owned KeyDown
/// (no AX, owner thread only): the cache grant names the NSWorkspace
/// frontmost PID whose bundle passed `allows_effect` at attest time, and
/// the live SLPS front PID must still agree with that SAME grant. A queued
/// hit received after a foreground change (no cadence refresh yet) fails
/// here instead of acting under the previous subject's scope. A grant-left
/// topology invalidation also denies at receipt even while the cache is
/// still fresh, until the next readable publication republishes.
/// The unrestricted fixture gate bypasses this bind (per-edge oracle).
pub fn receipt_grant_verdict(
    granted_pid: u32,
    live_slps_pid: Option<u32>,
    topology_known: bool,
) -> Result<(), AdmissionRefusal> {
    if granted_pid <= 1 {
        return Err(AdmissionRefusal::ReceiptGrantPidInvalid);
    }
    match live_slps_pid {
        None | Some(0..=1) => return Err(AdmissionRefusal::ReceiptForegroundUnknown),
        Some(pid) if pid != granted_pid => {
            return Err(AdmissionRefusal::ReceiptForegroundChanged);
        }
        Some(_) => {}
    }
    if !topology_known {
        return Err(AdmissionRefusal::ReceiptTopologyUnknown);
    }
    Ok(())
}

/// Owner receipt admission for one scoped owned KeyDown: reuse a fresh
/// cached grant, otherwise run one fresh live attest and then repeat the
/// cached check (unknown or still-stale evidence denies). A fresh grant
/// never calls `attest`, so a held chord repeat costs only the receipt
/// bind; unrelated and key-up edges never reach this function at all.
/// `live_slps_pid`/`topology_known` are read only after a grant exists, so
/// a refusal reads no foreground. The unrestricted fixture gate keeps its
/// existing exemption and never attests.
pub fn receipt_admission(
    cache: &AdmissionCache,
    attest: impl FnOnce(),
    live_slps_pid: impl FnOnce() -> Option<u32>,
    topology_known: impl FnOnce() -> bool,
) -> Result<(), AdmissionRefusal> {
    if cache.is_unrestricted() {
        cache.verdict()?;
        return Ok(());
    }
    if cache.verdict().is_err() {
        // Absent, stale, or previously refused: one fresh attest at
        // receipt. Publishing here keeps the next held-repeat chord on the
        // cached fast path for STALE_AFTER.
        attest();
        cache.verdict()?;
    }
    receipt_grant_verdict(cache.owner_pid(), live_slps_pid(), topology_known())
}

/// Pure current-session release gate over one receipt snapshot: `Some`
/// while interception must be released, `None` in the ordinary unlocked
/// state. Mirrors [`attest_verdict`]'s trust legs (never the scope,
/// agreement, or topology legs): a locked session (`session-locked`) or
/// an unknown session (`session-unknown`) — kept as distinct tokens, the
/// former a proven lock and the latter an unreadable session that may
/// clear silently — known-active Secure Input, the lock screen, or an
/// unreadable/invalid frontmost. Callers check this BEFORE forwarding a
/// cached grant so a previously valid grant can never authorize a hit
/// after a global-release transition. No OS read here.
#[must_use]
pub fn receipt_gate(s: &AttestSnapshot) -> Option<&'static str> {
    match s.session {
        SnapshotSession::Locked => return Some("session-locked"),
        SnapshotSession::Unknown => return Some("session-unknown"),
        SnapshotSession::Unlocked => {}
    }
    if s.secure_active == Some(true) {
        return Some("secure-input-active");
    }
    if s.lock_screen {
        return Some("lock-screen");
    }
    match s.frontmost_pid {
        Some(pid) if pid > 1 && s.frontmost_bundle_known => None,
        _ => Some("session-unknown"),
    }
}

/// Owner receipt admission over ONE already-gathered snapshot (no OS read
/// here): reuse a fresh cached grant only while this snapshot still names
/// that same front subject, otherwise attest directly from this snapshot,
/// publish its verdict, and re-bind it. A different front whose
/// NSWorkspace and SLPS identities agree and whose full snapshot passes
/// [`attest_verdict`] therefore publishes and binds as the new subject
/// inside the same fresh window; a changed front that fails that proof
/// publishes the refusal and revokes the old grant instead of reusing it.
/// Both disagreement orientations refuse: NSWorkspace still naming the
/// grant while SLPS moved keeps its receipt-bind refusal, and
/// NSWorkspace moving (or becoming unreadable) while SLPS still names
/// the grant re-attests and refuses instead of admitting on SLPS alone.
/// For the same front, the exact SLPS/topology bind below keeps its
/// established receipt reasons (including
/// [`AdmissionRefusal::ReceiptForegroundChanged`] when only SLPS moved).
/// Callers gate with
/// [`receipt_gate`] FIRST so a global-release transition can never
/// forward a previously valid grant, and gather the snapshot once so a
/// stale re-attest never repeats the session/Secure Input/frontmost
/// reads. The unrestricted fixture gate keeps its exemption and never
/// attests.
pub fn receipt_admission_from_snapshot(
    cache: &AdmissionCache,
    snapshot: &AttestSnapshot,
) -> Result<(), AdmissionRefusal> {
    if cache.is_unrestricted() {
        cache.verdict()?;
        return Ok(());
    }
    let cached = cache.verdict();
    let granted_pid = cache.owner_pid();
    let same_front = granted_pid > 1
        && snapshot.frontmost_pid == Some(granted_pid)
        && snapshot.frontmost_bundle_known;
    if cached.is_err() || (granted_pid > 1 && !same_front) {
        // Absent, stale, or previously refused, or a valid cached PID
        // no longer exactly named by this snapshot's NSWorkspace front
        // (different PID, unreadable, or bundle unknown): publish this
        // snapshot's full verdict (same foreground reads as the bind
        // below, never a second OS read). Publishing a refusal revokes
        // the old grant, so a failed fresh proof is never reused;
        // publishing a grant installs the new subject.
        cache.publish(
            attest_verdict(snapshot),
            snapshot.frontmost_pid.unwrap_or(0),
        );
        cache.verdict()?;
    }
    receipt_grant_verdict(
        cache.owner_pid(),
        snapshot.slps_pid,
        snapshot.topology_known,
    )
}

/// Typed current-topology store shared by the tile loop (publisher), the
/// border/drag turns (revision plus current user Spaces), and the input
/// admission gate (`known` only). Plain `Mutex`; the input owner locks it
/// briefly outside the callback and the tap callback NEVER touches it.
#[derive(Debug, Default)]
pub struct TopologyContextStore {
    inner: Mutex<TopologyContext>,
}

#[derive(Debug, Default)]
struct TopologyContext {
    current_spaces: Vec<u64>,
    revision: u64,
    /// True after a readable typed topology publication; false on the
    /// initial state and after every failed read.
    known: bool,
}

impl TopologyContextStore {
    /// Empty store (initially unknown: no topology read yet).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Publish typed current user Spaces from a fresh native snapshot. A
    /// known-empty set (`current_spaces` empty) is still a readable
    /// topology and admits armed chords.
    pub fn publish_context(&self, mut current_spaces: Vec<u64>, revision: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        current_spaces.sort_unstable();
        current_spaces.dedup();
        inner.current_spaces = current_spaces;
        inner.revision = revision;
        inner.known = true;
    }

    /// Invalidate the current context (unreadable or untyped topology) while
    /// keeping the revision: admission and dependants deny until the next
    /// good snapshot republishes.
    pub fn invalidate_context(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.current_spaces = Vec::new();
        inner.known = false;
    }

    /// Cloned current user Spaces plus the topology revision (passive
    /// consumers: border/drag turns). Never infers currents from geometry.
    #[must_use]
    pub fn context(&self) -> (Vec<u64>, u64) {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        (inner.current_spaces.clone(), inner.revision)
    }

    /// Whether a readable typed topology snapshot is currently published.
    /// Empty-but-known passes ([`Self::publish_context`]); the initial state
    /// and every failed read deny.
    #[must_use]
    pub fn known(&self) -> bool {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).known
    }
}

/// Lock-free admission cache published by the input owner from fresh
/// attests and read back owner-side after suppression (the tap callback
/// never touches it; only the owner thread and tests read it). Starts
/// denied with [`AdmissionRefusal::NoAttestation`] until attested.
/// `unrestricted_test_gate` (input-session fixture only) bypasses scope,
/// topology, and deadline for known post targets with a strict per-edge
/// oracle; normal tile never sets it.
///
/// Owner-triage contract: [`Self::verdict`] performs atomics plus one
/// monotonic clock read only — no `Mutex`, no allocation, no OS/AX/NS
/// calls, no logging. Publish ordering is deny-first / release-last:
/// revoking stores the refusal index BEFORE the deadline/PID, while
/// granting stores the PID and deadline BEFORE the grant sentinel, so
/// triage never observes a torn eligible PID/deadline.
#[derive(Debug)]
pub struct AdmissionCache {
    /// `u8::MAX` while granted; otherwise an `AdmissionRefusal` ALL index.
    state: AtomicU8,
    owner_pid: AtomicU32,
    /// Absolute monotonic deadline (ms since the eligibility origin) while
    /// granted; 0 while denied. Written before the grant sentinel and
    /// after a refusal state store.
    expires_ms: AtomicU64,
    unrestricted_test_gate: bool,
}

impl AdmissionCache {
    /// Sentinel reserved for a grant (never an ALL index).
    const GRANT: u8 = u8::MAX;

    /// Normal scoped source: starts denied until attested.
    #[must_use]
    pub fn new_scoped() -> Self {
        Self {
            state: AtomicU8::new(AdmissionRefusal::NoAttestation.index() as u8),
            owner_pid: AtomicU32::new(0),
            expires_ms: AtomicU64::new(0),
            unrestricted_test_gate: false,
        }
    }

    /// Fixture-only unrestricted test gate (input-session known post targets
    /// with strict per-edge oracle). Starts granted; normal tile must never
    /// use this.
    #[must_use]
    pub fn new_unrestricted_test_gate() -> Self {
        Self {
            state: AtomicU8::new(Self::GRANT),
            owner_pid: AtomicU32::new(0),
            // No deadline needed (bypasses staleness), but keep it fresh.
            expires_ms: AtomicU64::new(u64::MAX),
            unrestricted_test_gate: true,
        }
    }

    /// Whether this cache is the fixture unrestricted gate.
    #[must_use]
    pub fn is_unrestricted(&self) -> bool {
        self.unrestricted_test_gate
    }

    /// Publish a fresh attest verdict at the current clock (owner thread
    /// only). Deny-first: a refusal clears the grant BEFORE deadline/PID;
    /// a grant stores PID and deadline BEFORE the grant sentinel.
    pub fn publish(&self, verdict: Result<(), AdmissionRefusal>, pid: u32) {
        self.publish_at_ms(verdict, pid, now_ms());
    }

    /// Publish at an explicit millisecond clock (deterministic tests and
    /// single-publisher owner attests; same deny-first/release-last order).
    pub fn publish_at_ms(&self, verdict: Result<(), AdmissionRefusal>, pid: u32, now_ms: u64) {
        match verdict {
            Err(reason) => {
                self.state.store(reason.index() as u8, Ordering::SeqCst);
                self.owner_pid.store(pid, Ordering::SeqCst);
                self.expires_ms.store(0, Ordering::SeqCst);
            }
            Ok(()) => {
                self.owner_pid.store(pid, Ordering::SeqCst);
                self.expires_ms.store(
                    now_ms.saturating_add(STALE_AFTER.as_millis() as u64),
                    Ordering::SeqCst,
                );
                self.state.store(Self::GRANT, Ordering::SeqCst);
            }
        }
    }

    /// Test-only: force the published grant past its deadline without a
    /// sleep, so stale-receipt tests are deterministic at any origin age.
    #[cfg(test)]
    pub(crate) fn expire_for_test(&self) {
        self.expires_ms.store(0, Ordering::SeqCst);
    }

    /// Owner-triage verdict at the current clock: grant only while unexpired.
    /// Atomics plus one monotonic clock read only. The unrestricted test
    /// gate bypasses the deadline (fixture posts are per-edge oracle-gated).
    pub fn verdict(&self) -> Result<(), AdmissionRefusal> {
        self.verdict_at_ms(now_ms())
    }

    /// Verdict at an explicit millisecond clock (fake-clock testable, no
    /// sleeps; owner triage uses [`Self::verdict`]).
    pub fn verdict_at_ms(&self, now_ms: u64) -> Result<(), AdmissionRefusal> {
        let state = self.state.load(Ordering::SeqCst);
        if state != Self::GRANT {
            return Err(AdmissionRefusal::ALL[usize::from(state)]);
        }
        if self.unrestricted_test_gate {
            return Ok(());
        }
        let expires = self.expires_ms.load(Ordering::SeqCst);
        if expires != 0 && now_ms <= expires {
            Ok(())
        } else {
            Err(AdmissionRefusal::GrantExpired)
        }
    }

    /// Owner PID of the last attest (0 when never attested).
    #[must_use]
    pub fn owner_pid(&self) -> u32 {
        self.owner_pid.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> AttestSnapshot {
        AttestSnapshot {
            session: SnapshotSession::Unlocked,
            secure_active: Some(false),
            lock_screen: false,
            frontmost_pid: Some(4242),
            frontmost_bundle_known: true,
            own_pid: 4243,
            slps_pid: Some(4242),
            scope_allowed: true,
            topology_known: true,
        }
    }

    #[test]
    fn known_empty_topology_admits_without_any_publisher() {
        // The cutover contract: admission needs only live session/foreground
        // and readable typed topology. An empty current Space has no
        // focused window and no publisher record — yet armed explicit
        // chords (Ctrl+Y, directional focus) reach the core.
        let store = TopologyContextStore::new();
        assert!(!store.known(), "initially unknown");
        store.publish_context(Vec::new(), 9);
        assert!(store.known(), "known-empty topology");
        assert_eq!(store.context(), (Vec::new(), 9));
        let mut s = snapshot();
        s.topology_known = store.known();
        assert!(attest_verdict(&s).is_ok());
    }

    #[test]
    fn unknown_topology_denies_and_recovers() {
        let store = TopologyContextStore::new();
        let mut s = snapshot();
        s.topology_known = store.known();
        assert_eq!(
            attest_verdict(&s).unwrap_err(),
            AdmissionRefusal::TopologyUnknown
        );
        store.publish_context(vec![11, 22], 9);
        s.topology_known = store.known();
        assert!(attest_verdict(&s).is_ok());
        store.invalidate_context();
        s.topology_known = store.known();
        assert_eq!(
            attest_verdict(&s).unwrap_err(),
            AdmissionRefusal::TopologyUnknown
        );
        // The revision survives invalidation (dependants see the same
        // topology epoch until a good snapshot republishes).
        assert_eq!(store.context(), (Vec::new(), 9));
    }

    #[test]
    fn unsafe_live_contexts_deny_with_exact_reasons() {
        // Locked/unknown session, known-active Secure Input, lock screen,
        // unreadable or disagreeing foreground identity, and out-of-scope
        // frontmost all deny with their own fixed reason.
        for (name, reason) in [
            ("session-locked", AdmissionRefusal::SessionNotUnlocked),
            ("session-unknown", AdmissionRefusal::SessionNotUnlocked),
            ("secure", AdmissionRefusal::SecureInputActive),
            ("lock", AdmissionRefusal::LockScreen),
            ("frontmost-none", AdmissionRefusal::FrontmostUnknown),
            ("frontmost-low", AdmissionRefusal::FrontmostUnknown),
            ("bundle-unknown", AdmissionRefusal::FrontmostUnknown),
            ("slps", AdmissionRefusal::ForegroundDisagreement),
            ("scope", AdmissionRefusal::OutOfScope),
            ("own-process", AdmissionRefusal::OutOfScope),
        ] {
            let mut s = snapshot();
            match name {
                "session-locked" => s.session = SnapshotSession::Locked,
                "session-unknown" => s.session = SnapshotSession::Unknown,
                "secure" => s.secure_active = Some(true),
                "lock" => s.lock_screen = true,
                "frontmost-none" => s.frontmost_pid = None,
                "frontmost-low" => s.frontmost_pid = Some(1),
                "bundle-unknown" => s.frontmost_bundle_known = false,
                "slps" => s.slps_pid = Some(9999),
                "scope" => s.scope_allowed = false,
                "own-process" => s.own_pid = 4242,
                _ => unreachable!("admission denial case"),
            }
            assert_eq!(attest_verdict(&s), Err(reason), "{name}");
        }
        // Unknown Secure Input proceeds (existing contract); known full
        // screen is not a veto on an explicit command.
        let mut s = snapshot();
        s.secure_active = None;
        assert_eq!(attest_verdict(&s), Ok(()));
    }

    #[test]
    fn queued_hit_after_foreground_change_fails_receipt_grant() {
        // Grant published for NSWorkspace PID 4242 at t0; the hit is
        // received while the cache is still fresh (no cadence refresh), but
        // SLPS now fronts 9999. The receipt verdict must deny it — the old
        // subject's scope cannot authorize the new foreground.
        let cache = AdmissionCache::new_scoped();
        cache.publish_at_ms(Ok(()), 4242, 10_000);
        assert_eq!(cache.verdict_at_ms(10_100), Ok(()), "within STALE_AFTER");
        assert_eq!(cache.owner_pid(), 4242);
        assert_eq!(
            receipt_grant_verdict(cache.owner_pid(), Some(4242), true),
            Ok(())
        );
        assert_eq!(
            receipt_grant_verdict(cache.owner_pid(), Some(9999), true),
            Err(AdmissionRefusal::ReceiptForegroundChanged),
            "foreground changed since grant: no second subject"
        );
        assert_eq!(
            receipt_grant_verdict(cache.owner_pid(), None, true),
            Err(AdmissionRefusal::ReceiptForegroundUnknown),
            "unreadable live foreground denies"
        );
        assert_eq!(
            receipt_grant_verdict(cache.owner_pid(), Some(1), true),
            Err(AdmissionRefusal::ReceiptForegroundUnknown),
            "reserved live foreground denies"
        );
        // Topology invalidated after the grant (cache still fresh): deny.
        assert_eq!(
            receipt_grant_verdict(cache.owner_pid(), Some(4242), false),
            Err(AdmissionRefusal::ReceiptTopologyUnknown),
            "grant-left topology invalidation denies at receipt"
        );
        // No usable grant PID (checked before the live foreground).
        assert_eq!(
            receipt_grant_verdict(0, None, false),
            Err(AdmissionRefusal::ReceiptGrantPidInvalid)
        );
        assert_eq!(
            receipt_grant_verdict(1, Some(9999), false),
            Err(AdmissionRefusal::ReceiptGrantPidInvalid)
        );
    }

    #[test]
    fn receipt_attests_once_for_absent_or_stale_grants_and_denies_still_stale() {
        use std::cell::Cell;

        // Absent grant: one fresh attest admits, and the next held-repeat
        // chord reuses it without another attest.
        let cache = AdmissionCache::new_scoped();
        let attests = Cell::new(0u32);
        let live_reads = Cell::new(0u32);
        let admit = |attest: &dyn Fn()| {
            receipt_admission(
                &cache,
                attest,
                || {
                    live_reads.set(live_reads.get() + 1);
                    Some(4242)
                },
                || true,
            )
        };
        let fresh_attest = || {
            attests.set(attests.get() + 1);
            cache.publish_at_ms(Ok(()), 4242, now_ms());
        };
        assert_eq!(admit(&fresh_attest), Ok(()), "absent grant attests once");
        assert_eq!(attests.get(), 1);
        assert_eq!(live_reads.get(), 1, "receipt bind reads live SLPS once");
        assert_eq!(admit(&fresh_attest), Ok(()), "fresh grant is reused");
        assert_eq!(attests.get(), 1, "no second attest within STALE_AFTER");
        assert_eq!(live_reads.get(), 2);

        // Stale grant: a fresh attest replaces it before forwarding. A
        // no-op attest leaves the stale verdict in place and denies.
        cache.publish_at_ms(Ok(()), 4242, now_ms());
        cache.expire_for_test();
        assert_eq!(
            cache.verdict(),
            Err(AdmissionRefusal::GrantExpired),
            "fake-clock grant is stale"
        );
        let stale_attest = || cache.publish_at_ms(Ok(()), 4242, now_ms());
        assert_eq!(admit(&stale_attest), Ok(()));
        assert_eq!(attests.get(), 1, "stale receipt attested once");
        cache.publish_at_ms(Ok(()), 4242, now_ms());
        cache.expire_for_test();
        assert_eq!(
            receipt_admission(&cache, || {}, || Some(4242), || true),
            Err(AdmissionRefusal::GrantExpired),
            "an attest that leaves the grant stale denies"
        );

        // A cached refusal is re-attested at receipt and recovers; a
        // refused attest denies with its own reason and reads no live
        // foreground.
        cache.publish_at_ms(Err(AdmissionRefusal::OutOfScope), 4242, now_ms());
        assert_eq!(admit(&fresh_attest), Ok(()), "cached refusal recovers");
        cache.publish_at_ms(Err(AdmissionRefusal::OutOfScope), 4242, now_ms());
        assert_eq!(
            receipt_admission(
                &cache,
                || cache.publish_at_ms(Err(AdmissionRefusal::LockScreen), 4242, now_ms()),
                || panic!("refused attest reads no live SLPS"),
                || panic!("refused attest reads no topology"),
            ),
            Err(AdmissionRefusal::LockScreen)
        );

        // A fresh grant still denies when live SLPS moved or topology was
        // invalidated; no attest runs on the cached fast path.
        cache.publish_at_ms(Ok(()), 4242, now_ms());
        assert_eq!(
            receipt_admission(
                &cache,
                || panic!("fresh grant never attests"),
                || Some(9999),
                || true
            ),
            Err(AdmissionRefusal::ReceiptForegroundChanged)
        );
        assert_eq!(
            receipt_admission(
                &cache,
                || panic!("fresh grant never attests"),
                || Some(4242),
                || false
            ),
            Err(AdmissionRefusal::ReceiptTopologyUnknown)
        );

        // The unrestricted fixture gate keeps its exemption: no attest and
        // no live reads, while an explicitly published reason still shows.
        let gate = AdmissionCache::new_unrestricted_test_gate();
        assert_eq!(
            receipt_admission(
                &gate,
                || panic!("fixture gate never attests"),
                || panic!("fixture gate reads no SLPS"),
                || panic!("fixture gate reads no topology"),
            ),
            Ok(())
        );
        gate.publish_at_ms(Err(AdmissionRefusal::SecureInputActive), 0, 0);
        assert_eq!(
            receipt_admission(&gate, || {}, || None, || false),
            Err(AdmissionRefusal::SecureInputActive)
        );
    }

    #[test]
    fn receipt_gate_trips_only_on_current_global_release_legs() {
        assert_eq!(receipt_gate(&snapshot()), None);
        let mut s = snapshot();
        s.secure_active = None;
        assert_eq!(receipt_gate(&s), None, "unknown Secure Input proceeds");
        for (name, reason) in [
            ("session-locked", "session-locked"),
            ("session-unknown", "session-unknown"),
            ("secure", "secure-input-active"),
            ("lock", "lock-screen"),
            ("frontmost-none", "session-unknown"),
            ("frontmost-low", "session-unknown"),
            ("bundle-unknown", "session-unknown"),
        ] {
            let mut s = snapshot();
            match name {
                "session-locked" => s.session = SnapshotSession::Locked,
                "session-unknown" => s.session = SnapshotSession::Unknown,
                "secure" => s.secure_active = Some(true),
                "lock" => s.lock_screen = true,
                "frontmost-none" => s.frontmost_pid = None,
                "frontmost-low" => s.frontmost_pid = Some(1),
                "bundle-unknown" => s.frontmost_bundle_known = false,
                _ => unreachable!("gate case"),
            }
            assert_eq!(receipt_gate(&s), Some(reason), "{name}");
        }
        // Scope, agreement, and topology legs are admission's job, not the
        // release gate's: a scope-disallowed but readable desktop still
        // reaches admission (and is refused there).
        let mut s = snapshot();
        s.scope_allowed = false;
        s.slps_pid = Some(9999);
        s.topology_known = false;
        assert_eq!(receipt_gate(&s), None);
    }

    #[test]
    fn snapshot_receipt_attests_and_binds_from_the_same_facts() {
        let cache = AdmissionCache::new_scoped();
        let s = snapshot();
        // Absent grant: the snapshot itself attests, publishes its PID, and
        // the same snapshot's live SLPS agrees at receipt.
        assert_eq!(receipt_admission_from_snapshot(&cache, &s), Ok(()));
        assert_eq!(cache.owner_pid(), 4242);
        // Fresh grant reuses the cache and still binds the snapshot's live
        // SLPS/topology without another attest.
        let mut moved = s.clone();
        moved.slps_pid = Some(9999);
        assert_eq!(
            receipt_admission_from_snapshot(&cache, &moved),
            Err(AdmissionRefusal::ReceiptForegroundChanged)
        );
        let mut unknown_topology = s.clone();
        unknown_topology.topology_known = false;
        assert_eq!(
            receipt_admission_from_snapshot(&cache, &unknown_topology),
            Err(AdmissionRefusal::ReceiptTopologyUnknown)
        );
        // Stale grant: the snapshot attests; a denied snapshot publishes and
        // returns its exact reason instead of forwarding.
        cache.publish_at_ms(Ok(()), 4242, now_ms());
        cache.expire_for_test();
        let mut denied = s.clone();
        denied.scope_allowed = false;
        assert_eq!(
            receipt_admission_from_snapshot(&cache, &denied),
            Err(AdmissionRefusal::OutOfScope)
        );
        assert_eq!(
            cache.verdict(),
            Err(AdmissionRefusal::OutOfScope),
            "the snapshot's refusal is the published grant"
        );
    }

    #[test]
    fn changed_front_reattests_from_the_same_snapshot_without_inheriting_the_old_grant() {
        // Eligible changed front: NSWorkspace and SLPS agree on a new
        // in-scope subject while the 4242 grant is still fresh. The
        // snapshot's full attest publishes the new subject instead of
        // refusing it for differing from the old grant.
        let cache = AdmissionCache::new_scoped();
        cache.publish_at_ms(Ok(()), 4242, now_ms());
        let mut changed = snapshot();
        changed.frontmost_pid = Some(5151);
        changed.slps_pid = Some(5151);
        assert_eq!(
            receipt_admission_from_snapshot(&cache, &changed),
            Ok(()),
            "agreeing eligible changed front admits on its own proof"
        );
        assert_eq!(
            cache.owner_pid(),
            5151,
            "fresh proof publishes the new subject"
        );
        assert_eq!(cache.verdict(), Ok(()));
        assert_eq!(
            receipt_admission_from_snapshot(&cache, &changed),
            Ok(()),
            "the new front is the granted subject from here on"
        );

        // Denied changed fronts: each mutation is a change from the fresh
        // 4242 grant, so each must refuse with its attest reason and the
        // failed proof must revoke the old grant (never reused).
        for (name, reason) in [
            ("own-pid", AdmissionRefusal::OutOfScope),
            ("scope-disallowed", AdmissionRefusal::OutOfScope),
            ("front-unknown", AdmissionRefusal::FrontmostUnknown),
            ("bundle-unknown", AdmissionRefusal::FrontmostUnknown),
            (
                "ws-changed-slps-old",
                AdmissionRefusal::ForegroundDisagreement,
            ),
            (
                "ws-changed-slps-third",
                AdmissionRefusal::ForegroundDisagreement,
            ),
            (
                "ws-changed-slps-none",
                AdmissionRefusal::ForegroundDisagreement,
            ),
            (
                "changed-topology-unknown",
                AdmissionRefusal::TopologyUnknown,
            ),
            ("changed-secure-input", AdmissionRefusal::SecureInputActive),
        ] {
            let cache = AdmissionCache::new_scoped();
            cache.publish_at_ms(Ok(()), 4242, now_ms());
            let mut s = snapshot();
            s.frontmost_pid = Some(5151);
            s.slps_pid = Some(5151);
            match name {
                "own-pid" => s.own_pid = 5151,
                "scope-disallowed" => s.scope_allowed = false,
                "front-unknown" => {
                    s.frontmost_pid = None;
                    s.slps_pid = Some(4242);
                }
                "bundle-unknown" => s.frontmost_bundle_known = false,
                "ws-changed-slps-old" => s.slps_pid = Some(4242),
                "ws-changed-slps-third" => s.slps_pid = Some(9999),
                "ws-changed-slps-none" => s.slps_pid = None,
                "changed-topology-unknown" => s.topology_known = false,
                "changed-secure-input" => s.secure_active = Some(true),
                _ => unreachable!("changed-front denial case"),
            }
            assert_eq!(
                receipt_admission_from_snapshot(&cache, &s),
                Err(reason),
                "{name} refuses on the current snapshot"
            );
            assert_eq!(
                cache.verdict(),
                Err(reason),
                "{name}: failed fresh proof revokes the old grant"
            );
        }
    }

    #[test]
    fn cache_starts_denied_and_fake_clock_staleness_denies_without_sleeps() {
        let cache = AdmissionCache::new_scoped();
        assert_eq!(
            cache.verdict_at_ms(1_000),
            Err(AdmissionRefusal::NoAttestation),
            "no attest yet"
        );
        cache.publish_at_ms(Ok(()), 4242, 1_000);
        assert_eq!(cache.verdict_at_ms(1_000), Ok(()));
        assert_eq!(cache.verdict_at_ms(1_499), Ok(()));
        // Past the 500ms gate the same publish denies — no sleep needed.
        assert_eq!(
            cache.verdict_at_ms(1_501),
            Err(AdmissionRefusal::GrantExpired)
        );
        assert_eq!(cache.owner_pid(), 4242);
        // Fresh evidence for the same PID recovers an expired grant.
        cache.publish_at_ms(Ok(()), 4242, 1_100);
        assert_eq!(cache.verdict_at_ms(1_501), Ok(()));
        // A refused attest publishes its exact reason and clears the grant.
        cache.publish_at_ms(Err(AdmissionRefusal::OutOfScope), 4242, 1_100);
        assert_eq!(
            cache.verdict_at_ms(1_100),
            Err(AdmissionRefusal::OutOfScope)
        );
        // Unrestricted test gate starts granted and bypasses the deadline.
        let gate = AdmissionCache::new_unrestricted_test_gate();
        assert!(gate.is_unrestricted());
        assert_eq!(gate.verdict_at_ms(u64::MAX), Ok(()));
        gate.publish_at_ms(Err(AdmissionRefusal::SecureInputActive), 0, 0);
        assert_eq!(
            gate.verdict_at_ms(u64::MAX),
            Err(AdmissionRefusal::SecureInputActive),
            "fixture gate still reports an explicitly published reason"
        );
    }

    #[test]
    fn refusal_tokens_match_fixed_json_vocabulary() {
        assert_eq!(AdmissionRefusal::ALL.len(), 13);
        for (index, reason) in AdmissionRefusal::ALL.iter().enumerate() {
            assert_eq!(reason.index(), index);
            assert_eq!(
                serde_json::to_string(reason).unwrap(),
                format!("\"{}\"", reason.token())
            );
        }
        assert_eq!(
            serde_json::to_string(&AdmissionRefusal::ReceiptForegroundChanged).unwrap(),
            "\"receipt-foreground-changed\""
        );
    }

    #[test]
    fn freshness_helper_never_goes_backwards() {
        assert!(is_fresh_at(1_000, 1_000, 2_000));
        assert!(is_fresh_at(1_000, 3_000, 2_000));
        assert!(!is_fresh_at(1_000, 3_001, 2_000));
        // A record from the future never authorizes.
        assert!(!is_fresh_at(5_000, 1_000, 2_000));
    }

    #[test]
    fn store_publishes_typed_currents_sorted_and_unique() {
        let store = TopologyContextStore::new();
        assert_eq!(store.context(), (Vec::new(), 0));
        store.publish_context(vec![22, 11, 22], 9);
        assert_eq!(store.context(), (vec![11, 22], 9));
    }
}
