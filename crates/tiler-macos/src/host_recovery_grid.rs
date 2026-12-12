#![forbid(unsafe_code)]

//! Process-wide monotonic one-second grid for host-recovery deadlines.
//!
//! [`HostRecoveryGrid`] ticks at a single process-wide origin plus whole
//! multiples of [`HOST_EVENT_FALLBACK`] (1 s). Every lane that needs a
//! bounded-but-coalescible wake — the tile controller's conditional
//! recovery (1 s and 5 s max-delay) and the tap owner's subscribed quiet
//! health check — rounds its deadline DOWN to the latest tick at or
//! before the bound via [`HostRecoveryGrid::at_or_before`], so distinct
//! owners wake on the SAME instant instead of each keeping its own
//! phase-shifted 1 Hz clock. Rounding down never extends a bound: a
//! max-delay of `D` lands in `(now + D - 1 s, now + D]`, and because the
//! tick is 1 s the 1 s and 5 s bounds both align exactly. The grid is
//! stateless about schedules: a caller that wakes late computes its next
//! deadline from the ACTUAL wake instant, which lands on the upcoming
//! tick and skips missed ticks with no catch-up burst.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Coalesced fallback host-state check interval (at most 1 Hz), and the
/// tick of the process-wide [`HostRecoveryGrid`]. Defined ONCE here so
/// the tap fallback and the grid tick can never drift apart; re-exported
/// from [`crate::native_input`] (its historical home) unchanged.
///
/// Real input and `TapDisabled*` notifications wake the owner through
/// the tap's own runloop source, and every sticky producer signals the
/// runloop wake.
///
/// With a subscribed session source (see
/// [`crate::native_input::TapTileFactory::with_session_notifications`])
/// this deadline is periodic TAP HEALTH only: one
/// `CGEventTapIsEnabled` readback and one Secure Input read per turn
/// (Secure Input has no session notification, so its active duration
/// stays fail-closed with bounded recovery). Session / lock /
/// foreground transitions are event-driven through
/// [`crate::native_input::TapSessionNotifier`] instead, and every
/// disable recovery/rearm and every released-state return still takes
/// a full fresh gate first. The quiet subscribed lane schedules each
/// turn on the shared grid (see
/// [`crate::native_input::subscribed_fallback_deadline`]); every other
/// lane keeps the relative `now + HOST_EVENT_FALLBACK` cadence.
///
/// Without a subscribed session source (diagnostic users) this same
/// deadline retains the full fallback over session / lock / Secure
/// Input transitions. It is never a poll cadence: unrelated native
/// sources do not reset it, real events and session notifications do
/// not shorten or postpone it, and no other source's deadline folds in.
pub const HOST_EVENT_FALLBACK: Duration = Duration::from_secs(1);

/// Copyable handle on the process-wide one-second tick grid: the
/// process origin plus whole [`HOST_EVENT_FALLBACK`] multiples. Holds
/// no allocation and no schedule state — only the shared origin — so
/// any number of owners may hold one and round their own deadlines
/// onto the same ticks. Obtain via [`Self::process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRecoveryGrid {
    origin: Instant,
}

impl HostRecoveryGrid {
    /// The process grid, seeded by the FIRST call across the process:
    /// that call's `now` becomes the origin every later caller shares
    /// (later `now` arguments never move it). Thread-safe and
    /// allocation-free; [`Instant`] is `Copy`, so the returned handle
    /// is a plain snapshot of the origin.
    #[must_use]
    pub fn process(now: Instant) -> Self {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        Self {
            origin: *ORIGIN.get_or_init(|| now),
        }
    }

    /// Latest grid tick at or before `limit`: `origin + k * tick` for
    /// the largest `k` still `<= limit`. Never later than `limit`, and
    /// (in the normal domain `limit >= origin`) never earlier than
    /// `limit - tick`, so a caller passing `now + max_delay` gets a
    /// wake in `(now + max_delay - tick, now + max_delay]` — the bound
    /// is honoured, never extended. A `limit` before the origin (only
    /// reachable with a caller-supplied clock behind the seeding call)
    /// clamps to the origin, the earliest tick. Pure arithmetic on
    /// monotonic instants: no allocation, no clock read.
    #[must_use]
    pub fn at_or_before(&self, limit: Instant) -> Instant {
        if limit <= self.origin {
            return self.origin;
        }
        let elapsed = limit.duration_since(self.origin);
        let tick_nanos = HOST_EVENT_FALLBACK.as_nanos();
        // Whole ticks inside `elapsed`; offset <= elapsed <= limit.
        let offset_nanos = elapsed.as_nanos() / tick_nanos * tick_nanos;
        self.origin + Duration::from_nanos(u64::try_from(offset_nanos).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Explicit-origin grid for deterministic arithmetic (never touches
    /// the process origin except in the one `process` test below).
    fn grid_at(origin: Instant) -> HostRecoveryGrid {
        HostRecoveryGrid { origin }
    }

    fn tick(origin: Instant, secs: u64) -> Instant {
        origin + Duration::from_secs(secs)
    }

    #[test]
    fn at_or_before_returns_exact_tick_at_exact_boundaries() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        assert_eq!(grid.at_or_before(origin), origin);
        assert_eq!(grid.at_or_before(tick(origin, 3)), tick(origin, 3));
        assert_eq!(
            grid.at_or_before(tick(origin, 3) - Duration::from_millis(1)),
            tick(origin, 2)
        );
        assert_eq!(
            grid.at_or_before(tick(origin, 3) + Duration::from_millis(1)),
            tick(origin, 3)
        );
    }

    #[test]
    fn at_or_before_rounds_down_to_latest_tick_within_one_tick() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        for (limit_ms, expected_tick_secs) in [
            (1_u128, 0_u64),
            (999, 0),
            (1_000, 1),
            (1_700, 1),
            (59_999, 59),
            (60_000, 60),
        ] {
            let limit = origin + Duration::from_millis(u64::try_from(limit_ms).unwrap());
            let at = grid.at_or_before(limit);
            assert_eq!(
                at,
                tick(origin, expected_tick_secs),
                "limit {limit_ms}ms after origin"
            );
            assert!(at <= limit, "tick must never exceed the bound");
            assert!(
                limit - at < HOST_EVENT_FALLBACK,
                "tick must be within one tick below the bound"
            );
        }
    }

    #[test]
    fn at_or_before_before_origin_clamps_to_origin() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        assert_eq!(grid.at_or_before(origin - Duration::from_secs(5)), origin);
    }

    /// Production tap formula (`subscribed_fallback_deadline`): the next
    /// quiet deadline from a jittered `now` is the tick at or before
    /// `now + HOST_EVENT_FALLBACK` — the first tick strictly after
    /// `now`, whatever sub-second phase the event/turn landed at.
    #[test]
    fn next_tick_from_jittered_now_is_first_tick_strictly_after_now() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        for jitter_ms in [0_u64, 1, 250, 999] {
            let now = tick(origin, 10) + Duration::from_millis(jitter_ms);
            let next = grid.at_or_before(now + HOST_EVENT_FALLBACK);
            assert_eq!(next, tick(origin, 11), "jitter {jitter_ms}ms");
            assert!(
                next > now,
                "jitter {jitter_ms}ms: must not re-fire immediately"
            );
            assert!(
                next <= now + HOST_EVENT_FALLBACK,
                "jitter {jitter_ms}ms: bound not extended"
            );
        }
    }

    #[test]
    fn scheduling_from_exact_tick_advances_one_tick_never_zero() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        // Exact boundary: `now` IS a tick. at_or_before(now + 1s) must be
        // the FOLLOWING tick; returning `now` itself would busy-loop.
        let now = tick(origin, 10);
        assert_eq!(
            grid.at_or_before(now + HOST_EVENT_FALLBACK),
            tick(origin, 11)
        );
    }

    #[test]
    fn late_wake_skips_missed_ticks_with_no_catch_up() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        // Scheduled tick +10s; the owner actually wakes 3.2s late. The
        // next deadline computed from the ACTUAL wake instant is +14s:
        // ticks +11/+12/+13 are skipped, exactly one firing owed.
        let late_now = tick(origin, 10) + Duration::from_millis(3_200);
        let next = grid.at_or_before(late_now + HOST_EVENT_FALLBACK);
        assert_eq!(next, tick(origin, 14));
        assert!(next > late_now && next <= late_now + HOST_EVENT_FALLBACK);
        // One more application from that tick advances exactly one tick:
        // no burst debt accumulates from the stall.
        assert_eq!(
            grid.at_or_before(next + HOST_EVENT_FALLBACK),
            tick(origin, 15)
        );
    }

    /// Controller bounds: `at_or_before(now + max_delay)` for the 1 s
    /// and 5 s max-delays lands ON the grid, never past the bound, and
    /// never more than one tick early — for every arming phase.
    #[test]
    fn one_and_five_second_max_delays_align_without_extending_bound() {
        let origin = Instant::now();
        let grid = grid_at(origin);
        // (arming phase ms after a tick, expected tick secs for 1s, for 5s)
        for (phase_ms, expected_1s, expected_5s) in
            [(0_u64, 1_u64, 5_u64), (1, 1, 5), (500, 1, 5), (999, 1, 5)]
        {
            let now = tick(origin, 20) + Duration::from_millis(phase_ms);
            let tick_1s = grid.at_or_before(now + Duration::from_secs(1));
            assert_eq!(
                tick_1s,
                tick(origin, expected_1s + 20),
                "1s bound, phase {phase_ms}ms"
            );
            assert!(tick_1s <= now + Duration::from_secs(1));
            assert!(now + Duration::from_secs(1) - tick_1s < HOST_EVENT_FALLBACK);
            let tick_5s = grid.at_or_before(now + Duration::from_secs(5));
            assert_eq!(
                tick_5s,
                tick(origin, expected_5s + 20),
                "5s bound, phase {phase_ms}ms"
            );
            assert!(tick_5s <= now + Duration::from_secs(5));
            assert!(now + Duration::from_secs(5) - tick_5s < HOST_EVENT_FALLBACK);
        }
    }

    #[test]
    fn process_origin_is_seeded_once_and_shared_by_copies() {
        let first = HostRecoveryGrid::process(Instant::now());
        // A later call with a different `now` returns the SAME origin:
        // whoever seeded the process owns the phase for everyone.
        let later = HostRecoveryGrid::process(Instant::now() + Duration::from_secs(3_600));
        assert_eq!(first.origin, later.origin);
        // Copyable: a copied handle rounds identically.
        let copied = first;
        assert_eq!(
            copied.at_or_before(first.origin + Duration::from_millis(2_500)),
            first.origin + Duration::from_secs(2)
        );
        assert_eq!(first, copied);
    }
}
