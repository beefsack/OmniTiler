//! Low-level hook ownership (`WH_KEYBOARD_LL`).
//!
//! The `extern "system"` trampolines live here and nowhere else.
//! Each trampoline copies the OS payload into a safe event struct, then
//! invokes the installing thread's policy callback with plain values only
//! (never a raw pointer, never a validity obligation on the safe caller).
//! The callback verdict selects consume (`1`) or pass-through via
//! `CallNextHookEx` with the original parameters, exactly like the previous
//! inline callbacks. A panicking policy fails open to pass-through instead
//! of unwinding across the `extern` edge. Hook handles are thread-confined
//! owners (`!Send`/`!Sync` structurally, no custom impls); uninstall is
//! explicit and reports honestly, mirroring the previous retry semantics.
//! Test drives synthesize scalar inputs through the real trampolines (no
//! arbitrary pointer injection surface).
//!
//! Mouse pointer activity and focus-follows-cursor wakes do not cross this
//! boundary: both ride the Raw Input side thread in [`super::raw_input`],
//! where no mouse low-level hook is installed.

use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::snapkey::{CallbackDurationAgg, CallbackDurationSummary};

use windows_sys::Win32::Foundation::{HMODULE, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, HHOOK, HOOKPROC, KBDLLHOOKSTRUCT, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_KEYBOARD_LL,
};

/// One copied low-level keyboard event: plain values only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u32,
    pub scan: u32,
    pub flags: u32,
    pub time: u32,
    pub extra: u64,
}

/// Policy verdict for one hook event: swallow it (`Consume`, returns `1`
/// with no further delivery) or pass it down the hook chain (`Pass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookVerdict {
    Consume,
    Pass,
}

/// Thread-local policy for one keyboard hook: installed by the owner before
/// the hook, cleared with it. Thread-local (not process-global) so each
/// hook thread keeps its own classifier and test threads stay isolated.
type KeyPolicy = fn(KeyEvent) -> HookVerdict;

thread_local! {
    static SNAPKEY_SINK: RefCell<Option<KeyPolicy>> = const { RefCell::new(None) };
}

/// Install the snapkey classifier as this thread's keyboard policy. Called
/// by the owner before installing the hook (no native effects).
pub fn set_snapkey_sink(sink: KeyPolicy) {
    SNAPKEY_SINK.with(|s| *s.borrow_mut() = Some(sink));
}

/// Clear this thread's snapkey policy (after uninstall or failed install).
pub fn clear_snapkey_sink() {
    SNAPKEY_SINK.with(|s| *s.borrow_mut() = None);
}

// Trace-gated keyless timing for this thread's trampoline (see
// `snapkey_trampoline`). One `Cell` flag read at entry; no borrow is
// ever held across the policy or `CallNextHookEx`, so mask-`SendInput`
// reentry on this thread records cleanly in nested invocations.
thread_local! {
    static KEYLESS_TIMING_ENABLED: Cell<bool> = const { Cell::new(false) };
    static KEYLESS_TIMING: RefCell<CallbackDurationAgg> =
        const { RefCell::new(CallbackDurationAgg::new()) };
}

/// Owner switch for keyless trampoline timing, published beside the
/// policy diag switch from `snap.trace`. Off means the trampoline takes
/// no clock read at all.
pub fn set_keyless_timing_enabled(enabled: bool) {
    KEYLESS_TIMING_ENABLED.with(|f| f.set(enabled));
}

/// Reset the keyless aggregate and disable sampling (fresh hook
/// lifetime at install / test-state setup).
pub fn reset_keyless_timing() {
    KEYLESS_TIMING_ENABLED.with(|f| f.set(false));
    KEYLESS_TIMING.with(|a| *a.borrow_mut() = CallbackDurationAgg::new());
}

/// Cumulative keyless summary for this thread: count, p99/max ceiling
/// microseconds, saturation drops over EVERY trampoline invocation
/// sampled while enabled. Read-only brief borrow, called off-callback.
#[must_use]
pub fn callback_duration_summary() -> CallbackDurationSummary {
    KEYLESS_TIMING.with(|a| a.borrow().summary())
}

/// Ceiling microseconds for the hard gate: any nonzero sub-microsecond
/// remainder rounds up, so a reported bound never understates elapsed.
fn ceiling_us(elapsed: Duration) -> u32 {
    elapsed
        .as_nanos()
        .saturating_add(999)
        .checked_div(1000)
        .map(|us| us.min(u128::from(u32::MAX)) as u32)
        .unwrap_or(u32::MAX)
}

fn call_next(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn drive_key(sink: Option<KeyPolicy>, event: KeyEvent) -> Option<HookVerdict> {
    let sink = sink?;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(event))).ok()
}

/// The hook procedure itself. One trace-gated stamp at entry, one
/// keyless record at return: EVERY invocation counts — non-`HC_ACTION`
/// early forwarding, no-sink fail-open, panic-caught policy, consumed,
/// and passthrough alike. The measured elapsed is the honest
/// callback-return latency: trampoline copy + policy (including any
/// mask `SendInput` reentry the policy performs) + `CallNextHookEx`
/// for passthrough, i.e. it includes downstream hook-chain time below
/// ours. That downstream contribution is not our classifier's work and
/// is unobservable separately here; the policy's per-entry
/// `duration_us` remains the local-only attribution. No aggregate
/// borrow is held across the inner call, so downstream/reentrant
/// invocations on this thread record independently.
unsafe extern "system" fn snapkey_trampoline(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let started = KEYLESS_TIMING_ENABLED.with(|f| f.get()).then(Instant::now);
    let result = unsafe { snapkey_trampoline_inner(code, wparam, lparam) };
    if let Some(t0) = started {
        let us = ceiling_us(t0.elapsed());
        KEYLESS_TIMING.with(|a| a.borrow_mut().record(us));
    }
    result
}

unsafe fn snapkey_trampoline_inner(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code as u32 != HC_ACTION {
        return call_next(code, wparam, lparam);
    }
    // Single-copy of the stable `KBDLLHOOKSTRUCT` ABI: the release/down
    // point rides the event itself, so no later re-read can tear it.
    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
    let event = KeyEvent {
        vk: kb.vkCode,
        scan: kb.scanCode,
        flags: kb.flags,
        time: kb.time,
        extra: kb.dwExtraInfo as u64,
    };
    // The borrow ends before the policy runs, so a reentrant delivery
    // (the mask `SendInput` pair below the policy) never re-borrows.
    let sink = SNAPKEY_SINK.with(|s| *s.borrow());
    match drive_key(sink, event) {
        Some(HookVerdict::Consume) => 1,
        _ => call_next(code, wparam, lparam),
    }
}

fn install_ll(id: i32, proc: HOOKPROC) -> Option<HHOOK> {
    let hmod: HMODULE = unsafe { GetModuleHandleW(std::ptr::null()) };
    let hook = unsafe { SetWindowsHookExW(id, proc, hmod, 0) };
    if hook.is_null() { None } else { Some(hook) }
}

fn uninstall_ll(raw: HHOOK) -> bool {
    unsafe { UnhookWindowsHookEx(raw) != 0 }
}

/// Installed snapkey keyboard hook; confined to the installing thread.
/// Explicit [`uninstall_snapkey_hook`] releases it (process exit releases
/// it in any case, but success is never fabricated).
pub struct SnapKeyHook {
    raw: HHOOK,
    _confine: PhantomData<Rc<()>>,
}

/// Install the snapkey low-level keyboard hook on the calling thread; the
/// caller must pump messages so the callback runs. `None` when the API
/// refuses it (the caller degrades, as before).
pub fn install_snapkey_hook() -> Option<SnapKeyHook> {
    install_ll(WH_KEYBOARD_LL, Some(snapkey_trampoline)).map(|raw| SnapKeyHook {
        raw,
        _confine: PhantomData,
    })
}

/// Release the snapkey hook. State mutates only on success: a failed
/// unhook returns `false` with the handle retained for a creator-side
/// retry.
pub fn uninstall_snapkey_hook(hook: &mut SnapKeyHook) -> bool {
    if !uninstall_ll(hook.raw) {
        return false;
    }
    hook.raw = std::ptr::null_mut();
    true
}

/// Outcome of [`rebind_snapkey_hook`]. `Live` means a fresh hook is
/// installed in the handle. `Absent` means the carried handle was
/// already gone (`ERROR_INVALID_HOOK_HANDLE`: the OS silently evicted
/// it, so unhooking is a no-op) and a fresh install follows through
/// the normal install path — no duplicate install is owed. `Retained`
/// means the unhook failed for a real reason while the hook may still
/// be live: the handle is kept (never dropped, never double-installed)
/// and the caller retries the rebind itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebindOutcome {
    Live,
    Absent,
    Retained,
}

/// Rebind the snapkey hook in place on the installing (pump) thread:
/// unhook the carried handle, then install a fresh one through the same
/// trampoline. Landmark recovery (power resume, session unlock/connect,
/// desktop switch — see `crate::tray::LandmarkKind`) calls this because
/// Windows sends no explicit notification when a low-level keyboard
/// hook is silently evicted on an unchanged session (the
/// `LowLevelHooksTimeout` removes it without telling the process), the
/// secure desktop may have replaced the interactive one, or the carried
/// handle may be stale after a discontinuity. The poll alternative is
/// rejected — no timer, probe, or per-key test is added anywhere.
/// Semantics mirror install/uninstall with one special case: a failed
/// unhook whose last error is `ERROR_INVALID_HOOK_HANDLE` (1404)
/// means the OS already removed the hook (silent eviction) — the
/// carried handle is already absent, so it reads [`RebindOutcome::Absent`]
/// and the caller installs fresh through the normal path. Any other
/// unhook failure reads [`RebindOutcome::Retained`] with the handle
/// kept for a creator-side rebind retry (dropping it here would risk a
/// duplicate install beside a still-live hook). A successful unhook
/// followed by a failed install nulls the handle and reads
/// [`RebindOutcome::Absent`] (the caller drops it and the install-retry
/// path installs fresh). The keyless callback histogram is deliberately
/// NOT reset: it stays the cross-landmark headroom evidence.
pub fn rebind_snapkey_hook(hook: &mut SnapKeyHook) -> RebindOutcome {
    if hook.raw.is_null() {
        return RebindOutcome::Absent;
    }
    if !uninstall_ll(hook.raw) {
        // `GetLastError` immediately after the failed call: invalid
        // handle is the silent-eviction signature (already absent);
        // every other failure retains the handle for retry.
        let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        if err == windows_sys::Win32::Foundation::ERROR_INVALID_HOOK_HANDLE {
            hook.raw = std::ptr::null_mut();
            return RebindOutcome::Absent;
        }
        return RebindOutcome::Retained;
    }
    hook.raw = std::ptr::null_mut();
    match install_ll(WH_KEYBOARD_LL, Some(snapkey_trampoline)) {
        Some(raw) => {
            hook.raw = raw;
            RebindOutcome::Live
        }
        None => RebindOutcome::Absent,
    }
}

/// Test-only keyboard drive (no hooks, no native input calls): feeds one
/// fabricated low-level key event through the real trampoline, so the
/// single-copy plus verdict mapping runs exactly as in production. Safe
/// inputs only (see the policy wrappers for the `SendInput` restriction);
/// the fabricated struct lives on the stack for the synchronous call.
#[cfg(test)]
pub fn drive_snapkey(vk: u32, scan: u32, flags: u32, extra: u64) -> LRESULT {
    let kb = KBDLLHOOKSTRUCT {
        vkCode: vk,
        scanCode: scan,
        flags,
        time: 0,
        dwExtraInfo: extra as usize,
    };
    unsafe { snapkey_trampoline(HC_ACTION as i32, 0, &kb as *const KBDLLHOOKSTRUCT as isize) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consume_key(_: KeyEvent) -> HookVerdict {
        HookVerdict::Consume
    }

    fn pass_key(_: KeyEvent) -> HookVerdict {
        HookVerdict::Pass
    }

    #[test]
    fn keyboard_verdict_maps_consume_to_one_and_pass_to_chain() {
        // No hooks installed: consume returns `1` with no chain call, and
        // pass-through reaches the (empty) chain instead of consuming.
        set_snapkey_sink(consume_key);
        assert_eq!(drive_snapkey(0x41, 0, 0, 0), 1);
        set_snapkey_sink(pass_key);
        assert_ne!(drive_snapkey(0x41, 0, 0, 0), 1);
        clear_snapkey_sink();
        // No sink: fail-open pass-through, never consume.
        assert_ne!(drive_snapkey(0x41, 0, 0, 0), 1);
    }

    #[test]
    fn ceiling_us_rounds_any_remainder_up() {
        assert_eq!(ceiling_us(Duration::ZERO), 0);
        assert_eq!(ceiling_us(Duration::from_nanos(1)), 1);
        assert_eq!(ceiling_us(Duration::from_nanos(1000)), 1);
        assert_eq!(ceiling_us(Duration::from_nanos(1001)), 2);
        assert_eq!(ceiling_us(Duration::from_micros(42)), 42);
    }

    #[test]
    fn keyless_timing_covers_every_trampoline_invocation() {
        // Real trampoline (via the test drive + direct non-action call):
        // trace off samples nothing; trace on counts consumed,
        // passthrough, no-sink fail-open, and non-`HC_ACTION` early
        // forwarding exactly once each, verdicts unchanged.
        reset_keyless_timing();
        set_snapkey_sink(consume_key);
        assert_eq!(drive_snapkey(0x41, 0, 0, 0), 1);
        assert_eq!(callback_duration_summary().count, 0);

        set_keyless_timing_enabled(true);
        // Consumed HC_ACTION.
        assert_eq!(drive_snapkey(0x41, 0, 0, 0), 1);
        // Passthrough HC_ACTION reaches the chain.
        set_snapkey_sink(pass_key);
        assert_ne!(drive_snapkey(0x20, 0, 0, 0), 1);
        // No sink: fail-open passthrough, still an invocation.
        clear_snapkey_sink();
        assert_ne!(drive_snapkey(0x57, 0, 0, 0), 1);
        // Non-HC_ACTION early forwarding under a consuming policy.
        set_snapkey_sink(consume_key);
        let kb = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0,
            flags: 0,
            time: 0,
            dwExtraInfo: 0,
        };
        let verdict = unsafe { snapkey_trampoline(1, 0, &kb as *const KBDLLHOOKSTRUCT as isize) };
        assert_ne!(verdict, 1);

        let summary = callback_duration_summary();
        assert_eq!(summary.count, 4);
        assert_eq!(summary.saturated, 0);
        assert!(summary.p99_us <= summary.max_us);

        set_keyless_timing_enabled(false);
        assert_eq!(drive_snapkey(0x41, 0, 0, 0), 1);
        assert_eq!(callback_duration_summary().count, 4);
        clear_snapkey_sink();
        reset_keyless_timing();
    }

    #[test]
    fn non_action_codes_pass_without_policy() {
        // A consuming policy never runs for non-`HC_ACTION` codes: the
        // trampoline passes through before copying any payload.
        set_snapkey_sink(consume_key);
        let kb = KBDLLHOOKSTRUCT {
            vkCode: 0x41,
            scanCode: 0,
            flags: 0,
            time: 0,
            dwExtraInfo: 0,
        };
        let verdict = unsafe { snapkey_trampoline(1, 0, &kb as *const KBDLLHOOKSTRUCT as isize) };
        assert_ne!(verdict, 1);
        clear_snapkey_sink();
    }
}
