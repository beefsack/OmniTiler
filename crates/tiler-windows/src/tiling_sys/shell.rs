#![forbid(unsafe_code)]
use super::*;

// The shell-surface recognizer lives in
// [`crate::tiling::shell_kind_of`]: observation, capture, the live border
// gate, foreground admission, and product hiding all read that one
// verdict instead of re-deriving class sets here.

pub(super) fn rect_from_win(rect: RECT) -> Option<Rect> {
    let w = (rect.right as i64 - rect.left as i64).try_into().ok()?;
    let h = (rect.bottom as i64 - rect.top as i64).try_into().ok()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(Rect {
        x: rect.left,
        y: rect.top,
        w,
        h,
    })
}
