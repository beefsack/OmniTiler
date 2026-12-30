#![forbid(unsafe_code)]
//! Bounded pointer/hover observer for the world route: the ONLY thread that
//! performs AX hit tests on a cadence.
//!
//! Invariants:
//! - Sample-time attribution: the hit owner is read here and resolved by the
//!   engine against live retained truth at job time. Nothing re-reads AX at
//!   report-build time, so a resting pointer keeps its hover memory.
//! - A valid point with no attributed hit rides as a miss. An attributed
//!   hit that no longer resolves makes that sample unknown.
//! - No focus claim: hover is observation. The report's `focused_global`,
//!   `foreground_known`, and `focus_changes` never derive from this sample.
//! - Bounded retry: exactly one sample is in flight at a time. A refused or
//!   unacknowledged post is reposted verbatim on the next tick (same
//!   sequence, point, and owner), and no new sample is taken until the
//!   engine acks that sequence or suspension replaces it with a clear.
//!   The live thread parks 250 ms between ticks and never blocks beyond the
//!   bounded AX call. With focus-follows off or fullscreen pause it parks
//!   indefinitely on the gate condvar without touching any host state, and
//!   the serving edge (or stop) wakes it promptly. The off-mode point-only
//!   cursor is not sampled here: already-running reports take one cheap
//!   read at build time (see `world_runtime::read_off_cursor_point`), so
//!   this thread stays parked and untouched while off.
//!
//! The decision state machine is separated from the live thread so unit
//! tests drive it with fake position/hit/post closures (no live AX, no
//! threads).

#[cfg(any(target_os = "macos", test))]
use std::sync::Arc;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
#[cfg(any(target_os = "macos", test))]
use std::time::Duration;

/// Observer tick: one position read per tick. A sample is posted only on
/// the first tick, on movement, on the hit refresh, or as a pending retry.
#[cfg(any(target_os = "macos", test))]
const TICK: Duration = Duration::from_millis(250);

/// Hit-refresh interval while the pointer rests: the hit is re-read at
/// least this often so a window moving (or appearing) under a still
/// pointer is noticed, and the core's hover memory stays freshly stamped.
#[cfg(any(target_os = "macos", test))]
const HIT_REFRESH_MS: u64 = 1000;

/// Core carried-point bound (`valid_carried_point`): samples outside this
/// inclusive range are skipped rather than emitted unvalidated.
const CURSOR_LIMIT: f64 = 32768.0;

/// Adapter-shared core cursor state: the effective core
/// `focusFollowsCursor` setting plus the focused-fullscreen game pause,
/// published by the engine thread whenever it finishes a job (and once
/// after the initial settings exchange) and read by the observer. One
/// mutex + one condvar; never a timer, never an extra thread. [`publish`]
/// notifies only when serving (`focusFollowsCursor && !game_paused`)
/// flips, so steady republication wakes nobody: a non-serving observer
/// stays parked indefinitely until the resume edge or stop, and a serving
/// observer keeps its plain tick unless that same edge (either way) or
/// stop ends the tick early. Every wait rechecks its predicate under the
/// mutex, so a publish or stop that lands before the wait (or before the
/// observer thread starts) is seen by the predicate check and never lost.
#[derive(Debug, Default)]
pub(crate) struct CoreCursorGate {
    inner: Mutex<GateInner>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct GateInner {
    focus_follows_cursor: bool,
    game_paused: bool,
}

impl GateInner {
    /// True only when the observer may sample as far as the core gate is
    /// concerned (host suspension is a separate, tick-paced check).
    fn serving(&self) -> bool {
        self.focus_follows_cursor && !self.game_paused
    }
}

fn lock_gate<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl CoreCursorGate {
    /// Publish the latest core values (engine thread only). Notifies a
    /// parked observer only on a serving edge.
    pub(crate) fn publish(&self, focus_follows_cursor: bool, game_paused: bool) {
        let mut inner = lock_gate(&self.inner);
        let was_serving = inner.serving();
        inner.focus_follows_cursor = focus_follows_cursor;
        inner.game_paused = game_paused;
        if inner.serving() != was_serving {
            self.changed.notify_all();
        }
    }

    /// Read `(focus_follows_cursor, game_paused)` (observer thread).
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn read(&self) -> (bool, bool) {
        let inner = lock_gate(&self.inner);
        (inner.focus_follows_cursor, inner.game_paused)
    }

    /// Wake any current waiter (observer stop). Taking the mutex before
    /// notifying closes the race with a waiter still deciding to park:
    /// either the waiter is already waiting (the mutex is free and the
    /// notify reaches it) or it has not checked its stop predicate yet
    /// (it then sees stop set and never waits).
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn wake(&self) {
        let _inner = lock_gate(&self.inner);
        self.changed.notify_all();
    }

    /// Park indefinitely while not serving, until a publish flips serving
    /// or `stop` is set (the caller wakes this waiter via [`wake`] after
    /// setting stop). Returns at once when already serving or stopped, so
    /// a transition that landed before this call is never missed.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn park_until_serving(&self, stop: &AtomicBool) {
        let mut inner = lock_gate(&self.inner);
        while !inner.serving() && !stop.load(Ordering::SeqCst) {
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Park for one tick while serving, returning early when serving
    /// flips (either way) or `stop` is set. Returns at once when already
    /// non-serving or stopped, so a transition that landed before this
    /// call is picked up by the caller's next cycle instead of sleeping
    /// through a stale tick.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn park_for_tick(&self, stop: &AtomicBool, tick: Duration) {
        let inner = lock_gate(&self.inner);
        if inner.serving() && !stop.load(Ordering::SeqCst) {
            let _ = self
                .changed
                .wait_timeout(inner, tick)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }
}

/// The sampling gate for one observer tick: the effective core
/// `focusFollowsCursor` setting plus every host condition that suspends
/// live AX hit-testing.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SamplingGate {
    /// Effective core setting (default off).
    pub(crate) focus_follows_cursor: bool,
    /// `ffi::session_state().unlocked()`: locked and unknown both suspend.
    pub(crate) session_unlocked: bool,
    /// `ffi::secure_input_known() == Some(true)` (unknown does not suspend).
    pub(crate) secure_input: bool,
    /// Core-reported focused fullscreen game pause.
    pub(crate) game_paused: bool,
}

#[cfg(any(target_os = "macos", test))]
impl SamplingGate {
    /// True when the host suspends sampling (locked/unknown session, Secure
    /// Input active, or a focused fullscreen game).
    pub(crate) fn suspended(self) -> bool {
        !self.session_unlocked || self.secure_input || self.game_paused
    }

    /// True only when sampling may run: focus-follows is on and nothing
    /// suspends it. While false the observer takes no hit test and can
    /// only post a host-suspension clear.
    pub(crate) fn allowed(self) -> bool {
        self.focus_follows_cursor && !self.suspended()
    }
}

/// One sampled pointer observation or suspension clear. A sample pairs
/// its carried point with the AX hit owner read at the same instant.
/// `seq` is this observer's monotonic delivery identity, not a report
/// sequence; retries repeat it.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CursorObservation {
    pub seq: u64,
    pub point: Option<(i32, i32)>,
    /// Raw AX hit owner `(pid, wid)` at sample time; the engine attributes
    /// it against live retained truth, never this thread.
    pub owner: Option<(u32, u32)>,
}

/// One live sample plus its delivery state.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug)]
struct LiveSample {
    observation: CursorObservation,
    /// When the hit owner was read (ms, process monotonic epoch).
    hit_ms: u64,
    /// True once the engine acknowledged this exact sequence.
    acked: bool,
}

/// Pure hover-observer state machine.
///
/// A tick reads the pointer position, decides whether a new sample is due,
/// and either reposts the one pending sample or posts a fresh one. Delivery
/// is proven only by the engine's per-sequence ack, so a refused post and an
/// unacknowledged post are the same state: pending, retried next tick.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(crate) struct CursorObserver {
    next_seq: u64,
    live: Option<LiveSample>,
}

#[cfg(any(target_os = "macos", test))]
impl CursorObserver {
    /// Advance one bounded tick.
    ///
    /// - `now_ms`: process monotonic clock (ms).
    /// - `gate`: whether sampling is allowed right now (core setting plus
    ///   host suspend conditions). A suspended tick takes no hit test and
    ///   clears the previous sample once, retrying until acknowledged.
    /// - `position`: the current pointer point, `None` when unreadable.
    /// - `hit`: AX hit test for one point, called only when a new sample is
    ///   due (an `Err` honest miss becomes `None`).
    /// - `acked_seq`: the engine-acknowledged sequence (0 when none).
    /// - `post`: submit one sample to the engine; rejection is expected and
    ///   simply leaves the sample pending for the next tick.
    pub(crate) fn tick<Hit, Post>(
        &mut self,
        now_ms: u64,
        gate: SamplingGate,
        position: Option<(f64, f64)>,
        hit: Hit,
        acked_seq: u64,
        post: Post,
    ) where
        Hit: FnOnce((f64, f64)) -> Option<(u32, u32)>,
        Post: FnOnce(CursorObservation),
    {
        let allowed = gate.allowed();
        if !allowed
            && self
                .live
                .as_ref()
                .is_some_and(|live| live.observation.point.is_some())
        {
            self.next_seq += 1;
            self.live = Some(LiveSample {
                observation: CursorObservation {
                    seq: self.next_seq,
                    point: None,
                    owner: None,
                },
                hit_ms: now_ms,
                acked: false,
            });
        }
        // Resolve the in-flight sample: the ack is per sequence, so a
        // later ack (or a duplicate delivery of this one) clears it too.
        if let Some(live) = self.live.as_mut()
            && !live.acked
            && acked_seq >= live.observation.seq
        {
            live.acked = true;
        }
        // Bounded retry: one pending sample is reposted verbatim and no new
        // sample is taken until it is acknowledged.
        if let Some(live) = self.live.as_ref()
            && !live.acked
        {
            post(live.observation);
            return;
        }
        if !allowed {
            self.live = None;
            return;
        }
        let Some((x, y)) = position else { return };
        let Some(point) = carried_point((x, y)) else {
            return;
        };
        // Resting pointer: nothing to say until the hit refresh elapses, so
        // a still pointer costs one report per refresh, not one per tick.
        if let Some(live) = self.live.as_ref()
            && live.observation.point == Some(point)
            && now_ms.saturating_sub(live.hit_ms) < HIT_REFRESH_MS
        {
            return;
        }
        // Movement or refresh: re-read the hit and post a new sample. The
        // pointer may have moved onto chrome/foreign/unreadable, which the
        // hit closure reports as `None` so the hit is honestly cleared.
        let owner = hit((x, y));
        self.next_seq += 1;
        let observation = CursorObservation {
            seq: self.next_seq,
            point: Some(point),
            owner,
        };
        post(observation);
        self.live = Some(LiveSample {
            observation,
            hit_ms: now_ms,
            acked: false,
        });
    }
}

/// Convert one CG point into the report's carried integer space, refusing
/// non-finite and out-of-bound samples (the core's `valid_carried_point`
/// bound is inclusive, so a rounded edge value stays valid).
pub(crate) fn carried_point((x, y): (f64, f64)) -> Option<(i32, i32)> {
    if !x.is_finite() || !y.is_finite() || x.abs() > CURSOR_LIMIT || y.abs() > CURSOR_LIMIT {
        return None;
    }
    Some((x.round() as i32, y.round() as i32))
}

/// Live observer controller: the stop flag, the shared gate, and the
/// running thread. Stop (or drop) signals stop, wakes the gate condvar,
/// and joins, so teardown never waits a full tick (or forever on the
/// indefinite park) and no sample races engine shutdown.
#[cfg(target_os = "macos")]
pub(crate) struct ObserverHandle {
    stop: Arc<AtomicBool>,
    gate: Arc<CoreCursorGate>,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
impl ObserverHandle {
    /// Stop and join the observer. Idempotent; bounded by any in-flight
    /// AX hit test in the current cycle (the parks themselves wake at once).
    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.gate.wake();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for ObserverHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Spawn the live hover observer (thread name `phase1-cursor`).
///
/// This is the only thread permitted to call the AX hit test on a cadence:
/// the main thread stays AppKit-only and the engine thread performs no AX.
/// A spawn denial is returned to the caller, which leaves hover unsampled
/// (tiling and focus are unaffected; the cursor pair simply never rides).
#[cfg(target_os = "macos")]
pub(crate) fn spawn(handle: crate::runtime::RuntimeHandle) -> std::io::Result<ObserverHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let gate = Arc::clone(&handle.cursor_gate);
    let join = std::thread::Builder::new()
        .name("phase1-cursor".to_owned())
        .spawn(move || observe(handle, thread_stop))?;
    Ok(ObserverHandle {
        stop,
        gate,
        join: Some(join),
    })
}

/// One live-loop cycle: take the gate values, then either park
/// indefinitely, stop at the host gate, or run one bounded observer tick.
/// Returns the park for the next wake: `None` parks indefinitely until the
/// serving edge or stop, `Some(TICK)` parks one tick.
///
/// The order is the contract: a disabled setting or a paused game returns
/// `None` before ANY closure runs, so no host state is touched (no
/// session/Secure Input read, no pointer read, no ack mutex, no AX hit
/// test, no post). Host suspension (locked/unknown session or Secure
/// Input) replaces the sample with one clear and retries until acknowledged
/// without reading the pointer or running a hit test.
#[cfg(any(target_os = "macos", test))]
#[allow(clippy::too_many_arguments)]
fn cycle<S, E, P, Hit, A, Post>(
    observer: &mut CursorObserver,
    now_ms: u64,
    focus_follows_cursor: bool,
    game_paused: bool,
    session_unlocked: S,
    secure_input: E,
    position: P,
    hit: Hit,
    acked_seq: A,
    post: Post,
) -> Option<Duration>
where
    S: FnOnce() -> bool,
    E: FnOnce() -> bool,
    P: FnOnce() -> Option<(f64, f64)>,
    Hit: FnOnce((f64, f64)) -> Option<(u32, u32)>,
    A: FnOnce() -> u64,
    Post: FnOnce(CursorObservation),
{
    if !focus_follows_cursor || game_paused {
        observer.live = None;
        return None;
    }
    let gate = SamplingGate {
        focus_follows_cursor,
        session_unlocked: session_unlocked(),
        secure_input: secure_input(),
        game_paused,
    };
    if gate.allowed() {
        observer.tick(now_ms, gate, position(), hit, acked_seq(), post);
    } else if observer.live.is_some() {
        observer.tick(now_ms, gate, None, hit, acked_seq(), post);
    }
    Some(TICK)
}

/// Live loop: one cycle per wake, then park as the cycle decided
/// (indefinitely while not serving, one tick while serving). Every AX
/// read is bounded; the only other work is the non-blocking inbox submit,
/// and a suspended cycle only submits a pending clear. The gate waits recheck
/// serving/stop under the gate mutex, so a publish or stop that lands
/// between the gate read above and the park is never lost.
#[cfg(target_os = "macos")]
fn observe(handle: crate::runtime::RuntimeHandle, stop: Arc<AtomicBool>) {
    let mut observer = CursorObserver::default();
    while !stop.load(Ordering::SeqCst) {
        let (focus_follows_cursor, game_paused) = handle.cursor_gate.read();
        let park = cycle(
            &mut observer,
            crate::input_eligibility::now_ms(),
            focus_follows_cursor,
            game_paused,
            || crate::ffi::session_state().unlocked(),
            || crate::ffi::secure_input_known() == Some(true),
            crate::synth::cursor_position,
            |(x, y)| crate::ffi::ax_hit_test_owner(x, y).ok(),
            || handle.cursor_sample_ack(),
            |sample| {
                // Refusal leaves the sample pending: delivery is proven only
                // by the engine ack, never by the send itself.
                let _ = handle.submit_cursor_sample(sample.seq, sample.point, sample.owner);
            },
        );
        match park {
            None => handle.cursor_gate.park_until_serving(&stop),
            Some(tick) => handle.cursor_gate.park_for_tick(&stop, tick),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Fake observer surface: fixed position/hit, recorded posts, and a
    /// selectable refusal (post refusal is indistinguishable from an
    /// unacknowledged post by design, so the tests assert the retry shape).
    struct Fake {
        position: Cell<Option<(f64, f64)>>,
        owner: Cell<Option<(u32, u32)>>,
        hit_reads: Cell<u32>,
        posts: RefCell<Vec<CursorObservation>>,
        accept: Cell<bool>,
        gate: Cell<SamplingGate>,
    }

    impl Fake {
        fn new(position: Option<(f64, f64)>, owner: Option<(u32, u32)>) -> Self {
            Self {
                position: Cell::new(position),
                owner: Cell::new(owner),
                hit_reads: Cell::new(0),
                posts: RefCell::new(Vec::new()),
                accept: Cell::new(true),
                gate: Cell::new(SamplingGate {
                    focus_follows_cursor: true,
                    session_unlocked: true,
                    secure_input: false,
                    game_paused: false,
                }),
            }
        }

        fn tick(&self, observer: &mut CursorObserver, now_ms: u64, acked: u64) {
            observer.tick(
                now_ms,
                self.gate.get(),
                self.position.get(),
                |_point| {
                    self.hit_reads.set(self.hit_reads.get() + 1);
                    self.owner.get()
                },
                acked,
                |sample| {
                    if self.accept.get() {
                        self.posts.borrow_mut().push(sample);
                    }
                },
            );
        }

        fn posts(&self) -> Vec<CursorObservation> {
            self.posts.borrow().clone()
        }
    }

    #[test]
    fn first_tick_samples_once_and_stays_quiet_while_resting() {
        let fake = Fake::new(Some((10.4, 20.6)), Some((7, 9)));
        let mut observer = CursorObserver::default();
        fake.tick(&mut observer, 1_000, 0);
        assert_eq!(
            fake.posts(),
            vec![CursorObservation {
                seq: 1,
                point: Some((10, 21)),
                owner: Some((7, 9)),
            }]
        );
        // Acked, pointer unchanged, refresh not yet elapsed: nothing posts
        // and the hit is not re-read.
        fake.tick(&mut observer, 1_500, 1);
        fake.tick(&mut observer, 1_999, 1);
        assert_eq!(fake.posts().len(), 1);
        assert_eq!(fake.hit_reads.get(), 1);
    }

    #[test]
    fn unacked_sample_is_reposted_verbatim_without_taking_a_new_one() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        let mut observer = CursorObserver::default();
        fake.tick(&mut observer, 1_000, 0);
        // Pointer moves while the first sample is unacknowledged, and the
        // hit owner changed: the retry still repeats the SAME sample.
        fake.position.set(Some((300.0, 400.0)));
        fake.owner.set(Some((8, 10)));
        fake.tick(&mut observer, 1_250, 0);
        fake.tick(&mut observer, 1_500, 0);
        assert_eq!(
            fake.posts(),
            vec![
                CursorObservation {
                    seq: 1,
                    point: Some((10, 20)),
                    owner: Some((7, 9)),
                };
                3
            ]
        );
        assert_eq!(fake.hit_reads.get(), 1, "retries never re-read the hit");
        // The ack ends the retry; the next tick observes the movement.
        fake.tick(&mut observer, 1_750, 1);
        let posts = fake.posts();
        assert_eq!(posts.len(), 4);
        assert_eq!(posts[3].seq, 2);
        assert_eq!(posts[3].point, Some((300, 400)));
        assert_eq!(posts[3].owner, Some((8, 10)));
    }

    #[test]
    fn refused_post_stays_pending_until_the_ack() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        fake.accept.set(false);
        let mut observer = CursorObserver::default();
        fake.tick(&mut observer, 1_000, 0);
        assert!(fake.posts().is_empty(), "refused post delivers nothing");
        // The next accepted post is the same sample (same seq/point/owner).
        fake.accept.set(true);
        fake.position.set(Some((50.0, 60.0)));
        fake.tick(&mut observer, 1_250, 0);
        assert_eq!(
            fake.posts(),
            vec![CursorObservation {
                seq: 1,
                point: Some((10, 20)),
                owner: Some((7, 9)),
            }]
        );
    }

    #[test]
    fn movement_or_one_second_refresh_re_reads_the_hit() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        let mut observer = CursorObserver::default();
        fake.tick(&mut observer, 1_000, 0);
        // Refresh: same point, one second later, the hit is read again and
        // a new sequence posts (the core treats an identical pair as no
        // change).
        fake.tick(&mut observer, 2_000, 1);
        let posts = fake.posts();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[1].seq, 2);
        assert_eq!(posts[1].point, posts[0].point);
        assert_eq!(fake.hit_reads.get(), 2);
        // Movement within the refresh window posts immediately.
        fake.position.set(Some((11.0, 20.0)));
        fake.tick(&mut observer, 2_100, 2);
        let posts = fake.posts();
        assert_eq!(posts.len(), 3);
        assert_eq!(posts[2].seq, 3);
        assert_eq!(posts[2].point, Some((11, 20)));
        assert_eq!(fake.hit_reads.get(), 3);
    }

    #[test]
    fn honest_miss_clears_the_hit_and_unreadable_position_is_skipped() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        let mut observer = CursorObserver::default();
        fake.tick(&mut observer, 1_000, 0);
        // Moving onto chrome: the hit closure reports None (honest miss).
        fake.owner.set(None);
        fake.position.set(Some((20.0, 30.0)));
        fake.tick(&mut observer, 1_100, 1);
        assert_eq!(fake.posts().last().unwrap().owner, None);
        // Unreadable (or non-finite / out-of-bound) position posts nothing.
        let before = fake.posts().len();
        fake.position.set(None);
        fake.tick(&mut observer, 2_500, 2);
        fake.position.set(Some((f64::NAN, 0.0)));
        fake.tick(&mut observer, 2_750, 2);
        fake.position.set(Some((40_000.0, 0.0)));
        fake.tick(&mut observer, 3_000, 2);
        assert_eq!(fake.posts().len(), before);
    }

    #[test]
    fn carried_point_enforces_the_core_bound() {
        assert_eq!(carried_point((0.0, 0.0)), Some((0, 0)));
        assert_eq!(carried_point((-32768.0, 32768.0)), Some((-32768, 32768)));
        assert_eq!(carried_point((10.5, -10.5)), Some((11, -11)));
        // Negative-display origins (secondary displays left/above the
        // primary): halves round away from zero, sub-half magnitudes
        // round to zero, never toward the primary-side neighbour.
        assert_eq!(carried_point((-1920.4, -1080.6)), Some((-1920, -1081)));
        assert_eq!(carried_point((-0.5, -0.4)), Some((-1, 0)));
        assert_eq!(carried_point((-0.6, 0.4)), Some((-1, 0)));
        assert_eq!(carried_point((f64::INFINITY, 0.0)), None);
        assert_eq!(carried_point((f64::NAN, 0.0)), None);
        assert_eq!(carried_point((32768.5, 0.0)), None);
        assert_eq!(carried_point((0.0, -32768.5)), None);
    }

    fn gate() -> SamplingGate {
        SamplingGate {
            focus_follows_cursor: true,
            session_unlocked: true,
            secure_input: false,
            game_paused: false,
        }
    }

    #[test]
    fn sampling_gate_is_allowed_only_when_enabled_and_clear() {
        assert!(gate().allowed());
        assert!(!gate().suspended());
        let disabled = SamplingGate {
            focus_follows_cursor: false,
            ..gate()
        };
        assert!(!disabled.allowed(), "default-off focus-follows disables");
        assert!(!disabled.suspended(), "off is not a host suspension");
        for suspended in [
            SamplingGate {
                session_unlocked: false,
                ..gate()
            },
            SamplingGate {
                secure_input: true,
                ..gate()
            },
            SamplingGate {
                game_paused: true,
                ..gate()
            },
        ] {
            assert!(suspended.suspended());
            assert!(!suspended.allowed());
        }
        // Unknown Secure Input is not active and never suspends.
        assert!(
            !SamplingGate {
                secure_input: false,
                ..gate()
            }
            .suspended()
        );
    }

    #[test]
    fn core_cursor_gate_reads_the_last_published_values() {
        let gate = CoreCursorGate::default();
        assert_eq!(gate.read(), (false, false), "default off, no pause");
        gate.publish(true, true);
        assert_eq!(gate.read(), (true, true));
        gate.publish(false, false);
        assert_eq!(gate.read(), (false, false));
    }

    /// Generous bound for a wake that must be prompt: a correctly woken
    /// waiter finishes in microseconds, so this only ever fires on a lost
    /// wake (reported as a failure, never a hung suite).
    const WAKE_WITHIN: Duration = Duration::from_secs(2);

    /// Spawn a gate waiter that signals `entered` just before running
    /// `body` and `done` after it returns. The publish/stop raced against
    /// the wait is correct in both interleavings (already parked, or not
    /// yet parked: the predicate recheck under the gate mutex sees it), so
    /// the assertions below are deterministic regardless of scheduling.
    fn gated_waiter<F>(body: F) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Receiver<()>)
    where
        F: FnOnce() + Send + 'static,
    {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = entered_tx.send(());
            body();
            let _ = done_tx.send(());
        });
        (entered_rx, done_rx)
    }

    fn assert_wakes(done_rx: &std::sync::mpsc::Receiver<()>, what: &str) {
        done_rx
            .recv_timeout(WAKE_WITHIN)
            .unwrap_or_else(|_| panic!("{what} did not wake the parked waiter"));
    }

    #[test]
    fn gate_transition_before_wait_is_not_lost() {
        // Already serving before the waiter starts: returns at once.
        let gate = Arc::new(CoreCursorGate::default());
        gate.publish(true, false);
        let waiter_gate = Arc::clone(&gate);
        let (entered_rx, done_rx) = gated_waiter(move || {
            let stop = AtomicBool::new(false);
            waiter_gate.park_until_serving(&stop);
        });
        entered_rx
            .recv_timeout(WAKE_WITHIN)
            .expect("waiter entered");
        assert_wakes(&done_rx, "serving-before-wait");

        // Stop set (and wake sent, as `ObserverHandle::stop` does) before
        // the waiter starts.
        let gate = Arc::new(CoreCursorGate::default());
        let stop = Arc::new(AtomicBool::new(false));
        stop.store(true, Ordering::SeqCst);
        gate.wake();
        let waiter_gate = Arc::clone(&gate);
        let waiter_stop = Arc::clone(&stop);
        let (_entered_rx, done_rx) = gated_waiter(move || {
            waiter_gate.park_until_serving(&waiter_stop);
        });
        assert_wakes(&done_rx, "stop-before-wait");
    }

    #[test]
    fn gate_resume_unpause_and_stop_wake_a_parked_waiter() {
        // Enabling and unpausing each flip serving.
        for (initial, resumed) in [
            ((false, false), (true, false)),
            ((true, true), (true, false)),
        ] {
            let gate = Arc::new(CoreCursorGate::default());
            gate.publish(initial.0, initial.1);
            let waiter_gate = Arc::clone(&gate);
            let (entered_rx, done_rx) = gated_waiter(move || {
                let stop = AtomicBool::new(false);
                waiter_gate.park_until_serving(&stop);
            });
            entered_rx
                .recv_timeout(WAKE_WITHIN)
                .expect("waiter entered");
            gate.publish(resumed.0, resumed.1);
            assert_wakes(&done_rx, "resume edge");
        }

        // Stop: flag set, then the gate wake `ObserverHandle::stop` sends.
        let gate = Arc::new(CoreCursorGate::default());
        let stop = Arc::new(AtomicBool::new(false));
        let waiter_gate = Arc::clone(&gate);
        let waiter_stop = Arc::clone(&stop);
        let (entered_rx, done_rx) = gated_waiter(move || {
            waiter_gate.park_until_serving(&waiter_stop);
        });
        entered_rx
            .recv_timeout(WAKE_WITHIN)
            .expect("waiter entered");
        stop.store(true, Ordering::SeqCst);
        gate.wake();
        assert_wakes(&done_rx, "stop wake");
    }

    #[test]
    fn gate_disable_edge_ends_the_tick_early() {
        // Disable edge ends a serving tick park at once, not after it.
        let gate = Arc::new(CoreCursorGate::default());
        gate.publish(true, false);
        let waiter_gate = Arc::clone(&gate);
        let (entered_rx, done_rx) = gated_waiter(move || {
            let stop = AtomicBool::new(false);
            waiter_gate.park_for_tick(&stop, Duration::from_secs(60));
        });
        entered_rx
            .recv_timeout(WAKE_WITHIN)
            .expect("waiter entered");
        gate.publish(false, false);
        assert_wakes(&done_rx, "disable edge during tick park");
    }

    /// Every closure the live loop can reach, counted independently, so a
    /// test can prove a short-circuited cycle touched no host state at all.
    struct Probes {
        session_unlocked: Cell<bool>,
        secure_input: Cell<bool>,
        position_value: Cell<Option<(f64, f64)>>,
        owner: Cell<Option<(u32, u32)>>,
        acked: Cell<u64>,
        accept: Cell<bool>,
        session_reads: Cell<u32>,
        secure_reads: Cell<u32>,
        position_reads: Cell<u32>,
        ack_reads: Cell<u32>,
        hit_reads: Cell<u32>,
        post_calls: Cell<u32>,
        posts: RefCell<Vec<CursorObservation>>,
    }

    impl Probes {
        fn new() -> Self {
            Self {
                session_unlocked: Cell::new(true),
                secure_input: Cell::new(false),
                position_value: Cell::new(Some((10.0, 20.0))),
                owner: Cell::new(Some((7, 9))),
                acked: Cell::new(0),
                accept: Cell::new(true),
                session_reads: Cell::new(0),
                secure_reads: Cell::new(0),
                position_reads: Cell::new(0),
                ack_reads: Cell::new(0),
                hit_reads: Cell::new(0),
                post_calls: Cell::new(0),
                posts: RefCell::new(Vec::new()),
            }
        }

        fn run(
            &self,
            observer: &mut CursorObserver,
            now_ms: u64,
            focus_follows_cursor: bool,
            game_paused: bool,
        ) -> Option<Duration> {
            cycle(
                observer,
                now_ms,
                focus_follows_cursor,
                game_paused,
                || {
                    self.session_reads.set(self.session_reads.get() + 1);
                    self.session_unlocked.get()
                },
                || {
                    self.secure_reads.set(self.secure_reads.get() + 1);
                    self.secure_input.get()
                },
                || {
                    self.position_reads.set(self.position_reads.get() + 1);
                    self.position_value.get()
                },
                |_point| {
                    self.hit_reads.set(self.hit_reads.get() + 1);
                    self.owner.get()
                },
                || {
                    self.ack_reads.set(self.ack_reads.get() + 1);
                    self.acked.get()
                },
                |sample| {
                    self.post_calls.set(self.post_calls.get() + 1);
                    if self.accept.get() {
                        self.posts.borrow_mut().push(sample);
                    }
                },
            )
        }

        fn reset(&self) {
            for counter in [
                &self.session_reads,
                &self.secure_reads,
                &self.position_reads,
                &self.ack_reads,
                &self.hit_reads,
                &self.post_calls,
            ] {
                counter.set(0);
            }
        }

        /// `[session, secure, position, ack, hit, post]`.
        fn counts(&self) -> [u32; 6] {
            [
                self.session_reads.get(),
                self.secure_reads.get(),
                self.position_reads.get(),
                self.ack_reads.get(),
                self.hit_reads.get(),
                self.post_calls.get(),
            ]
        }

        fn posts(&self) -> Vec<CursorObservation> {
            self.posts.borrow().clone()
        }
    }

    #[test]
    fn disabled_focus_follows_parks_indefinitely_without_probing_any_host_state() {
        let probes = Probes::new();
        let mut observer = CursorObserver::default();
        assert_eq!(probes.run(&mut observer, 1_000, false, false), None);
        assert_eq!(probes.counts(), [0; 6], "no probe while disabled");
        // The pause cannot lift a disabled setting; it is still parked.
        assert_eq!(probes.run(&mut observer, 2_000, false, true), None);
        assert_eq!(probes.counts(), [0; 6]);
    }

    #[test]
    fn paused_game_parks_indefinitely_and_probes_nothing() {
        let probes = Probes::new();
        let mut observer = CursorObserver::default();
        assert_eq!(probes.run(&mut observer, 1_000, true, true), None);
        assert_eq!(
            probes.counts(),
            [0; 6],
            "no session/secure/position/ack/hit/post read while paused"
        );
    }

    #[test]
    fn host_suspension_retries_one_clear_and_resamples_after_its_ack() {
        for (session_unlocked, secure_input) in [(false, false), (true, true)] {
            let probes = Probes::new();
            probes.accept.set(false);
            let mut observer = CursorObserver::default();
            // Refused post: seq 1 stays pending with its original hit.
            assert_eq!(probes.run(&mut observer, 1_000, true, false), Some(TICK));
            assert!(probes.posts().is_empty(), "refused post leaves it pending");

            probes.reset();
            probes.session_unlocked.set(session_unlocked);
            probes.secure_input.set(secure_input);
            probes.position_value.set(Some((300.0, 400.0)));
            probes.owner.set(Some((8, 10)));
            assert_eq!(probes.run(&mut observer, 1_250, true, false), Some(TICK));
            assert_eq!(
                probes.counts(),
                [1, 1, 0, 1, 0, 1],
                "the refused clear performs no pointer or hit read"
            );
            assert!(probes.posts().is_empty());

            probes.accept.set(true);
            assert_eq!(probes.run(&mut observer, 1_500, true, false), Some(TICK));
            let clear = CursorObservation {
                seq: 2,
                point: None,
                owner: None,
            };
            assert_eq!(probes.posts(), vec![clear]);
            assert_eq!(probes.run(&mut observer, 1_750, true, false), Some(TICK));
            assert_eq!(
                probes.posts(),
                vec![clear, clear],
                "unacknowledged clear retries verbatim"
            );

            probes.acked.set(2);
            assert_eq!(probes.run(&mut observer, 2_000, true, false), Some(TICK));
            probes.reset();
            for now in [2_250, 2_500, 2_750] {
                assert_eq!(probes.run(&mut observer, now, true, false), Some(TICK));
            }
            assert_eq!(probes.counts(), [3, 3, 0, 0, 0, 0]);
            probes.session_unlocked.set(true);
            probes.secure_input.set(false);
            assert_eq!(probes.run(&mut observer, 3_000, true, false), Some(TICK));
            assert_eq!(
                probes.posts(),
                vec![
                    clear,
                    clear,
                    CursorObservation {
                        seq: 3,
                        point: Some((300, 400)),
                        owner: Some((8, 10)),
                    }
                ],
                "the first allowed cycle takes a fresh sample"
            );
            assert_eq!(probes.hit_reads.get(), 1);
        }
    }

    #[test]
    fn focus_follows_off_takes_no_hit_and_posts_nothing() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        fake.gate.set(SamplingGate {
            focus_follows_cursor: false,
            ..gate()
        });
        let mut observer = CursorObserver::default();
        // Every tick path: first sample, movement, and the 1 s refresh.
        fake.tick(&mut observer, 1_000, 0);
        fake.position.set(Some((50.0, 60.0)));
        fake.tick(&mut observer, 1_250, 0);
        fake.tick(&mut observer, 3_000, 0);
        assert_eq!(fake.hit_reads.get(), 0, "no AX hit test while off");
        assert!(fake.posts().is_empty(), "no OP_CURSOR report while off");
    }

    #[test]
    fn suspension_blocks_hit_tests_and_reports_until_clear() {
        let fake = Fake::new(Some((10.0, 20.0)), Some((7, 9)));
        let mut observer = CursorObserver::default();
        for suspended in [
            SamplingGate {
                session_unlocked: false,
                ..gate()
            },
            SamplingGate {
                secure_input: true,
                ..gate()
            },
            SamplingGate {
                game_paused: true,
                ..gate()
            },
        ] {
            fake.gate.set(suspended);
            fake.tick(&mut observer, 1_000, 0);
            assert_eq!(fake.hit_reads.get(), 0, "no hit while suspended");
            assert!(fake.posts().is_empty(), "no post while suspended");
        }
        // Clear: the observer resumes on the next tick.
        fake.gate.set(gate());
        fake.tick(&mut observer, 1_100, 0);
        assert_eq!(fake.hit_reads.get(), 1);
        assert_eq!(fake.posts().len(), 1);
        assert_eq!(fake.posts()[0].seq, 1);
    }
}
