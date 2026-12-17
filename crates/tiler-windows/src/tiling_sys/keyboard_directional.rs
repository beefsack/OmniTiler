#![forbid(unsafe_code)]
use super::*;

/// Mechanical foreground verification for the directional snap chain: the
/// world apply already spent the single focus/follow effect, so this only
/// reads the foreground against the expected window (observed or retained
/// overlay) to decide the advance. Never actuates.
pub(super) fn foreground_matches(
    state: &TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    token: &str,
) -> bool {
    overlay_expected(state, observed, retained, token)
        .is_some_and(|expected| crate::ffi::foreground_window() == expected.hwnd)
}
