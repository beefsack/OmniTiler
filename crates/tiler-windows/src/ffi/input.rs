//! Safe cursor, key-state, and key-pair reads.
//!
//! `INPUT` unions and out-pointers stay inside these functions.

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    Some((point.x, point.y))
}

/// Mechanical cursor warp: one `SetCursorPos` with no input synthesis,
/// no click, and no wait. Returns true when the OS reports success; the
/// caller re-reads the position, so success alone never proves arrival.
/// Production gates (fresh reply, game lane, invalidation) live in the
/// world diff, never here.
pub fn set_cursor_pos(x: i32, y: i32) -> bool {
    unsafe { SetCursorPos(x, y) != 0 }
}

#[cfg(test)]
type TranslationFixture = ((u32, u32, u64), Option<char>);

// Test-only async-state fake at this native edge: `(ctrl, alt, shift)`
// physical levels the callback guard reads, so trampoline tests never
// depend on the developer's real keyboard. Production reads stay real.
#[cfg(test)]
thread_local! {
    static TEST_ASYNC_LEVELS: std::cell::Cell<Option<(bool, bool, bool)>> =
        const { std::cell::Cell::new(None) };
    static TEST_FOREGROUND_LAYOUT: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
    static TEST_TRANSLATE: std::cell::RefCell<Option<TranslationFixture>> =
        const { std::cell::RefCell::new(None) };
    /// Whether the key-state slice forwarded to the test seam was
    /// all-zero at its last call (`None` until a fake call happens).
    static TEST_TRANSLATE_ZERO_STATE: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub fn test_set_async_levels(ctrl: bool, alt: bool, shift: bool) {
    TEST_ASYNC_LEVELS.with(|f| f.set(Some((ctrl, alt, shift))));
}

#[cfg(test)]
pub fn test_set_foreground_layout(layout: u64) {
    TEST_FOREGROUND_LAYOUT.with(|f| f.set(Some(layout)));
}

#[cfg(test)]
pub fn test_set_translate(result: Option<char>) {
    TEST_TRANSLATE.with(|f| *f.borrow_mut() = Some(((0, 0, 0), result)));
}

/// Last fake-translation call args `(vk, scan, layout)`, so tests can
/// prove the captured full-width scalars reached translation.
#[cfg(test)]
pub fn test_translate_args() -> Option<(u32, u32, u64)> {
    TEST_TRANSLATE.with(|f| f.borrow().as_ref().map(|(args, _)| *args))
}

/// Whether the key-state slice forwarded to the fake at the
/// `ToUnicodeEx` boundary was unmodified (all-zero) at its last call,
/// so tests can prove production forwards no modifier bits.
#[cfg(test)]
pub fn test_translate_observed_zero_state() -> Option<bool> {
    TEST_TRANSLATE_ZERO_STATE.with(|f| f.get())
}

#[cfg(test)]
pub fn test_clear_input_fakes() {
    TEST_ASYNC_LEVELS.with(|f| f.set(None));
    TEST_FOREGROUND_LAYOUT.with(|f| f.set(None));
    TEST_TRANSLATE.with(|f| *f.borrow_mut() = None);
    TEST_TRANSLATE_ZERO_STATE.with(|f| f.set(None));
}

pub fn async_key_down(vk: u32) -> bool {
    #[cfg(test)]
    if let Some((ctrl, alt, shift)) = TEST_ASYNC_LEVELS.with(|f| f.get()) {
        return match vk {
            0x10 => shift,
            0x11 => ctrl,
            0x12 => alt,
            _ => false,
        };
    }
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

/// MAKELPARAM packing for mouse-position messages: low word x, high word
/// y (narrowing truncation is the packing). Pure and unit-tested.
pub fn pack_mouse_lparam(x: i32, y: i32) -> isize {
    (((y as u32) << 16) | (x as u32 & 0xFFFF)) as usize as isize
}

/// Monotonic tick count in milliseconds (the trace-only native delivery
/// gap domain). No timing claim beyond the counter itself.
pub fn tick_count() -> u32 {
    unsafe { GetTickCount() }
}

/// Foreground thread keyboard layout (`HKL`) captured as an opaque
/// scalar (`0` when no foreground window/thread is readable). Read in
/// the hook callback only to stamp the relayed raw key; the layout
/// translation itself runs off-hook. One `GetForegroundWindow` plus one
/// `GetKeyboardLayout` -- no state change, no allocation.
pub fn foreground_layout() -> u64 {
    #[cfg(test)]
    if let Some(layout) = TEST_FOREGROUND_LAYOUT.with(|f| f.get()) {
        return layout;
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return 0;
    }
    let thread = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            hwnd,
            std::ptr::null_mut(),
        )
    };
    if thread == 0 {
        return 0;
    }
    let layout = unsafe { GetKeyboardLayout(thread) };
    layout as usize as u64
}

/// Off-hook layout translation of one captured key: `ToUnicodeEx` over
/// the captured VK / scan code and layout handle, with an unmodified
/// (all-zero) key-state buffer. Returns the single base character, or
/// `None` for dead/absent keys and for control scalars. Runs on the
/// owner/IPC thread only (never the callback). Translation takes no
/// modifier level: shift must not uppercase the base char and
/// ctrl/alt must not turn it into a control code (Wave 2A consumes
/// `base_char` as the unmodified key). Modifiers and the extended flag
/// stay on the raw key for the typed event, never in this lookup.
pub fn translate_key_base_char(vk: u32, scan: u32, layout: u64) -> Option<char> {
    if layout == 0 {
        return None;
    }
    // Unmodified state: no modifier (or Caps Lock) bits set, so the
    // layout yields the key's base character for every chord.
    let state = [0u8; 256];
    let mut buffer = [0u16; 4];
    let length = call_to_unicode_ex(vk, scan, &state, &mut buffer, layout);
    if length < 1 {
        return None;
    }
    let units = &buffer[..length.min(4) as usize];
    // Control scalars (ctrl chords on some layouts, Tab/Enter/Esc
    // transducing to `\t`/`\r`/`\x1b`, DEL/NEL) never surface as a
    // base char.
    char::decode_utf16(units.iter().copied())
        .last()
        .and_then(Result::ok)
        .filter(|c| !c.is_control())
}

/// The `ToUnicodeEx` boundary. Production calls the API; under
/// `cfg(test)` a preset fixture seams here instead (see
/// `test_set_translate`), so translation regressions stay offline
/// while the forwarded args/state remain observable and the returned
/// units still flow through production decoding/filtering in
/// `translate_key_base_char`. The length is at most 2 for one press
/// (dead key + char); negative means dead/absent, zero no translation.
fn call_to_unicode_ex(
    vk: u32,
    scan: u32,
    state: &[u8; 256],
    buffer: &mut [u16; 4],
    layout: u64,
) -> i32 {
    #[cfg(test)]
    if let Some((_, result)) = TEST_TRANSLATE.with(|f| *f.borrow()) {
        TEST_TRANSLATE.with(|f| {
            *f.borrow_mut() = Some(((vk, scan, layout), result));
        });
        TEST_TRANSLATE_ZERO_STATE.with(|f| f.set(Some(state.iter().all(|&byte| byte == 0))));
        return match result {
            // Fake dead key, mirroring the API's negative return.
            None => -1,
            Some(c) => {
                let scalar = c as u32;
                if scalar < 0x10000 {
                    buffer[0] = scalar as u16;
                    1
                } else {
                    let pair = scalar - 0x10000;
                    buffer[0] = 0xD800 + (pair >> 10) as u16;
                    buffer[1] = 0xDC00 + (pair & 0x3FF) as u16;
                    2
                }
            }
        };
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ToUnicodeEx;
    // SAFETY: `state` is the 256-byte key-state array the API reads
    // for the call and lives until it returns; `buffer` is writable
    // for the `buffer.len()` units reported; `layout` is a captured
    // HKL scalar (zero rejected by the caller) the API only reads.
    // Flag bit 2 (Windows 10 1607+) leaves keyboard state unchanged.
    unsafe {
        ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            1 << 2,
            (layout as usize as *mut std::ffi::c_void)
                as windows_sys::Win32::UI::Input::KeyboardAndMouse::HKL,
        )
    }
}

/// Process-global recorder delivery wake: an auto-reset event the hook
/// callback signals (one `SetEvent`, no allocation) each time it
/// deposits a raw key into the single slot, so the owner can block in
/// [`wait_recorder_wake`] instead of polling. Created lazily by
/// [`ensure_recorder_wake`] (install-time on the owner thread, so the
/// callback itself never allocates); the raw handle is stable for the
/// process lifetime and may be waited with timeout `0` probes by glue
/// that already owns a wait set.
static RECORDER_WAKE: std::sync::LazyLock<Option<std::os::windows::io::OwnedHandle>> =
    std::sync::LazyLock::new(super::sync::create_auto_reset_event);

/// Create the recorder wake event on first use (owner/install thread).
pub fn ensure_recorder_wake() {
    let _ = &*RECORDER_WAKE;
}

/// Stable native handle of the recorder wake event (`0` when creation
/// failed: glue then falls back to take-only drains, never polling on
/// a guessed handle).
pub fn recorder_wake_handle() -> usize {
    use std::os::windows::io::AsRawHandle as _;
    RECORDER_WAKE
        .as_ref()
        .map(|h| h.as_raw_handle() as usize)
        .unwrap_or(0)
}

/// Signal the recorder wake (hook callback side): one `SetEvent` when
/// the event exists, nothing otherwise. Never allocates, never waits.
pub fn signal_recorder_wake() {
    if let Some(handle) = RECORDER_WAKE.as_ref() {
        let _ = super::sync::signal_event(handle);
    }
}

/// Block for the recorder wake up to `timeout_ms` (`u32::MAX` waits
/// indefinitely). Returns true when signaled; auto-reset, so a true
/// result consumes the signal (the caller then takes the slot key).
pub fn wait_recorder_wake(timeout_ms: u32) -> bool {
    match RECORDER_WAKE.as_ref() {
        Some(handle) => super::sync::wait_event_timeout(handle, timeout_ms),
        None => false,
    }
}

/// One keyboard down/up pair through `SendInput`: the down plus its up
/// with no scancode masquerading. Returns the accepted-event count plus
/// whether the bounded partial-release ran (a down without its up gets
/// exactly one up release, nothing else repaired).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPairSend {
    pub inserted: u8,
    pub release_sent: bool,
}

pub fn send_key_pair(vk: u16) -> KeyPairSend {
    let inserted = unsafe {
        let mut pair: [INPUT; 2] = std::mem::zeroed();
        pair[0].r#type = INPUT_KEYBOARD;
        pair[0].Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: 0,
            time: 0,
            dwExtraInfo: 0,
        };
        pair[1].r#type = INPUT_KEYBOARD;
        pair[1].Anonymous.ki = KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: KEYEVENTF_KEYUP,
            time: 0,
            dwExtraInfo: 0,
        };
        let size = std::mem::size_of::<INPUT>() as i32;
        SendInput(2, pair.as_ptr(), size)
    };
    if inserted == 1 {
        let release = unsafe {
            let mut up: INPUT = std::mem::zeroed();
            up.r#type = INPUT_KEYBOARD;
            up.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: 0,
            };
            let size = std::mem::size_of::<INPUT>() as i32;
            SendInput(1, &up, size)
        };
        KeyPairSend {
            inserted: 1,
            release_sent: release == 1,
        }
    } else {
        KeyPairSend {
            inserted: inserted.min(u32::from(u8::MAX)) as u8,
            release_sent: false,
        }
    }
}

/// Timeout for the hit-test send, in milliseconds (matches the previous
/// inline call site).
pub const HITTEST_TIMEOUT_MS: u32 = 10;

/// One relative mouse-move event through `SendInput` (test support only:
/// the live Raw Input witness probe). Returns the inserted-event count; the
/// caller owns the foreground/cursor safety gate, this only injects.
#[cfg(test)]
pub fn send_mouse_move_relative(dx: i32, dy: i32) -> u32 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe { SendInput(1, &input, std::mem::size_of::<INPUT>() as i32) }
}

#[cfg(test)]
mod tests {
    use super::{
        test_clear_input_fakes, test_set_translate, test_translate_args,
        test_translate_observed_zero_state, translate_key_base_char,
    };

    /// Opaque nonzero layout scalar: the seam never dereferences it,
    /// and no real layout is loaded (fully offline, deterministic).
    const LAYOUT: u64 = 0x0409_0009_0000_1234;

    #[test]
    fn translate_base_char_forwards_unmodified_state() {
        test_clear_input_fakes();
        test_set_translate(Some('a'));
        // VK_A, scan 0x1E. The seam observes exactly what production
        // forwards to `ToUnicodeEx`: the full-width scalars verbatim
        // and an all-zero key-state (no modifier bits can leak, so no
        // shift-uppercasing or ctrl/alt control codes). The fake's
        // returned units still decode through the production path.
        assert_eq!(translate_key_base_char(0x41, 0x1E, LAYOUT), Some('a'));
        assert_eq!(test_translate_args(), Some((0x41, 0x1E, LAYOUT)));
        assert_eq!(test_translate_observed_zero_state(), Some(true));
        test_clear_input_fakes();
    }

    #[test]
    fn translate_base_char_rejects_control_scalars() {
        test_clear_input_fakes();
        for control in [
            '\0', '\x01', '\x08', '\t', '\n', '\r', '\x1b', '\x7f', '\u{85}',
        ] {
            test_set_translate(Some(control));
            assert_eq!(
                translate_key_base_char(0x41, 0x1E, LAYOUT),
                None,
                "control scalar {control:?} must be rejected"
            );
        }
        // Non-control scalars survive production decoding/filtering,
        // including a two-unit (surrogate pair) scalar.
        for expected in ['a', ' ', '\u{1f600}'] {
            test_set_translate(Some(expected));
            assert_eq!(translate_key_base_char(0x41, 0x1E, LAYOUT), Some(expected));
        }
        // Fake dead key (negative seam length) omits the base char.
        test_set_translate(None);
        assert_eq!(translate_key_base_char(0x41, 0x1E, LAYOUT), None);
        test_clear_input_fakes();
    }
}
