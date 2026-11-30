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
//! - The input owner refreshes one [`AdmissionCache`] on a fixed cadence
//!   from cheap live reads OUTSIDE the callback (session verdict, Secure
//!   Input, NSWorkspace frontmost identity, SLPS front, exact scope, and a
//!   plain store read of typed topology) and triages each consumed hit
//!   owner-side. A denied hit drops with a static token and no effects.
//!   Each scoped owned KeyDown is also re-bound to the grant at receipt:
//!   the live SLPS front PID must still equal the NSWorkspace PID the grant
//!   checked (no second NSWorkspace read, no AX), and a grant-left topology
//!   invalidation denies even before the next cadence.
//! - After a global-release interval only, the owner drops its old guard
//!   and installs a FRESH guard on return to held interception (new epoch)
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
//! - exact scope: the frontmost bundle passes `allows_effect` (Ghostty, own
//!   bundle, protected terminals, unknown never pass);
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
//! Staleness bounds: the input cache gate ([`STALE_AFTER`]) stays 500ms
//! with a 250ms owner attest cadence ([`ATTEST_CADENCE`]). Initially deny;
//! unknown reads deny. The callback never blocks; production main performs
//! no AX.

use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

/// How often the owner re-attests (upper bound between cheap attest reads).
pub const ATTEST_CADENCE: Duration = Duration::from_millis(250);
/// Past this age without a fresh attest, the input cache denies (stale).
pub const STALE_AFTER: Duration = Duration::from_millis(500);
/// Publisher-record freshness for the border/drag fact stores (each app
/// refreshes on notifications with a ~1s backstop). Never consulted by the
/// input admission gate: an absent or lagging publisher cannot deny an
/// armed chord.
pub const FACTS_TTL: Duration = Duration::from_millis(2000);

/// Immutable monotonic origin for all eligibility millisecond clocks (cache
/// deadlines and store timestamps share it, so fake-clock tests stay honest
/// without sleeps).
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

/// Pure admission snapshot (no OS calls anywhere on this path): cheap live
/// session/foreground outcomes plus one plain topology store read. The
/// input owner gathers these outside the callback; tests use fake
/// snapshots with an explicit `now_ms` — no blocking, no sleeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestSnapshot {
    pub session_unlocked: bool,
    pub secure_active: Option<bool>,
    pub lock_screen: bool,
    /// NSWorkspace frontmost PID (None when unreadable).
    pub frontmost_pid: Option<u32>,
    /// NSWorkspace frontmost bundle (None when unreadable).
    pub frontmost_bundle: Option<String>,
    /// SLPS front PID (None when unreadable; must agree with the
    /// NSWorkspace frontmost PID).
    pub slps_pid: Option<u32>,
    /// Whether the frontmost bundle passes the exact scope allowlist
    /// (`allows_effect`; Ghostty/own/protected/unknown already false).
    pub scope_allowed: bool,
    /// Whether the tile published a readable typed topology snapshot since
    /// the last failed read. A known-empty topology admits.
    pub topology_known: bool,
    pub now_ms: u64,
}

/// Pure admission verdict over one snapshot. Denies (all with static
/// tokens): locked/unknown session, known-active Secure Input, lock screen,
/// unreadable frontmost identity, SLPS/NSWorkspace disagreement,
/// out-of-scope, and unknown topology. Known fullscreen, empty current
/// Spaces, and an absent/lagging AX focus do not deny an armed chord.
pub fn attest_verdict(s: &AttestSnapshot) -> Result<(), &'static str> {
    if !s.session_unlocked {
        return Err("session-not-unlocked");
    }
    if s.secure_active == Some(true) {
        return Err("secure-input-active");
    }
    if s.lock_screen {
        return Err("lock-screen");
    }
    let frontmost = s.frontmost_pid.ok_or("frontmost-unknown")?;
    if frontmost <= 1 || s.frontmost_bundle.is_none() {
        return Err("frontmost-unknown");
    }
    if s.slps_pid != Some(frontmost) {
        return Err("foreground-disagreement");
    }
    if !s.scope_allowed {
        return Err("out-of-scope");
    }
    if !s.topology_known {
        return Err("topology-unknown");
    }
    Ok(())
}

/// Owner-side post-receipt bind for one scoped consumed owned KeyDown
/// (no AX, owner thread only): the cache grant names the NSWorkspace
/// frontmost PID whose bundle passed `allows_effect` at attest time, and
/// the live SLPS front PID must still agree with that SAME grant. A queued
/// hit received after a foreground change (no cadence refresh yet) fails
/// here instead of acting under the previous subject's scope. A grant-left
/// topology invalidation also denies at receipt even while the cache is
/// still fresh, until the next readable publication republishes.
/// The unrestricted fixture gate bypasses this bind (per-edge oracle).
#[must_use]
pub fn receipt_binds_grant(
    granted_pid: u32,
    live_slps_pid: Option<u32>,
    topology_known: bool,
) -> bool {
    granted_pid > 1 && live_slps_pid == Some(granted_pid) && topology_known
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

    /// Current monotonic milliseconds on the shared eligibility clock.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        now_ms()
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
/// denied until attested. `unrestricted_test_gate` (input-session fixture
/// only) bypasses scope/topology for known post targets with a strict
/// per-edge oracle; normal tile never sets it.
///
/// Owner-triage contract: [`is_eligible`] performs atomics plus one
/// monotonic clock read only — no `Mutex`, no allocation, no OS/AX/NS
/// calls, no logging. Publish ordering is deny-first / release-last:
/// revoking stores `eligible=false` BEFORE the deadline/PID, while granting
/// stores the PID and deadline BEFORE `eligible=true`, so triage never
/// observes a torn eligible PID/epoch.
#[derive(Debug)]
pub struct AdmissionCache {
    eligible: AtomicBool,
    owner_pid: AtomicU32,
    epoch: AtomicU64,
    /// Absolute monotonic deadline (ms since the eligibility origin) while
    /// granted; 0 while denied. Written before `eligible=true` on grant and
    /// after `eligible=false` on revoke.
    expires_ms: AtomicU64,
    unrestricted_test_gate: bool,
}

impl AdmissionCache {
    /// Normal scoped source: starts denied (deadline 0) until attested.
    #[must_use]
    pub fn new_scoped() -> Self {
        Self {
            eligible: AtomicBool::new(false),
            owner_pid: AtomicU32::new(0),
            epoch: AtomicU64::new(0),
            expires_ms: AtomicU64::new(0),
            unrestricted_test_gate: false,
        }
    }

    /// Fixture-only unrestricted test gate (input-session known post targets
    /// with strict per-edge oracle). Starts eligible; normal tile must never
    /// use this.
    #[must_use]
    pub fn new_unrestricted_test_gate() -> Self {
        Self {
            eligible: AtomicBool::new(true),
            owner_pid: AtomicU32::new(0),
            epoch: AtomicU64::new(0),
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

    /// Publish a fresh attest at the current clock (owner thread only).
    /// Deny-first: revoking clears `eligible` BEFORE the deadline/PID;
    /// granting stores PID and deadline BEFORE `eligible`. Bumps the epoch
    /// on every flip.
    pub fn publish(&self, eligible: bool, pid: u32) {
        self.publish_at_ms(eligible, pid, now_ms());
    }

    /// Publish at an explicit millisecond clock (deterministic tests and
    /// single-publisher owner attests; same deny-first/release-last order).
    pub fn publish_at_ms(&self, eligible: bool, pid: u32, now_ms: u64) {
        let prev = self.eligible.load(Ordering::SeqCst);
        if !eligible {
            self.eligible.store(false, Ordering::SeqCst);
            self.owner_pid.store(pid, Ordering::SeqCst);
            self.expires_ms.store(0, Ordering::SeqCst);
        } else {
            self.owner_pid.store(pid, Ordering::SeqCst);
            self.expires_ms.store(
                now_ms.saturating_add(STALE_AFTER.as_millis() as u64),
                Ordering::SeqCst,
            );
            self.eligible.store(true, Ordering::SeqCst);
        }
        if prev != eligible {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Owner-triage read at the current clock: eligible AND unexpired.
    /// Atomics plus one monotonic clock read only. The unrestricted test
    /// gate bypasses the deadline (fixture posts are per-edge oracle-gated).
    #[must_use]
    pub fn is_eligible(&self) -> bool {
        self.is_eligible_at_ms(now_ms())
    }

    /// Eligibility read at an explicit millisecond clock (fake-clock
    /// testable, no sleeps; owner triage uses [`Self::is_eligible`]).
    #[must_use]
    pub fn is_eligible_at_ms(&self, now_ms: u64) -> bool {
        if self.unrestricted_test_gate {
            return self.eligible.load(Ordering::SeqCst);
        }
        if !self.eligible.load(Ordering::SeqCst) {
            return false;
        }
        let expires = self.expires_ms.load(Ordering::SeqCst);
        expires != 0 && now_ms <= expires
    }

    /// Fresh-source epoch: bumped on every eligibility flip plus every tap
    /// guard recreation on return to eligible.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Owner PID of the last attest (0 when never attested).
    #[must_use]
    pub fn owner_pid(&self) -> u32 {
        self.owner_pid.load(Ordering::SeqCst)
    }

    /// Bump the epoch on tap guard recreation (owner thread only).
    pub fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> AttestSnapshot {
        AttestSnapshot {
            session_unlocked: true,
            secure_active: Some(false),
            lock_screen: false,
            frontmost_pid: Some(4242),
            frontmost_bundle: Some("com.apple.TextEdit".to_owned()),
            slps_pid: Some(4242),
            scope_allowed: true,
            topology_known: true,
            now_ms: 10_000,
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
        assert_eq!(attest_verdict(&s).unwrap_err(), "topology-unknown");
        store.publish_context(vec![11, 22], 9);
        s.topology_known = store.known();
        assert!(attest_verdict(&s).is_ok());
        store.invalidate_context();
        s.topology_known = store.known();
        assert_eq!(attest_verdict(&s).unwrap_err(), "topology-unknown");
        // The revision survives invalidation (dependants see the same
        // topology epoch until a good snapshot republishes).
        assert_eq!(store.context(), (Vec::new(), 9));
    }

    #[test]
    fn unsafe_live_contexts_deny() {
        // Locked/unknown session, known-active Secure Input, lock screen,
        // unreadable or disagreeing foreground identity, and out-of-scope
        // frontmost all deny the one admission verdict.
        for name in [
            "session",
            "secure",
            "lock",
            "frontmost-none",
            "frontmost-low",
            "bundle-none",
            "slps",
            "scope",
        ] {
            let mut s = snapshot();
            match name {
                "session" => s.session_unlocked = false,
                "secure" => s.secure_active = Some(true),
                "lock" => s.lock_screen = true,
                "frontmost-none" => s.frontmost_pid = None,
                "frontmost-low" => s.frontmost_pid = Some(1),
                "bundle-none" => s.frontmost_bundle = None,
                "slps" => s.slps_pid = Some(9999),
                "scope" => s.scope_allowed = false,
                _ => unreachable!("admission denial case"),
            }
            assert!(attest_verdict(&s).is_err(), "{name}");
        }
        // Unknown Secure Input proceeds (existing contract); known full
        // screen is not a veto on an explicit command.
        let mut s = snapshot();
        s.secure_active = None;
        assert!(attest_verdict(&s).is_ok());
    }

    #[test]
    fn queued_hit_after_foreground_change_fails_receipt_bind() {
        // Grant published for NSWorkspace PID 4242 at t0; the hit is
        // received while the cache is still fresh (no cadence refresh), but
        // SLPS now fronts 9999. The receipt bind must deny it — the old
        // subject's scope cannot authorize the new foreground.
        let cache = AdmissionCache::new_scoped();
        cache.publish_at_ms(true, 4242, 10_000);
        assert!(cache.is_eligible_at_ms(10_100), "within STALE_AFTER");
        assert_eq!(cache.owner_pid(), 4242);
        assert!(receipt_binds_grant(cache.owner_pid(), Some(4242), true));
        assert!(
            !receipt_binds_grant(cache.owner_pid(), Some(9999), true),
            "foreground changed since grant: no second subject"
        );
        assert!(
            !receipt_binds_grant(cache.owner_pid(), None, true),
            "unreadable live foreground denies"
        );
        // Topology invalidated after the grant (cache still fresh): deny.
        assert!(
            !receipt_binds_grant(cache.owner_pid(), Some(4242), false),
            "grant-left topology invalidation denies at receipt"
        );
        // No usable grant PID.
        assert!(!receipt_binds_grant(0, Some(0), true));
        assert!(!receipt_binds_grant(1, Some(1), true));
    }

    #[test]
    fn cache_starts_denied_and_fake_clock_staleness_denies_without_sleeps() {
        let cache = AdmissionCache::new_scoped();
        assert!(!cache.is_eligible_at_ms(1_000));
        assert_eq!(cache.epoch(), 0);
        cache.publish_at_ms(true, 4242, 1_000);
        assert!(cache.is_eligible_at_ms(1_000));
        assert!(cache.is_eligible_at_ms(1_499));
        // Past the 500ms gate the same publish denies — no sleep needed.
        assert!(!cache.is_eligible_at_ms(1_501));
        assert_eq!(cache.owner_pid(), 4242);
        let epoch = cache.epoch();
        // Same value republishes without an epoch bump; a flip bumps.
        cache.publish_at_ms(true, 4242, 1_100);
        assert_eq!(cache.epoch(), epoch);
        cache.publish_at_ms(false, 4242, 1_100);
        assert!(!cache.is_eligible_at_ms(1_100));
        assert_eq!(cache.epoch(), epoch + 1);
        // Unrestricted test gate starts eligible and bypasses the deadline.
        let gate = AdmissionCache::new_unrestricted_test_gate();
        assert!(gate.is_unrestricted());
        assert!(gate.is_eligible_at_ms(u64::MAX));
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
