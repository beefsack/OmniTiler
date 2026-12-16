#![forbid(unsafe_code)]
use super::*;

/// Portable observed target identity for frozen-allowlist matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedTarget {
    pub hwnd: u64,
    pub pid: u32,
    pub process_creation: String,
    pub exe_path: String,
    pub user_sid: String,
    pub session_id: u32,
}

/// Returns `None` when no correction applies: unreadable DPI on either side
/// (never guessed), no change, or an unmappable frame. A recompute that
/// equals the attempted outer still corrects: the producer evidence scales
/// beyond inset deltas, so equal geometry reasserts the intended allocation
/// under verified fresh state instead of assuming the first write landed.
/// Pure; the native path supplies live reads and bounds correction to one
/// attempt per window per tick (a second flip falls through to the tick
/// readback lanes, so flapping DPI terminates without timers or counters).
#[must_use]
pub fn dpi_transition_reouter(
    dpi_before: Option<u32>,
    dpi_after: Option<u32>,
    effective: &Rect,
    fresh_insets: &FrameInsets,
) -> Option<Rect> {
    match (dpi_before, dpi_after) {
        (Some(before), Some(after)) if before != after => fresh_insets.visible_to_outer(*effective),
        _ => None,
    }
}

// NOTE: normalized gesture lifecycle and pure gesture decisions (stage 4a)
// are owned by the shared core (`tiler_core::gesture`); the adapter only
// observes, captures, renders, and applies. Native call sites import the
// owner directly.
