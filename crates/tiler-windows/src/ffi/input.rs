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
type TranslationFixture = ((u32, u32, bool, u64), Option<char>);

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
    TEST_TRANSLATE.with(|f| *f.borrow_mut() = Some(((0, 0, false, 0), result)));
}

/// Last fake-translation call args `(vk, scan, extended, layout)`, so
/// tests can prove the captured full-width scalars reached translation.
#[cfg(test)]
pub fn test_translate_args() -> Option<(u32, u32, bool, u64)> {
    TEST_TRANSLATE.with(|f| f.borrow().as_ref().map(|(args, _)| *args))
}

#[cfg(test)]
pub fn test_clear_input_fakes() {
    TEST_ASYNC_LEVELS.with(|f| f.set(None));
    TEST_FOREGROUND_LAYOUT.with(|f| f.set(None));
    TEST_TRANSLATE.with(|f| *f.borrow_mut() = None);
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
/// the captured scan code / VK / modifier level and layout handle.
/// Returns the single base character, or `None` for dead/absent keys.
/// Runs on the owner/IPC thread only (never the callback); the key
/// state buffer is synthesized from the captured modifier level, which
/// is exact for the chord's own modifiers in the common case.
#[allow(clippy::too_many_arguments)]
pub fn translate_key_base_char(
    vk: u32,
    scan: u32,
    extended: bool,
    super_held: bool,
    ctrl_held: bool,
    alt_held: bool,
    shift_held: bool,
    layout: u64,
) -> Option<char> {
    #[cfg(test)]
    if let Some((_, result)) = TEST_TRANSLATE.with(|f| *f.borrow()) {
        TEST_TRANSLATE.with(|f| {
            *f.borrow_mut() = Some(((vk, scan, extended, layout), result));
        });
        return result;
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ToUnicodeEx;
    if layout == 0 {
        return None;
    }
    // Synthesize the 256-byte key state from the captured level. The
    // one-element scan-code high bit marks extended keys for
    // ToUnicodeEx's scan-code parameter (bit 8 in the low word is the
    // extended flag on some layouts; the VK is authoritative here).
    let mut state = [0u8; 256];
    let mut mark = |vk_code: u32, held: bool| {
        if held && (vk_code as usize) < 256 {
            state[vk_code as usize] = 0x80;
        }
    };
    mark(0x5B, super_held); // VK_LWIN
    mark(0x5C, super_held); // VK_RWIN
    mark(17, ctrl_held); // VK_CONTROL
    mark(18, alt_held); // VK_MENU
    mark(16, shift_held); // VK_SHIFT
    let _ = extended;
    // ToUnicodeEx reads the caller's thread dead-key state; the
    // synthesized buffer above carries the captured level. The result
    // length is at most 2 for one press (dead key + char); a negative
    // return means dead/absent, zero means no translation.
    let mut buffer = [0u16; 4];
    let length = unsafe {
        ToUnicodeEx(
            vk,
            scan,
            state.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            // Bit 2 (Windows 10 1607+): do not change keyboard state,
            // so the caller's (or any thread's) pending dead-key state
            // is never mutated by this off-hook translation.
            1 << 2,
            (layout as usize as *mut std::ffi::c_void)
                as windows_sys::Win32::UI::Input::KeyboardAndMouse::HKL,
        )
    };
    if length < 1 {
        return None;
    }
    let units = &buffer[..length.min(4) as usize];
    char::decode_utf16(units.iter().copied())
        .last()
        .and_then(Result::ok)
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
