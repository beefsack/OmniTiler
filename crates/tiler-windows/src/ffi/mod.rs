#![allow(unsafe_code)]
//! Windows-only native boundary for `tiler-windows`.
//!
//! Sole `unsafe` owner in this crate: every Win32 call, raw-pointer use,
//! buffer lifetime, and `extern "system"` callback lives in this directory.
//! Safe callers elsewhere pass numeric window ids (`u64`, as the existing
//! model does), plain values, boring borrows, and shared safe data types
//! (never re-buffered across the boundary) - never arbitrary buffer/state
//! pointers, and never validity obligations. Buffers are allocated here,
//! callback contexts are owned here, and fallible reads fail closed
//! (`None`/`false`/zero) instead of guessing. Owned windows are opaque
//! thread-confined values (`!Send`/`!Sync` structurally, destroyed by
//! `Drop`); window-procedure state access is validated against live
//! registration, never trusted from caller input.
//!
//! Responsibility split (each file owns its protocol only, no policy):
//!
//! - [`autostart`]: raw HKCU Run-key reads plus recheck-then-write
//!   operations for the one owned autostart value (non-atomic; no
//!   policy classification).
//! - [`named_mutex`]: per-user/per-session named-mutex reservation
//!   (Settings singleton pattern generalized; atomic kernel-namespace
//!   acquisition, released by the OS on holder death).
//! - [`pipe`]: daemon-control named pipes: owner-only server instances,
//!   overlapped stoppable I/O, connected-peer identity.
//! - [`console`]: parent-console attachment for GUI-subsystem CLI
//!   invocations (redirected standard handles untouched).
//! - [`window`]: window predicates, foreground, styles, geometry, props,
//!   class names, DWM reads, hit-testing, minmax queries.
//! - [`enumeration`]: top-level/child window and monitor enumeration with
//!   callback contexts owned here.
//! - [`hooks`]: WinEvent hook install/uninstall plus the single `extern`
//!   trampoline forwarding to a safe caller-supplied sink.
//! - [`llhook`]: low-level keyboard hook ownership: hook trampolines copy OS
//!   payloads into safe event structs, then invoke the installing thread's
//!   policy callback (consume or pass). No mouse hook exists.
//! - [`sysparam`]: session-only system-parameter reads/writes.
//! - [`pump`]: thread message drain, the alertable outer wait, and the
//!   timer-driven message-loop step.
//! - [`input`]: cursor position, async key state, tick count, key-pair
//!   sends.
//! - [`raw_input`]: one dedicated Raw Input side thread: the Q2 pointer
//!   activity witness (device or injected; the adapter's own SetCursorPos
//!   excluded) and focus-follows-cursor motion wakes with live hit-test
//!   sampling. Owns its message-only window and registration.
//! - [`dpi`]: DPI awareness and system metrics.
//! - [`process`]: process/token/query primitives backing `native.rs`.
//! - [`shell`]: shell launch verbs.
//! - [`sync`]: auto-reset event creation/signalling/probing.
//! - [`fs`]: directory-change notification watches plus atomic file moves.
//! - `test_window`: message-only and owned overlapped test windows
//!   (`cfg(test)` only; no test constructor in production).
//! - [`overlay`]: owned layered-overlay carrier (active border, group
//!   underlay, drop preview): class registration, the accent-version window
//!   procedure, DIB presentation with caller painters, and placement.
//! - [`pager`]: owned per-output taskbar pager overlays: class, window
//!   procedure, GDI paint, per-window frames, click delivery, taskbar
//!   probes, and calibration flags.
//! - [`icons`]: icon-handle ownership plus worker-rendered pixel buffers.

pub mod accent;
pub mod autostart;
pub mod console;
pub(crate) mod diagnostics;
pub mod display_identity;
pub mod dpi;
pub mod enumeration;
pub mod fs;
pub mod gaming;
pub mod hooks;
pub mod icons;
pub mod input;
pub mod llhook;
pub mod named_mutex;
pub mod overlay;
pub mod pager;
pub mod pipe;
pub mod process;
pub mod pump;
pub mod raw_input;
pub mod settings_controls;
pub mod settings_dialog;
pub mod settings_window;
pub mod shell;
pub mod sync;
pub mod sysparam;
#[cfg(test)]
pub mod test_window;
pub mod tray;
pub mod window;

pub use accent::{AccentStage, OwnerAccentSource, accent_version};
pub use autostart::{RawRunValue, RawWriteOutcome, read_run_value, recheck_and_write_run_value};
pub use display_identity::monitor_identities;
pub(crate) use dpi::with_pm_v2;
pub use dpi::{set_process_pm_v2, system_metric, system_metric_for_dpi, thread_pm_v2_active};
pub use enumeration::{
    MonitorInfo, enumerate_child_windows, enumerate_monitors, enumerate_windows,
    monitor_full_for_window,
};
pub use fs::{
    ChangeNotification, move_file_no_replace, move_file_replace, rearm_watch, watch_directory,
    watch_raw_handle, watch_signaled,
};
pub use hooks::{
    LocationPump, VisibilityPump, WinEvent, WinEventHook, WinEventSink, install_taskbar_hook,
    install_win_event_hook, install_win_event_hook_for_pid, set_win_event_sink,
    take_taskbar_events,
};
pub use icons::{AppIcon, IconPixels, class_icon, exe_icon, message_icon, render_icon};
pub use input::{
    KeyPairSend, async_key_down, cursor_pos, ensure_recorder_wake, foreground_layout,
    pack_mouse_lparam, recorder_wake_handle, send_key_pair, set_cursor_pos, signal_recorder_wake,
    tick_count, translate_key_base_char, wait_recorder_wake,
};
#[cfg(test)]
pub use input::{
    test_clear_input_fakes, test_set_async_levels, test_set_foreground_layout, test_set_translate,
    test_translate_args, test_translate_observed_zero_state,
};
#[cfg(test)]
pub use llhook::drive_snapkey;
pub use llhook::{
    HookVerdict, KeyEvent, RebindOutcome, SnapKeyHook, callback_duration_summary,
    clear_snapkey_sink, install_snapkey_hook, rebind_snapkey_hook, reset_keyless_timing,
    set_keyless_timing_enabled, set_snapkey_sink, uninstall_snapkey_hook,
};
pub use overlay::{
    OverlayClass, create_overlay_window, destroy_overlay, hide_overlay, overlay_alive, place_above,
    place_below, present_layered, present_preview,
};
pub use pager::{
    IconBlit, MiniSlot, PAGER_WINDOW_CLASS, PagerCalibrationSink, PagerCellFrame, PagerClick,
    PagerClickSink, PagerFrame, PagerWindow, TaskbarProbe,
    autohide_from_state as pager_autohide_from_state, discover_secondary_taskbars,
    ensure_pager_class, note_taskbar_rediscover as note_pager_taskbar_rediscover,
    primary_taskbar_pid, query_appbar_state, read_primary_taskbar as read_primary_taskbar_probe,
    register_taskbar_message, take_rediscover as take_pager_rediscover,
    take_stale_hide as take_pager_stale_hide,
};
pub use pipe::{
    PipeConnect, PipeHandle, PipeRead, PipeSecurity, PipeStop, PipeWrite, connect_pipe_client,
    create_server_instance, wait_for_pipe,
};
pub use process::{
    OwnOpenError, OwnProcessHandle, ProcError, ProcessHandle, creation_key_of, current_image_path,
    current_process_id, image_path_of, integrity_rid_current, integrity_rid_of, local_app_data_dir,
    open_own_lifecycle, open_process_query, process_liveness, session_of_pid, user_sid_current,
    user_sid_of, wait_for_child_exit, windows_directory,
};
pub use pump::{
    MsgWaitOutcome, TimerMessage, drain_messages, drain_messages_bounded, msg_wait, msg_wait_raw,
};
pub use pump::{kill_thread_timer, prime_thread_queue, set_thread_timer, wait_timer_message};
#[cfg(test)]
pub(crate) use pump::{post_test_thread_marker, take_test_thread_marker};
pub use raw_input::{RawPointerDiag, RawPointerService, pointer_activity};
pub use settings_dialog::{DiscardEnd, PreviewEnd, ask_discard, ask_preview, show_info};
pub use shell::open_url;
pub use sync::{
    create_auto_reset_event, event_signaled, signal_event, wait_event, wait_event_timeout,
};
pub use sysparam::{get_win_arranging, set_win_arranging_session};
#[cfg(test)]
pub use test_window::TestWindow;
pub use tray::{
    FIRST_RUN_WINDOW_CLASS, FirstRunOutcome, TrayWindow, first_run_dialog as ffi_first_run_dialog,
    remove_stale_icon as ffi_remove_stale_icon,
};
pub use window::{
    GuiThreadFocus, MinmaxQuery, PositionAfter, class_name, cloaked, current_thread_id,
    desktop_window, dpi_for_window, extended_frame_bounds, foreground_window, get_prop,
    gui_thread_focus, hit_test_at, is_iconic, is_visible, is_window, is_zoomed, move_size_active,
    owner_of, parent_of, post_close, query_minmax, reapply_frame, remove_prop, root_of,
    seed_minmax_info, set_foreground_window, set_prop, set_topmost, set_window_placement,
    set_window_pos, set_window_pos_after, set_window_pos_detailed, set_window_style,
    set_window_text, shell_window, show_window, show_window_async, take_prop, try_class_name,
    window_at_point, window_exstyle, window_exstyle_checked, window_pid, window_placement,
    window_rect, window_style, window_style_checked, window_thread_id,
};

fn hwnd_of(hwnd: u64) -> windows_sys::Win32::Foundation::HWND {
    hwnd as isize as windows_sys::Win32::Foundation::HWND
}

#[cfg(test)]
mod tests {
    use super::pack_mouse_lparam;

    #[test]
    fn mouse_lparam_packs_low_x_high_y_with_truncation() {
        // MAKELPARAM packing: low word x, high word y; narrowing is the
        // packing, so values outside `u16` truncate deterministically.
        assert_eq!(
            pack_mouse_lparam(0x1122_3344, 0x5566_7788) as u32,
            0x7788_3344
        );
        assert_eq!(pack_mouse_lparam(-1, -2) as u32, 0xFFFE_FFFF);
        assert_eq!(pack_mouse_lparam(100, 200) as u32, (200 << 16) | 100);
    }
}
