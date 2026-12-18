#![forbid(unsafe_code)]
use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// One minimum-hint query outcome. `Hint` carries a usable hint; `NoHint`
/// is a successful query that reported no usable hint (proven empty: it
/// replaces last-good state). `Timeout`, `Failed`, and `Invalid` are
/// unproven: same-DPI last-good keeps serving unchanged, while an entry
/// with no last-good (newcomer, or DPI-invalidated) arms a bounded-backoff
/// retry so a transiently busy app cannot wedge the workspace forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HintOutcome {
    Hint,
    NoHint,
    Timeout,
    Failed,
    Invalid,
}

/// Per-member hint scheduling state, keyed by full member identity plus
/// the token/tag lifecycle. `offered` is the sample last submitted to (or
/// retained for) the worker: an unchanged sample never re-offers, error
/// outcomes included (except a due unproven retry, which clears `offered`
/// once so the same sample re-offers). `proven`/`proven_hints` are the
/// last accepted Hint/NoHint sample and its converted hints: while they
/// stand, `hint_logged` carries the hints (usable, or truthful empty for
/// NoHint) on every lane, fullscreen included (zero queries there, but
/// already-proven same-DPI hints keep publishing so core never holds;
/// born-fullscreen entries simply have no proven hints). A proven
/// effective-DPI change or identity break clears them and `hint_logged`
/// at once; same-DPI refreshes and failures keep serving them.
/// `retry_at`/`retry_attempts` arm only while unproven after an accepted
/// Timeout/Failed/Invalid (bounded exponential backoff, capped), expose
/// `rows::hint_retry_at` to the owner wait, and clear on proof, identity
/// change, generation supersession, or an ineligible/missing lane.
/// `generation` advances on every owner-observed sample change (before
/// merge) and identity reset; only a completion stamped with the current
/// generation may publish. `inflight` is the causal ticket of the one
/// submission physically with the worker: at most one per HWND, and only
/// its own terminal completion (result or cancellation) may clear it.
#[derive(Debug, Clone)]
pub(super) struct HintTicket {
    /// Globally unique submission id: never reused across lifetimes,
    /// entries, or generations for the same HWND.
    pub(super) id: u64,
    cancelled: Arc<AtomicBool>,
}

impl HintTicket {
    pub(super) fn new(id: u64, cancelled: Arc<AtomicBool>) -> Self {
        Self { id, cancelled }
    }

    /// Per-accepted-request atomic cancellation: queued work retires
    /// on this flag without native work, running work stops before
    /// open/send and discards its result on landing. Either way the
    /// transport still owes exactly one terminal completion carrying
    /// this ticket.
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone)]
pub(super) struct HintEntry {
    pub(super) token: String,
    pub(super) tag: String,
    pub(super) offered: Option<HintSample>,
    pub(super) proven: Option<HintSample>,
    pub(super) proven_hints: Option<WindowSizeHints>,
    pub(super) generation: u64,
    pub(super) generation_sample: Option<HintSample>,
    pub(super) inflight: Option<HintTicket>,
    /// Bounded-backoff retry deadline for an unproven eligible lane
    /// (Timeout/Failed/Invalid with no same-DPI last-good): armed only
    /// while unproven, so settled entries expose no idle deadline.
    pub(super) retry_at: Option<Instant>,
    pub(super) retry_attempts: u32,
}

impl HintEntry {
    pub(super) fn new(token: String, tag: String) -> Self {
        Self {
            token,
            tag,
            offered: None,
            proven: None,
            proven_hints: None,
            generation: 0,
            generation_sample: None,
            inflight: None,
            retry_at: None,
            retry_attempts: 0,
        }
    }

    /// Identity moved: clear every sample-bound field and advance the
    /// generation so pre-reset completions can never publish. The
    /// in-flight ticket is cancelled but kept: its causal terminal
    /// completion retires only its own slot when it lands.
    pub(super) fn reset_identity(&mut self, token: String, tag: String) {
        if let Some(ticket) = &self.inflight {
            ticket.cancel();
        }
        self.token = token;
        self.tag = tag;
        self.generation += 1;
        self.offered = None;
        self.proven = None;
        self.proven_hints = None;
        self.generation_sample = None;
        self.retry_at = None;
        self.retry_attempts = 0;
    }
}

/// Test-controlled clock for diagnostics (unit tests only).
pub(super) fn hint_now() -> Instant {
    #[cfg(test)]
    {
        if let Some(now) = INJECTED_NOW.with(|slot| slot.get()) {
            return now;
        }
    }
    Instant::now()
}

#[cfg(test)]
thread_local! {
    static INJECTED_NOW: std::cell::Cell<Option<Instant>> = const {
        std::cell::Cell::new(None)
    };
}

/// Pin the diagnostics clock (test-only). Cleared by [`clear_test_hints`].
#[cfg(test)]
pub(super) fn inject_hint_now(now: Option<Instant>) {
    INJECTED_NOW.with(|slot| slot.set(now));
}

// Test-only controlled fresh-hint results, keyed by HWND: tests inject
// already-converted hints so owner scheduling/merge exercise the real
// lanes without native windows. Compiled out of production builds.
#[cfg(test)]
thread_local! {
    static INJECTED_HINTS: std::cell::RefCell<std::collections::HashMap<u64, WindowSizeHints>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Inject one controlled fresh-hint result for `hwnd` (test-only).
#[cfg(test)]
pub(super) fn inject_test_hints(hwnd: u64, hints: WindowSizeHints) {
    INJECTED_HINTS.with(|map| {
        map.borrow_mut().insert(hwnd, hints);
    });
}

/// Drop every injected fresh-hint result plus the pinned clock (test-only).
#[cfg(test)]
pub(super) fn clear_test_hints() {
    INJECTED_HINTS.with(|map| {
        map.borrow_mut().clear();
    });
    INJECTED_NOW.with(|slot| slot.set(None));
}

/// Controlled fresh-hint result for `hwnd`, if injected (test-only):
/// non-empty hints read `Hint`, empty hints read successful-empty `NoHint`.
#[cfg(test)]
pub(super) fn test_hint_for(hwnd: u64) -> Option<(WindowSizeHints, HintOutcome)> {
    INJECTED_HINTS
        .with(|map| map.borrow().get(&hwnd).copied())
        .map(|hints| {
            let outcome = if hints.is_empty() {
                HintOutcome::NoHint
            } else {
                HintOutcome::Hint
            };
            (hints, outcome)
        })
}
