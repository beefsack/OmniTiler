//! Thread message pump and the alertable outer wait.
//!
//! The `MSG` buffer and every handle pointer stay inside these functions.
//! Wait handles cross as opaque values only; an invalid handle reports
//! `Failed`, never undefined behavior.

use std::os::windows::io::RawHandle;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_NOREMOVE, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SetTimer,
    TranslateMessage, WM_TIMER,
};

/// Drain pending loop-thread messages (delivering hook callbacks) without
/// waiting. Returns true when anything flowed. A queued `WM_QUIT` is
/// terminal for the drain: it is consumed (never dispatched, per the
/// message contract), latched as a quit stop, and draining stops there
/// so no later message is dispatched after the quit.
pub fn drain_messages() -> bool {
    drain_messages_inner(None, usize::MAX).0
}

/// Pure drain classification for one peeked message id: quit stops the
/// drain (and latches); everything else dispatches normally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrainAction {
    Dispatch,
    QuitStop,
}

fn classify_drain_message(msg: u32) -> DrainAction {
    if crate::tray::message_requests_quit_stop(msg) {
        DrainAction::QuitStop
    } else {
        DrainAction::Dispatch
    }
}

/// Bounded variant of [`drain_messages`] for a thread that must stay
/// responsive to a stop signal during a message flood: after each
/// dispatched message (at most `budget` of them) `stop` is rechecked,
/// and true is returned as soon as it holds instead of draining the
/// whole queue first. The predicate is the caller's local stop probe
/// (e.g. an auto-reset control event); when it reports true the caller
/// owns acting on that signal directly, not re-waiting on it. A queued
/// `WM_QUIT` also returns true (and latches the terminal stop): the
/// thread's loop contract ends at quit regardless of the local probe.
pub fn drain_messages_bounded(stop: &dyn Fn() -> bool, budget: usize) -> bool {
    drain_messages_inner(Some(stop), budget).1
}

fn drain_messages_inner(stop: Option<&dyn Fn() -> bool>, budget: usize) -> (bool, bool) {
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    let mut flowed = false;
    let mut seen: usize = 0;
    loop {
        if seen >= budget {
            break;
        }
        if let Some(stop) = stop
            && stop()
        {
            return (flowed, true);
        }
        let has = unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) };
        if has == 0 {
            break;
        }
        flowed = true;
        seen += 1;
        if classify_drain_message(msg.message) == DrainAction::QuitStop {
            crate::ffi::tray::request_terminal_stop(crate::tray::TerminalStopReason::Quit);
            return (true, true);
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    (flowed, false)
}

/// Outcome of one alertable wait over `handles` plus the thread message
/// queue. `Signaled(i)` names the wait handle index; message-queue
/// readiness reports `Message` distinctly from signaled handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgWaitOutcome {
    Signaled(usize),
    Message,
    Timeout,
    Failed,
}

/// Wait-handle capacity across the pump callers: the owner outer wait
/// carries input + ack + up to seven extras (watches, async wakes, and
/// the console-control wake), so the cap leaves headroom over the
/// largest real set while staying far below the OS wait limit.
const MAX_WAIT: usize = 16;

/// Raw `MsgWaitForMultipleObjectsEx` return code over `handles` plus the
/// thread message queue (the `WAIT_OBJECT_0 + n` contract: handles first,
/// then the queue). The caller maps it with its own pure classifier, so
/// the code (a plain value, never a pointer) crosses safely.
pub fn msg_wait_raw(handles: &[RawHandle], timeout_ms: u32) -> u32 {
    msg_wait_raw_flags(handles, timeout_ms, 0)
}

fn msg_wait_raw_flags(handles: &[RawHandle], timeout_ms: u32, flags: u32) -> u32 {
    let mut native = [std::ptr::null_mut(); MAX_WAIT];
    let mut count: u32 = 0;
    for raw in handles {
        if (count as usize) >= MAX_WAIT {
            break;
        }
        native[count as usize] = *raw;
        count += 1;
    }
    unsafe {
        if count == 0 {
            MsgWaitForMultipleObjectsEx(0, std::ptr::null(), timeout_ms, QS_ALLINPUT, flags)
        } else {
            MsgWaitForMultipleObjectsEx(count, native.as_ptr(), timeout_ms, QS_ALLINPUT, flags)
        }
    }
}

fn classify_msg_wait(result: u32, handle_count: usize) -> MsgWaitOutcome {
    const WAIT_TIMEOUT: u32 = 258;
    if result == WAIT_TIMEOUT {
        MsgWaitOutcome::Timeout
    } else if (result as usize) < handle_count {
        MsgWaitOutcome::Signaled(result as usize)
    } else if result as usize == handle_count {
        MsgWaitOutcome::Message
    } else {
        MsgWaitOutcome::Failed
    }
}

/// Wait for any of `handles` (opaque waitable values borrowed from their
/// owners, e.g. `OwnedHandle`s and watch handles) or a thread message,
/// up to `timeout_ms`. `u32::MAX` blocks at healthy idle.
pub fn msg_wait(handles: &[RawHandle], timeout_ms: u32) -> MsgWaitOutcome {
    classify_msg_wait(
        msg_wait_raw(handles, timeout_ms),
        handles.len().min(MAX_WAIT),
    )
}

/// Dedicated wait for the location pump only: same handle/queue outcome
/// mapping as [`msg_wait`], but with `MWMO_INPUTAVAILABLE` instead of
/// plain flags `0`. Every other caller keeps the flags-`0` wait.
///
/// Bounded-drain pairing (required): `PeekMessageW` clears the
/// queue's new-input bits even for messages it does not remove, so
/// after a bounded drain stops at its budget, messages still queued
/// no longer read as new input to a plain flags-`0` wait, which can
/// block despite that backlog until another message arrives.
/// `MWMO_INPUTAVAILABLE` instead reports input already available,
/// so the next wait returns `Message` at once. Pair it with a
/// bounded drain after each `Message` wake: a sent/system wake may
/// leave no removable posted message (the drain then finds none
/// and the next wait blocks again), whereas leaving posted
/// messages undrained would make this wait return immediately
/// and repeat.
pub(crate) fn msg_wait_input_available(handles: &[RawHandle], timeout_ms: u32) -> MsgWaitOutcome {
    classify_msg_wait(
        msg_wait_raw_flags(handles, timeout_ms, MWMO_INPUTAVAILABLE),
        handles.len().min(MAX_WAIT),
    )
}

/// Prime the calling thread's message queue so a message loop can run
/// (delivers nothing, waits for nothing).
pub fn prime_thread_queue() {
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
}

/// Arm a periodic thread timer firing `WM_TIMER` every `interval_ms`; `0`
/// when the API refuses it (the caller fails closed, as before).
pub fn set_thread_timer(interval_ms: u32) -> usize {
    unsafe { SetTimer(std::ptr::null_mut(), 0, interval_ms, None) }
}

/// Disarm a thread timer armed by [`set_thread_timer`].
pub fn kill_thread_timer(timer_id: usize) {
    unsafe { KillTimer(std::ptr::null_mut(), timer_id) };
}

/// One blocking wait step of a timer-driven message loop: non-timer
/// messages are dispatched internally and skipped, so the caller only
/// sees timer ticks, ordered shutdown (`Quit`), or a broken pump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerMessage {
    Tick,
    Quit,
    Failed,
}

pub fn wait_timer_message() -> TimerMessage {
    loop {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r == 0 {
            return TimerMessage::Quit;
        }
        if r == -1 {
            return TimerMessage::Failed;
        }
        if msg.message == WM_TIMER {
            return TimerMessage::Tick;
        }
    }
}

/// Test-only harness around the native thread queue: post one
/// harmless marked thread message to the calling thread. The
/// marker is an ordinary user message with distinct payloads, so a
/// test can prove the exact message still queued after a wait that
/// must not pump owner messages. Returns false when the queue
/// refused the post.
#[cfg(test)]
pub(crate) fn post_test_thread_marker(message: u32, wparam: usize, lparam: isize) -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW;

    let thread_id = unsafe { GetCurrentThreadId() };
    unsafe { PostThreadMessageW(thread_id, message, wparam, lparam) != 0 }
}

/// Test-only harness around the native thread queue: remove and
/// return the oldest queued thread message matching all three
/// marker fields. Non-matching messages are removed and discarded
/// first (tests isolate one thread queue and post only the marker),
/// and `None` means the queue held no such message. Removal starts
/// only after a non-removing peek has seen the first matching
/// message; a match that is no longer present reports `None`.
#[cfg(test)]
pub(crate) fn take_test_thread_marker(
    message: u32,
    wparam: usize,
    lparam: isize,
) -> Option<(u32, usize, isize)> {
    let matches =
        |msg: &MSG| msg.message == message && msg.wParam == wparam && msg.lParam == lparam;
    let mut seen_peek = false;
    let mut peeked: MSG = unsafe { std::mem::zeroed() };
    while unsafe { PeekMessageW(&mut peeked, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) } != 0 {
        if matches(&peeked) {
            seen_peek = true;
            break;
        }
        let mut discarded: MSG = unsafe { std::mem::zeroed() };
        if unsafe { PeekMessageW(&mut discarded, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            break;
        }
    }
    if !seen_peek {
        return None;
    }
    let mut removed: MSG = unsafe { std::mem::zeroed() };
    loop {
        if unsafe { PeekMessageW(&mut removed, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            return None;
        }
        if matches(&removed) {
            return Some((removed.message, removed.wParam, removed.lParam));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_classifies_only_quit_as_terminal() {
        assert_eq!(
            classify_drain_message(crate::tray::QUIT_MESSAGE),
            DrainAction::QuitStop
        );
        for msg in [
            crate::tray::QUERY_END_SESSION_MESSAGE,
            crate::tray::END_SESSION_MESSAGE,
            WM_TIMER,
            0,
        ] {
            assert_eq!(classify_drain_message(msg), DrainAction::Dispatch, "{msg}");
        }
    }

    #[test]
    fn bounded_drain_reports_stop_at_quit_on_own_thread_queue() {
        let _latch_guard = crate::ffi::tray::TERMINAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Dedicated thread owns its queue: PostQuitMessage lands only
        // there (no window, no desktop message, no other thread). The
        // bounded drain must report stop (old behavior dispatched the
        // quit silently and reported false) and latch the quit reason.
        crate::ffi::tray::reset_terminal_stop_for_test();
        let outcome = std::thread::spawn(|| {
            prime_thread_queue();
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            }
            let stopped = drain_messages_bounded(&|| false, 64);
            let reason = crate::ffi::tray::terminal_stop_reason();
            (stopped, reason)
        })
        .join()
        .expect("drain probe thread");
        assert!(outcome.0, "quit must stop the bounded drain");
        assert_eq!(outcome.1, Some(crate::tray::TerminalStopReason::Quit));
        crate::ffi::tray::reset_terminal_stop_for_test();
    }
}
