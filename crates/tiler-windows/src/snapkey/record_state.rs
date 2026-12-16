#![forbid(unsafe_code)]
//! Process-global recorder wiring between the control-pipe owner and
//! the hook callback thread's classifier state.
//!
//! The lease itself lives in [`super::CaptureLease`] (atomics + the
//! single outstanding raw-key slot, callback-readable). This module
//! owns the one process-wide handle the glue needs without touching
//! `tiling_sys/run_loop*.rs` or `input_pump/native/mod.rs`: the
//! active lease shared between the pipe server (arm / renew /
//! release / take) and any thread that wants the callback's view.
//!
//! There is deliberately no owner-side suppression-stamp set: the
//! callback drops the tiling intent its own classification just
//! queued (only when this event actually queued it), and the lane's
//! per-VK holds ride repeats/ups swallowed across lease-generation
//! and foreground changes until the paired up. A generation-stamped
//! stamp consumed owner-side could instead go stale across a focus
//! switch and suppress a later genuine chord; the in-callback drop
//! cannot, because it is scoped to the exact event borrow.

use std::sync::LazyLock;

use super::CaptureLease;

/// The one recorder lease for this process. Pipe restarts reuse the same
/// gate. It is initialized without runtime work on the hook thread.
static RECORDER_LEASE: CaptureLease = CaptureLease::new();

pub fn recorder_lease() -> &'static CaptureLease {
    &RECORDER_LEASE
}

/// Monotonic clock read for lease arm/renew/expiry decisions, in the
/// same domain the callback uses for liveness: milliseconds since this
/// process's recorder epoch. The owner glue calls this for every
/// arm/renew/delivery validation so all comparisons share one origin
/// (never `GetTickCount` or a second `Instant` epoch). Cheap, no lock.
pub fn recorder_now_ms() -> u64 {
    static EPOCH: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    EPOCH.elapsed().as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_lease_is_a_process_singleton() {
        let a = recorder_lease() as *const CaptureLease;
        let b = recorder_lease() as *const CaptureLease;
        assert_eq!(a, b);
    }

    #[test]
    fn recorder_clock_is_monotonic() {
        let first = recorder_now_ms();
        let second = recorder_now_ms();
        assert!(second >= first);
    }
}
