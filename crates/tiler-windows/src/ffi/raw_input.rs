//! Raw Input pointer source: one dedicated side thread for focus-follows-
//! cursor wakes, transient drag wakes, and the cursor-warp
//! pointer-activity witness (Q2).
//!
//! The thread owns one message-only window and one `RegisterRawInputDevices`
//! registration (usage page `0x01`, usage `0x02`, `RIDEV_INPUTSINK`). It
//! registers only while `cursorWarp` or `focusFollowsCursor` is enabled, a
//! scoped managed drag gesture is open, and fullscreen suspension is
//! inactive, and applies `RIDEV_REMOVE` on every disable, suspend, and
//! shutdown. The owner thread never pumps `WM_INPUT` and never installs a
//! low-level mouse hook.
//!
//! Independent jobs share the delivered records:
//!
//! - Q2 witness: every accepted mouse record advances one cumulative
//!   generation, including records that never cause a focus wake (buttons,
//!   wheel). The adapter's own `SetCursorPos` produces no Raw Input, while
//!   injected input (`SendInput`) may; Windows Raw Input carries no
//!   physical-versus-injected origin bit, so injected motion is
//!   conservatively treated as user activity. The witness is published only
//!   after a successful registration for the current arm: `None` while
//!   inactive, suspended, stopped, failed, or awaiting re-registration. A
//!   successful (re)arm advances the generation so a `pointerBaseline`
//!   captured before the arm can never alias a reused value.
//! - Focus-follows-cursor wake: delivered raw motion drains the queued
//!   `WM_INPUT` records into one coalesced sample, then probes the cursor at
//!   most once per ~4 ms (the bound caps `WindowFromPoint` + `GetAncestor` +
//!   `GetForegroundWindow` under 1000-8000 Hz mice). A trailing deadline
//!   drives one final probe when motion stops inside the window through the
//!   side thread's wait timeout (ceil ms from a monotonic deadline), or
//!   right after a bounded batch when sustained queued messages keep the
//!   native wait from ever reporting a timeout; no timer exists, periodic
//!   or otherwise. The wake
//!   decision compares the exact user root
//!   (`GetAncestor(WindowFromPoint(pt), GA_ROOT)`) with the foreground
//!   window: wake on a root crossing (including departure), and once on
//!   motion while the hovered root is not focused; reset that latch whenever
//!   either value changes or the owner foreground epoch advances (the owner
//!   thread's hook bumps it per delivered change, deduped by HWND, so a
//!   B-accepted-then-refocused-to-A round trip still wakes once while a
//!   refused focus publishes nothing and the latch holds). Probes sample
//!   the epoch before the native foreground read. Core remains the sole
//!   owner of focus policy and resolves the hovered window live on its own
//!   turn.
//!
//! The owner receives at most one pending notification at a time through a
//! dedicated auto-reset event (never the input/render wakes); every full
//! turn takes it, even when another edge already woke that turn, so the
//! pending bit cannot strand later motion. Q2 publication never signals
//! that event.
//! The side thread drains messages in bounded batches and applies mode
//! changes before dispatching queued `WM_INPUT`, so continuous input cannot
//! starve control or the coalescing deadline.

use std::os::windows::io::{AsRawHandle, OwnedHandle, RawHandle};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WAIT_OBJECT_0, WAIT_TIMEOUT,
    WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, MOUSE_MOVE_ABSOLUTE, RAWINPUTDEVICE, RAWINPUTHEADER, RAWMOUSE, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG,
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    RegisterClassW, TranslateMessage, WM_INPUT, WNDCLASSW,
};

/// Mouse usage page / id per the HID usage tables.
const MOUSE_USAGE_PAGE: u16 = 0x01;
const MOUSE_USAGE: u16 = 0x02;

/// Upper bound for one raw input record. `RAWINPUT` for a mouse is well
/// under this; anything larger is rejected rather than truncated.
const RAW_BUFFER_BYTES: usize = 128;

/// One leading/trailing coalesce window. The bound exists to cap the
/// `WindowFromPoint` + `GetAncestor` + `GetForegroundWindow` probe cost under
/// 1000-8000 Hz mice while still delivering one trailing probe after motion
/// stops. The side thread waits with a `MsgWaitForMultipleObjectsEx` timeout
/// computed from the pending monotonic deadline (ceil ms), never a timer:
/// `SetTimer` clamps below `USER_TIMER_MINIMUM` (10 ms), which cannot satisfy
/// this bound.
const COALESCE: Duration = Duration::from_millis(4);

/// Bounded message/record batches: control mode changes are checked between
/// batches, so a continuous input stream can never starve them.
const MAX_MESSAGES_PER_WAKE: usize = 16;
const MAX_STALE_RECORDS: usize = 4096;

const RAW_POINTER_CLASS: &str = "OmniTiler.RawPointerSource";

const DIAG_REGISTER: u8 = 1;
const DIAG_REMOVE: u8 = 2;
const DIAG_WINDOW: u8 = 3;
const DIAG_PUMP: u8 = 4;

/// One bounded side-thread outcome for the owner trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawPointerDiag {
    pub op: &'static str,
    pub ok: bool,
}

/// Shared mode, witness, and notification state. Every field is an atomic:
/// the owner thread writes the desired mode, the side thread applies it and
/// publishes the generation, and the owner reads the witness.
struct Shared {
    ffc: AtomicBool,
    warp: AtomicBool,
    /// Packed transient drag state: `(gesture_id << 1) | pending_bit`, with
    /// `0` meaning no drag demand. Identity and pending share one atomic
    /// so a claim CAS can only succeed from the exact current demand
    /// snapshot: retiring or rearming writes a new packed value and every
    /// stale producer CAS fails instead of publishing into the new demand.
    drag_state: AtomicU64,
    suspended: AtomicBool,
    /// Advances only on focus-follows-cursor/warp/suspension changes; the
    /// side thread applies an epoch exactly once. Drag-only toggles never
    /// advance it, so they cannot reset FFC filter/coalescer state.
    epoch: AtomicU64,
    /// Advances on every drag-demand identity change (arm, retire, or
    /// supersede); applied separately from `epoch`.
    drag_epoch: AtomicU64,
    /// Advances only on a disabled -> enabled transition ("arm"). A witness
    /// is readable only when the side thread registered for this arm.
    arm: AtomicU64,
    valid_arm: AtomicU64,
    generation: AtomicU64,
    pending: AtomicBool,
    stop: AtomicBool,
    dead: AtomicBool,
    release_pending: AtomicBool,
    diag_seq: AtomicU64,
    diag_op: AtomicU8,
    diag_ok: AtomicBool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            ffc: AtomicBool::new(false),
            warp: AtomicBool::new(false),
            drag_state: AtomicU64::new(0),
            suspended: AtomicBool::new(false),
            epoch: AtomicU64::new(0),
            drag_epoch: AtomicU64::new(0),
            arm: AtomicU64::new(0),
            valid_arm: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            pending: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            release_pending: AtomicBool::new(false),
            diag_seq: AtomicU64::new(0),
            diag_op: AtomicU8::new(0),
            diag_ok: AtomicBool::new(true),
        }
    }
}

impl Shared {
    /// Witness publication stays gated on the pre-drag modes: drag demand
    /// registers the source without publishing a pointer-activity witness.
    fn witness_enabled(&self) -> bool {
        !self.suspended.load(Ordering::Acquire)
            && (self.ffc.load(Ordering::Acquire) || self.warp.load(Ordering::Acquire))
    }

    /// Current drag demand identity (`0` = none).
    fn drag_gid(&self) -> u64 {
        self.drag_state.load(Ordering::Acquire) >> 1
    }

    /// Registration demand: focus-follows-cursor, cursor-warp, or transient
    /// drag, always gated by suspension.
    fn registration_enabled(&self) -> bool {
        !self.suspended.load(Ordering::Acquire)
            && (self.ffc.load(Ordering::Acquire)
                || self.warp.load(Ordering::Acquire)
                || self.drag_gid() != 0)
    }

    fn ffc_active(&self) -> bool {
        !self.suspended.load(Ordering::Acquire) && self.ffc.load(Ordering::Acquire)
    }

    /// Readable generation, `None` unless the current arm is registered and
    /// the source is live, witness-enabled, and not stopped. A failed
    /// release or a dead thread can never leave a stale readable value.
    fn witness(&self) -> Option<u64> {
        if self.stop.load(Ordering::Acquire) || self.dead.load(Ordering::Acquire) {
            return None;
        }
        if !self.witness_enabled() {
            return None;
        }
        let arm = self.arm.load(Ordering::Acquire);
        if arm == 0 || self.valid_arm.load(Ordering::Acquire) != arm {
            return None;
        }
        Some(self.generation.load(Ordering::Acquire))
    }

    /// Whether the side thread holds a successful registration for the
    /// current arm (drag-only registration counts even though it never
    /// publishes the witness).
    fn registered_for_current_arm(&self) -> bool {
        if self.stop.load(Ordering::Acquire) || self.dead.load(Ordering::Acquire) {
            return false;
        }
        if !self.registration_enabled() {
            return false;
        }
        let arm = self.arm.load(Ordering::Acquire);
        arm != 0 && self.valid_arm.load(Ordering::Acquire) == arm
    }

    /// Apply one desired mode. Returns whether anything changed. The owner
    /// writes flags and the packed drag state, clears owed notifications,
    /// then the arm, then the epochs, then signals the side thread; the
    /// side reads the epochs, the flags, and re-checks them. Both epochs
    /// publish after `arm`, main before drag: a snapshot straddling a
    /// combined transition can classify at worst as main-only (its full
    /// reset runs, then the drag follow-up syncs), never as drag-only
    /// preserving with a required FFC reset outstanding.
    /// A drag-only identity change bumps only `drag_epoch` and rewrites the
    /// packed drag state: the FFC pending bit, the main epoch, and (on the
    /// side thread) the FFC filter/coalescer all survive it untouched.
    /// Re-presenting the same drag identity preserves its pending bit even
    /// across an FFC/warp toggle; suspension clears the pending bit.
    fn set_mode(&self, ffc: bool, warp: bool, drag_gid: u64, suspended: bool) -> bool {
        let old_ffc = self.ffc.swap(ffc, Ordering::SeqCst);
        let old_warp = self.warp.swap(warp, Ordering::SeqCst);
        let old_suspended = self.suspended.swap(suspended, Ordering::SeqCst);
        let old_packed = self.drag_state.load(Ordering::SeqCst);
        let old_gid = old_packed >> 1;
        let main_changed = old_ffc != ffc || old_warp != warp || old_suspended != suspended;
        let drag_changed = old_gid != drag_gid;
        if drag_changed {
            // Arm (`gid << 1`, pending clear), retire (`0`), or supersede
            // (new gid): one store fences every stale producer CAS.
            self.drag_state.store(drag_gid << 1, Ordering::SeqCst);
        } else if suspended && old_packed & 1 == 1 {
            self.clear_drag_pending_for(old_gid);
        }
        if !main_changed && !drag_changed {
            return false;
        }
        let old_enabled = !old_suspended && (old_ffc || old_warp || old_gid != 0);
        let enabled = !suspended && (ffc || warp || drag_gid != 0);
        if main_changed {
            // A notification owed for a prior FFC/warp/suspend mode must
            // not wake the new mode. Drag pending follows its own identity
            // rule above and is never cleared by an FFC-only change.
            self.pending.store(false, Ordering::SeqCst);
        }
        if enabled && !old_enabled {
            self.arm.fetch_add(1, Ordering::SeqCst);
        }
        if main_changed {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        if drag_changed {
            self.drag_epoch.fetch_add(1, Ordering::SeqCst);
        }
        true
    }

    /// Clear the pending bit only while the packed state is still the
    /// exact `(gid, pending)` snapshot a claim CAS produced, leaving the
    /// identity intact for a later claim. A concurrent retire or rearm
    /// has already replaced the packed value, so the attempt ends without
    /// touching the new demand.
    fn clear_drag_pending_for(&self, gid: u64) {
        if gid == 0 {
            return;
        }
        let pending = (gid << 1) | 1;
        let _ = self.drag_state.compare_exchange(
            pending,
            gid << 1,
            Ordering::SeqCst,
            Ordering::Acquire,
        );
    }

    /// Claim the single pending owner notification. The swap keeps at most
    /// one outstanding notification until the owner takes it, and ffc-only
    /// gating means warp-only publication never wakes the owner.
    fn claim_notify(&self) -> bool {
        if !self.ffc_active() {
            return false;
        }
        !self.pending.swap(true, Ordering::AcqRel)
    }

    /// Take the pending notification (called on every owner full turn,
    /// including one another edge already woke). Consuming while
    /// focus-follows-cursor is inactive reports false.
    fn take_notify(&self) -> bool {
        let pending = self.pending.swap(false, Ordering::AcqRel);
        pending && self.ffc_active()
    }

    /// Claim the pending drag notification for the producer's applied
    /// gesture identity. The CAS only succeeds from the exact packed
    /// `(gid, not pending)` snapshot, so a producer for a retired gesture
    /// can never publish into a rearmed demand (identities are never
    /// reused). Returns true only on the false->true pending edge.
    fn claim_drag(&self, gid: u64) -> bool {
        if gid == 0 || self.stop.load(Ordering::Acquire) || self.suspended.load(Ordering::Acquire) {
            return false;
        }
        loop {
            let cur = self.drag_state.load(Ordering::Acquire);
            if cur >> 1 != gid || cur & 1 == 1 {
                return false;
            }
            if self
                .drag_state
                .compare_exchange_weak(cur, cur | 1, Ordering::SeqCst, Ordering::Acquire)
                .is_ok()
            {
                return self.finish_drag_claim(gid);
            }
        }
    }

    /// Revalidate a claim whose CAS just set `gid`'s pending bit. A
    /// retire/rearm that landed after the CAS has already replaced the
    /// packed value, and a suspension/stop flip that landed after the
    /// pre-CAS check must not leave a pending bit a later resume can
    /// resurrect: roll back only this claim's exact packed snapshot,
    /// since a replaced value belongs to the new demand. The `SeqCst`
    /// CAS and suspension load pair with the owner's `SeqCst` suspension
    /// swap and drag-state load so one side must see the other's write.
    fn finish_drag_claim(&self, gid: u64) -> bool {
        if self.drag_gid() == gid
            && !self.suspended.load(Ordering::SeqCst)
            && !self.stop.load(Ordering::SeqCst)
        {
            return true;
        }
        self.clear_drag_pending_for(gid);
        false
    }

    /// Take the pending drag notification (called on every owner full
    /// turn alongside the FFC take, so neither bit strands). Only a
    /// pending bit still bound to the current demand identity counts,
    /// and only that bit is cleared: a CAS failure (racing retire,
    /// rearm, or claim) leaves the new state intact for the next take.
    /// The signaled owner event alone never counts as a drag wake; this
    /// take is the fence.
    fn take_drag_notify(&self) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        let cur = self.drag_state.load(Ordering::Acquire);
        let gid = cur >> 1;
        if gid == 0 || cur & 1 == 0 {
            return false;
        }
        if self.suspended.load(Ordering::Acquire) {
            self.clear_drag_pending_for(gid);
            return false;
        }
        if self
            .drag_state
            .compare_exchange(cur, gid << 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.drag_gid() == gid
            && !self.suspended.load(Ordering::Acquire)
            && !self.stop.load(Ordering::Acquire)
    }

    fn note_registered(&self, arm: u64) {
        // A fresh registration continues the monotonic generation while
        // making every pre-arm baseline strictly older (no alias).
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.valid_arm.store(arm, Ordering::Release);
        self.release_pending.store(false, Ordering::Release);
    }

    fn note_register_failed(&self) {
        self.valid_arm.store(0, Ordering::Release);
    }

    fn note_removed(&self) {
        self.valid_arm.store(0, Ordering::Release);
        self.release_pending.store(false, Ordering::Release);
    }

    fn note_remove_failed(&self) {
        // The OS may still own the registration: hide the witness and keep
        // retrying rather than assuming the release happened.
        self.valid_arm.store(0, Ordering::Release);
        self.release_pending.store(true, Ordering::Release);
    }

    fn note_inactive(&self) {
        self.valid_arm.store(0, Ordering::Release);
    }

    fn count_record(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    fn note_diag(&self, op: u8, ok: bool) {
        self.diag_op.store(op, Ordering::Release);
        self.diag_ok.store(ok, Ordering::Release);
        self.diag_seq.fetch_add(1, Ordering::AcqRel);
    }
}

fn diag_op_name(op: u8) -> &'static str {
    match op {
        DIAG_REGISTER => "register",
        DIAG_REMOVE => "remove",
        DIAG_WINDOW => "window",
        DIAG_PUMP => "pump",
        _ => "unknown",
    }
}

/// Production singleton registration for [`pointer_activity`].
static ACTIVE: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

fn active_guard() -> std::sync::MutexGuard<'static, Option<Arc<Shared>>> {
    ACTIVE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Cumulative Raw Input pointer generation (device or injected), `None` when
/// no live registration backs the current arm. Exactly one successful mouse
/// read advances it.
pub fn pointer_activity() -> Option<u64> {
    active_guard().as_ref().and_then(|shared| shared.witness())
}

/// Owner foreground epoch: bumped (Release) signal-free by the owner
/// thread's deduped foreground-hook delivery; loaded (Acquire) by probes
/// before the native foreground read.
static FG_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_foreground_change() {
    FG_SEQ.fetch_add(1, Ordering::Release);
}

/// One dedicated Raw Input side thread plus its shared witness and wake
/// state. [`start`](Self::start) is the production entry point; `Drop` stops
/// and joins the thread. Only one service may be live per process, mirroring
/// the per-process raw-input usage registration.
pub struct RawPointerService {
    shared: Arc<Shared>,
    control: Arc<OwnedHandle>,
    owner_wake: Arc<OwnedHandle>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl RawPointerService {
    /// Spawn the side thread. `None` when the events cannot be created, a
    /// service is already live, or the thread cannot be spawned; the caller
    /// degrades honestly (no witness, no motion wakes) and may retry later.
    pub fn start() -> Option<Self> {
        let control = Arc::new(crate::ffi::create_auto_reset_event()?);
        let owner_wake = Arc::new(crate::ffi::create_auto_reset_event()?);
        let shared = Arc::new(Shared::default());
        {
            let mut active = active_guard();
            if active.is_some() {
                return None;
            }
            *active = Some(Arc::clone(&shared));
        }
        let thread_shared = Arc::clone(&shared);
        let thread_control = Arc::clone(&control);
        let thread_owner = Arc::clone(&owner_wake);
        let spawned = std::thread::Builder::new()
            .name("omnitiler-raw-pointer".to_owned())
            .spawn(move || side_thread_main(thread_shared, thread_control, thread_owner));
        match spawned {
            Ok(thread) => Some(Self {
                shared,
                control,
                owner_wake,
                thread: Some(thread),
            }),
            Err(_) => {
                let mut active = active_guard();
                if active
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &shared))
                {
                    *active = None;
                }
                None
            }
        }
    }

    /// Apply the desired mode and wake the side thread. `drag_gid` is the
    /// current transient drag gesture identity (`0` = none); drag-only
    /// changes preserve FFC pending/filter state (see `Shared::set_mode`).
    pub fn set_mode(&self, ffc: bool, warp: bool, drag_gid: u64, suspended: bool) {
        if self.shared.set_mode(ffc, warp, drag_gid, suspended) {
            let _ = crate::ffi::signal_event(&self.control);
        }
    }

    /// Ask the side thread to retry a failed registration or release.
    pub fn kick(&self) {
        let _ = crate::ffi::signal_event(&self.control);
    }

    /// Whether the current arm has a successful registration. Drag-only
    /// registration counts here even though it never publishes the witness.
    pub fn active(&self) -> bool {
        self.shared.registered_for_current_arm()
    }

    /// Whether the side thread failed permanently (window/pump); the caller
    /// stops retrying and keeps tiling degraded.
    pub fn dead(&self) -> bool {
        self.shared.dead.load(Ordering::Acquire)
    }

    /// Whether a `RIDEV_REMOVE` attempt failed and must be retried.
    pub fn needs_release(&self) -> bool {
        self.shared.release_pending.load(Ordering::Acquire)
    }

    /// Take the pending focus-follows-cursor notification, if any.
    pub fn take_notify(&self) -> bool {
        self.shared.take_notify()
    }

    /// Take the pending drag notification, if any.
    pub fn take_drag_notify(&self) -> bool {
        self.shared.take_drag_notify()
    }

    /// The owner notification event for the owner wait.
    pub fn owner_raw(&self) -> RawHandle {
        self.owner_wake.as_raw_handle()
    }

    /// Latest bounded side-thread diagnostic after `since` (sequence), with
    /// its new sequence. Multiple rapid outcomes collapse to the latest.
    pub fn take_diag(&self, since: u64) -> Option<(u64, RawPointerDiag)> {
        let seq = self.shared.diag_seq.load(Ordering::Acquire);
        if seq == since {
            return None;
        }
        Some((
            seq,
            RawPointerDiag {
                op: diag_op_name(self.shared.diag_op.load(Ordering::Acquire)),
                ok: self.shared.diag_ok.load(Ordering::Acquire),
            },
        ))
    }

    /// Stop the side thread, join it, and remove the source from the
    /// process-wide witness. Safe to call more than once.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.valid_arm.store(0, Ordering::SeqCst);
        self.shared.drag_state.store(0, Ordering::SeqCst);
        let _ = crate::ffi::signal_event(&self.control);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut active = active_guard();
        if active
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.shared))
        {
            *active = None;
        }
    }
}

impl Drop for RawPointerService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
impl RawPointerService {
    /// Test seam: a passive service (all modes off, no side thread, never
    /// registered in the process-global active slot): production mode
    /// applies land here without spawning anything.
    pub(crate) fn test_passive() -> Self {
        Self {
            shared: Arc::new(Shared::default()),
            control: Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            owner_wake: Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            thread: None,
        }
    }

    /// Test seam: an armed focus-follows-cursor service with one pending
    /// owner notification, without a side thread or delivered input.
    pub(crate) fn test_armed_with_pending_notify() -> Self {
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, false));
        assert!(shared.claim_notify());
        Self {
            shared,
            control: Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            owner_wake: Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            thread: None,
        }
    }

    /// Test seam: claim as the side thread would on its next motion probe.
    pub(crate) fn test_claim_notify(&self) -> bool {
        self.shared.claim_notify()
    }

    /// Test seam: an armed drag-demand service for `gid` with one pending
    /// drag notification, without a side thread or delivered input.
    pub(crate) fn test_armed_with_pending_drag_notify(gid: u64) -> Self {
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, false, gid, false));
        assert!(shared.claim_drag(gid));
        Self {
            shared,
            control: Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            owner_wake: Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            thread: None,
        }
    }

    /// Test seam: claim drag as the side thread would on its next probe.
    pub(crate) fn test_claim_drag_notify(&self, gid: u64) -> bool {
        self.shared.claim_drag(gid)
    }
}

/// One coalesced motion decision: probe now, schedule the single trailing
/// deadline for `remaining`, or stay quiet because a deadline is already
/// pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionAction {
    Idle,
    Probe,
    Arm(Duration),
}

/// Leading/trailing motion coalescer. The first delivered motion probes
/// immediately; motion inside the window schedules one trailing deadline for
/// the remaining time, so a crossing that stops inside the window is still
/// seen. The side thread turns the deadline into a `MsgWaitForMultipleObjectsEx`
/// timeout; no timer exists.
#[derive(Default)]
struct MotionCoalescer {
    last_probe: Option<Instant>,
    deadline: Option<Instant>,
}

impl MotionCoalescer {
    fn reset(&mut self) {
        self.last_probe = None;
        self.deadline = None;
    }

    fn on_motion(&mut self, now: Instant) -> MotionAction {
        let elapsed = self
            .last_probe
            .map(|last| now.saturating_duration_since(last));
        match elapsed {
            Some(elapsed) if elapsed < COALESCE => {
                if self.deadline.is_some() {
                    MotionAction::Idle
                } else {
                    let remaining = COALESCE - elapsed;
                    self.deadline = Some(now + remaining);
                    MotionAction::Arm(remaining)
                }
            }
            _ => MotionAction::Probe,
        }
    }

    fn note_probe(&mut self, now: Instant) {
        self.last_probe = Some(now);
        self.deadline = None;
    }

    /// Wait timeout for the next trailing deadline: `INFINITE` with none, `0`
    /// once due, otherwise the ceil of the remaining duration in ms (at
    /// least 1). The caller re-derives this after every message batch.
    fn wait_ms(&self, now: Instant) -> u32 {
        let Some(deadline) = self.deadline else {
            return INFINITE;
        };
        if now >= deadline {
            return 0;
        }
        let remaining = deadline - now;
        remaining
            .as_micros()
            .div_ceil(1000)
            .clamp(1, u128::from(u32::MAX)) as u32
    }

    /// Whether the trailing deadline is due, without consuming it: the
    /// caller gates on epoch currency first so an epoch mismatch never
    /// drops the trailing sample it refuses to run yet.
    fn is_due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| now >= deadline)
    }

    /// Consume the trailing deadline once the wait reports it due. A wait
    /// that returns early (clock rounding) leaves it pending for the next
    /// iteration.
    fn deadline_due(&mut self, now: Instant) -> bool {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
            true
        } else {
            false
        }
    }
}

/// Focus-follows-cursor wake filter over exact root/foreground values plus
/// the owner foreground epoch (`seeded` guards the plain fields).
/// No managed-window identity or policy lives here; core still resolves
/// the hovered window live.
#[derive(Default)]
struct FfcWakeFilter {
    last_root: u64,
    last_fg: u64,
    last_fg_seq: u64,
    woke_unfocused: bool,
    seeded: bool,
}

impl FfcWakeFilter {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Dry-start baseline so arming itself never wakes.
    fn seed(&mut self, root: u64, fg: u64, fg_seq: u64) {
        self.last_root = root;
        self.last_fg = fg;
        self.last_fg_seq = fg_seq;
        self.woke_unfocused = false;
        self.seeded = true;
    }

    /// One real-motion probe: wake on a root crossing (including
    /// departure), or first motion on an unfocused root after a
    /// root/foreground/epoch change. Epoch-only change (round trip to the
    /// identical fg) resets the latch; unchanged epoch+fg (refused focus)
    /// leaves it latched.
    fn on_probe(&mut self, root: u64, fg: u64, fg_seq: u64) -> bool {
        if !self.seeded {
            self.seed(root, fg, fg_seq);
            return false;
        }
        let root_changed = self.last_root != root;
        let fg_changed = self.last_fg != fg || self.last_fg_seq != fg_seq;
        if root_changed || fg_changed {
            self.woke_unfocused = false;
        }
        let mut wake = root_changed;
        if root != fg && !self.woke_unfocused {
            wake = true;
            self.woke_unfocused = true;
        }
        self.last_root = root;
        self.last_fg = fg;
        self.last_fg_seq = fg_seq;
        wake
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegistrationAction {
    None,
    Register,
    Remove,
}

/// Pure registration decision from the applied mode and local belief.
fn registration_action(
    registered: bool,
    registered_arm: u64,
    enabled: bool,
    arm: u64,
    release_pending: bool,
) -> RegistrationAction {
    if enabled {
        if !registered || registered_arm != arm {
            RegistrationAction::Register
        } else {
            RegistrationAction::None
        }
    } else if registered || release_pending {
        RegistrationAction::Remove
    } else {
        RegistrationAction::None
    }
}

/// Whether one mouse record carries movement. Buttons/wheel-only records
/// are witness activity but never motion wakes.
fn record_motion(flags: u16, dx: i32, dy: i32) -> bool {
    flags & MOUSE_MOVE_ABSOLUTE != 0 || dx != 0 || dy != 0
}

/// Side-thread-local applied mode plus the pure decision state.
struct SideState {
    filter: FfcWakeFilter,
    coalescer: MotionCoalescer,
    applied_epoch: u64,
    applied_drag_epoch: u64,
    ffc: bool,
    warp: bool,
    drag_gid: u64,
    enabled: bool,
    registered: bool,
    registered_arm: u64,
}

impl SideState {
    fn new() -> Self {
        Self {
            filter: FfcWakeFilter::default(),
            coalescer: MotionCoalescer::default(),
            applied_epoch: u64::MAX,
            applied_drag_epoch: u64::MAX,
            ffc: false,
            warp: false,
            drag_gid: 0,
            enabled: false,
            registered: false,
            registered_arm: 0,
        }
    }
}

/// Side-thread context. Dispatch re-enters the window procedure, so the
/// thread loop only ever holds a short-lived `&mut` derived from the raw
/// pointer and never across `DispatchMessageW`.
struct ThreadCtx {
    shared: Arc<Shared>,
    control: Arc<OwnedHandle>,
    owner_wake: Arc<OwnedHandle>,
    hwnd: HWND,
    state: SideState,
}

impl ThreadCtx {
    fn new(
        shared: Arc<Shared>,
        control: Arc<OwnedHandle>,
        owner_wake: Arc<OwnedHandle>,
        hwnd: HWND,
    ) -> Self {
        Self {
            shared,
            control,
            owner_wake,
            hwnd,
            state: SideState::new(),
        }
    }

    /// FFC/warp channel currency: only the main epoch gates it, so a
    /// drag-only identity write can never drop an FFC trailing/leading
    /// sample that is already due.
    fn main_current(&self) -> bool {
        !self.shared.stop.load(Ordering::Acquire)
            && self.state.applied_epoch == self.shared.epoch.load(Ordering::Acquire)
    }

    /// Drag channel currency: only the drag epoch gates it (the packed
    /// identity CAS inside `claim_drag` is the second fence), plus the
    /// suspension gate: a suspension write with an unchanged drag
    /// identity must retire the channel immediately, before the
    /// follow-up apply removes the registration.
    fn drag_current(&self) -> bool {
        !self.shared.suspended.load(Ordering::Acquire) && self.drag_epoch_applied()
    }

    /// Raw applied drag-epoch equality, without the suspension gate.
    /// Pump currency uses it only in the applied-disabled state, where
    /// the gated form would stay false for the whole suspension and
    /// strand queued non-input messages behind a spinning wait.
    fn drag_epoch_applied(&self) -> bool {
        !self.shared.stop.load(Ordering::Acquire)
            && self.state.applied_drag_epoch == self.shared.drag_epoch.load(Ordering::Acquire)
    }

    /// Pump currency: consume records only while an applied channel is
    /// still current, so a mode write racing the batch breaks to the
    /// imminent apply instead of counting/probing under the old mode.
    /// Warp counts as a main channel here (witness records are counted
    /// in the pump) even though it never probes or wakes. In the
    /// applied-disabled state both raw epochs must be applied; that
    /// state is fully applied (or stops the batch for the apply that
    /// syncs it), so queue dispatch cannot spin behind it.
    fn pump_current(&self) -> bool {
        if self.state.enabled {
            ((self.state.ffc || self.state.warp) && self.main_current())
                || (self.state.drag_gid != 0 && self.drag_current())
        } else {
            self.main_current() && self.drag_epoch_applied()
        }
    }

    /// Run one registration transition (shared by full and drag-only
    /// applies; record draining stays at the call sites).
    fn apply_registration(&mut self, action: RegistrationAction, arm: u64, enabled: bool) {
        match action {
            RegistrationAction::Register => {
                if register_mouse_source(self.hwnd) {
                    self.state.registered = true;
                    self.state.registered_arm = arm;
                    self.shared.note_registered(arm);
                    self.shared.note_diag(DIAG_REGISTER, true);
                } else {
                    self.shared.note_register_failed();
                    self.state.registered_arm = 0;
                    self.shared.note_diag(DIAG_REGISTER, false);
                }
            }
            RegistrationAction::Remove => {
                if remove_mouse_source() {
                    self.state.registered = false;
                    self.state.registered_arm = 0;
                    self.shared.note_removed();
                    self.shared.note_diag(DIAG_REMOVE, true);
                } else {
                    self.shared.note_remove_failed();
                    self.state.registered_arm = 0;
                    self.shared.note_diag(DIAG_REMOVE, false);
                }
            }
            RegistrationAction::None => {
                if !enabled {
                    self.shared.note_inactive();
                }
            }
        }
    }

    /// Apply the desired mode exactly once per epoch, or on a retry kick.
    /// Main-epoch changes keep the original reset/reseed semantics. A
    /// drag-only identity change (or a kick retrying registration) takes
    /// the preserving path: only registration transitions run, while the
    /// FFC pending bit, filter, coalescer, trailing deadline, and queued
    /// wake effects survive while a motion channel (FFC or drag) remains.
    /// Warp alone needs no trailing motion probe.
    ///
    /// A forced (kick/control) apply can snapshot new flags/arm before
    /// the owner publishes the epochs that follow them. That pass may
    /// register or remove early, and a probe may run in that window
    /// while both epochs still look current. It cannot skip the
    /// required reset permanently: it records the pre-publication
    /// epochs as applied, so once publication completes the epochs
    /// differ and the next pass runs the full drag/main semantics.
    fn apply_mode(&mut self, force: bool) {
        if self.shared.stop.load(Ordering::Acquire) {
            return;
        }
        let epoch = self.shared.epoch.load(Ordering::Acquire);
        let drag_epoch = self.shared.drag_epoch.load(Ordering::Acquire);
        let main_changed = epoch != self.state.applied_epoch;
        let drag_changed = drag_epoch != self.state.applied_drag_epoch;
        if !main_changed && !drag_changed && !force {
            return;
        }
        let ffc = self.shared.ffc.load(Ordering::Acquire);
        let warp = self.shared.warp.load(Ordering::Acquire);
        let drag_gid = self.shared.drag_gid();
        let suspended = self.shared.suspended.load(Ordering::Acquire);
        let arm = self.shared.arm.load(Ordering::Acquire);
        // A concurrent mode write during the snapshot is applied on the next
        // pass instead of mixing two epochs.
        if self.shared.epoch.load(Ordering::Acquire) != epoch
            || self.shared.drag_epoch.load(Ordering::Acquire) != drag_epoch
        {
            return;
        }
        let enabled = !suspended && (ffc || warp || drag_gid != 0);
        let action = registration_action(
            self.state.registered,
            self.state.registered_arm,
            enabled,
            arm,
            self.shared.release_pending.load(Ordering::Acquire),
        );
        if !main_changed {
            // Drag-only or retry-kick apply. Registration transitions still
            // happen (residue removal stays fail-closed: on Remove the
            // queued records are counted first, exactly as on a full mode
            // change), but nothing FFC-local is reset or drained.
            if action == RegistrationAction::Remove {
                self.drain_queued_records();
            }
            self.apply_registration(action, arm, enabled);
            self.state.enabled = enabled;
            self.state.ffc = ffc;
            self.state.warp = warp;
            self.state.drag_gid = drag_gid;
            if !enabled || (!ffc && drag_gid == 0) {
                self.state.coalescer.reset();
            }
            self.state.applied_drag_epoch = drag_epoch;
            return;
        }
        // Records already queued were accepted by the prior mode. Count them
        // before this mode change discards their wake effect, so Q2 never
        // loses activity and re-arm aliasing stays impossible.
        self.drain_queued_records();
        self.apply_registration(action, arm, enabled);
        self.state.enabled = enabled;
        self.state.ffc = ffc;
        self.state.warp = warp;
        self.state.drag_gid = drag_gid;
        self.state.filter.reset();
        self.state.coalescer.reset();
        if enabled && ffc {
            self.seed();
        }
        self.state.applied_epoch = epoch;
        self.state.applied_drag_epoch = drag_epoch;
    }

    /// Baseline the wake filter from the live cursor without notifying.
    fn seed(&mut self) {
        if let Some((x, y)) = crate::ffi::cursor_pos() {
            let hit = crate::ffi::window_at_point(x, y);
            let root = if hit == 0 {
                0
            } else {
                crate::ffi::root_of(hit)
            };
            // Epoch before the native fg read: a racing publication stays
            // unconsumed for the next probe, never folded into this readback.
            let fg_seq = FG_SEQ.load(Ordering::Acquire);
            let fg = crate::ffi::foreground_window();
            self.state.filter.seed(root, fg, fg_seq);
        }
    }

    /// Drain every queued WM_INPUT, counting each record the prior mode
    /// accepted (Q2) while intentionally dropping its wake effect. Used only
    /// on a real mode change or registration transition, never on an
    /// unchanged retry.
    fn drain_queued_records(&mut self) {
        for _ in 0..MAX_STALE_RECORDS {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            if unsafe { PeekMessageW(&mut msg, self.hwnd, WM_INPUT, WM_INPUT, PM_REMOVE) } == 0 {
                break;
            }
            if read_raw_mouse(msg.lParam).is_some() {
                let _ = self.count_accepted();
            }
            // Documented WM_INPUT cleanup; no shared state is touched.
            unsafe {
                DefWindowProcW(self.hwnd, WM_INPUT, msg.wParam, msg.lParam);
            }
        }
    }

    fn count_accepted(&mut self) -> bool {
        if !self.state.enabled || !self.state.registered {
            return false;
        }
        self.shared.count_record();
        true
    }

    /// Account one delivered WM_INPUT record. Returns whether the prior mode
    /// accepted it as movement; keyboard/other records and records outside an
    /// accepted registration are consumed without counting.
    fn note_record(&mut self, lparam: LPARAM) -> bool {
        let Some(motion) = read_raw_mouse(lparam) else {
            return false;
        };
        self.count_accepted() && motion
    }

    fn on_motion(&mut self, now: Instant) {
        match self.state.coalescer.on_motion(now) {
            MotionAction::Idle => {}
            MotionAction::Probe => self.probe(now),
            MotionAction::Arm(_) => {
                // The deadline is consumed by the side-thread wait timeout.
            }
        }
    }

    fn probe(&mut self, now: Instant) {
        self.state.coalescer.note_probe(now);
        let mut signal = false;
        // Focus-follows-cursor keeps its native root/foreground probe and
        // filter exactly as before; drag demand never seeds or runs it.
        // Gated on the main epoch only: a drag-only write racing this
        // probe must not suppress the FFC branch.
        if self.state.ffc
            && self.main_current()
            && let Some((x, y)) = crate::ffi::cursor_pos()
        {
            let hit = crate::ffi::window_at_point(x, y);
            let root = if hit == 0 {
                0
            } else {
                crate::ffi::root_of(hit)
            };
            // Epoch before the native fg read (see `seed`).
            let fg_seq = FG_SEQ.load(Ordering::Acquire);
            let fg = crate::ffi::foreground_window();
            if self.state.filter.on_probe(root, fg, fg_seq) && self.shared.claim_notify() {
                signal = true;
            }
        }
        // Drag wake: the delivered, coalesced motion record is the whole
        // decision (no root, foreground, or managed identity read here);
        // the owner gates the wake on its live gesture tables. A failed
        // cursor read never suppresses it.
        if self.state.drag_gid != 0 && self.shared.claim_drag(self.state.drag_gid) {
            signal = true;
        }
        if signal {
            let _ = crate::ffi::signal_event(&self.owner_wake);
        }
    }

    fn teardown(&mut self) {
        self.shared.valid_arm.store(0, Ordering::Release);
        self.drain_queued_records();
        if self.state.registered || self.shared.release_pending.load(Ordering::Acquire) {
            if remove_mouse_source() {
                self.shared.note_removed();
                self.shared.note_diag(DIAG_REMOVE, true);
            } else {
                self.shared.note_remove_failed();
                self.shared.note_diag(DIAG_REMOVE, false);
            }
        }
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

/// Default-only window procedure: the side thread reads and releases every
/// `WM_INPUT` itself, so no callback ever re-enters shared loop state
/// (`PeekMessage` may dispatch sent messages before returning).
unsafe extern "system" fn raw_pointer_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// One side-thread loop step: apply control, then wait on the control event,
/// the thread queue, or the pending coalescing deadline. WM_INPUT is read and
/// released here, never from the window procedure.
fn run_loop(ctx: &mut ThreadCtx) {
    loop {
        if ctx.shared.stop.load(Ordering::Acquire) {
            break;
        }
        // Cheap steady state: applies a pending epoch exactly once.
        ctx.apply_mode(false);
        if ctx.shared.stop.load(Ordering::Acquire) {
            break;
        }
        let timeout = ctx.state.coalescer.wait_ms(Instant::now());
        let control = ctx.control.as_raw_handle();
        let handles = [control];
        // MWMO_INPUTAVAILABLE: PeekMessage marks already-queued records old;
        // without it a backlog could sit behind an unchanged queue state.
        let result = unsafe {
            MsgWaitForMultipleObjectsEx(
                1,
                handles.as_ptr(),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if result == WAIT_OBJECT_0 {
            // Mode change or retry kick: force an apply, then drain.
            ctx.apply_mode(true);
            if ctx.shared.stop.load(Ordering::Acquire) {
                break;
            }
            pump_messages(ctx);
            service_due_probe(ctx, Instant::now());
        } else if result == WAIT_OBJECT_0 + 1 {
            pump_messages(ctx);
            // A bounded batch can return with messages still queued, so the
            // native wait may never report WAIT_TIMEOUT under sustained
            // non-motion messages. Service the deadline after every batch,
            // not only on the timeout return.
            service_due_probe(ctx, Instant::now());
        } else if result == WAIT_TIMEOUT {
            // Trailing one-shot equivalent: the wait timeout, computed from
            // the monotonic deadline, is due now. Clear it first so a mode
            // edge can never leave a due deadline spinning a zero wait.
            service_due_probe(ctx, Instant::now());
        } else {
            ctx.shared.note_diag(DIAG_PUMP, false);
            break;
        }
    }
}

/// Run one coalesced probe for a due trailing deadline when the source
/// is live, enabled, and registered. Channel currency is checked before
/// the deadline is consumed: FFC needs only the main epoch current, drag
/// only the drag epoch current and not suspended (`drag_current`), so a
/// drag-only write racing an already-due FFC
/// trailing sample leaves the deadline pending for the next pass (the
/// loop-top apply syncs epochs) instead of dropping the wake. A due
/// deadline with no live channel (disabled/unregistered, warp-only)
/// is consumed and dropped, exactly as before.
fn service_due_probe(ctx: &mut ThreadCtx, now: Instant) {
    if !ctx.state.coalescer.is_due(now) {
        return;
    }
    if !ctx.state.enabled || !ctx.state.registered || (!ctx.state.ffc && ctx.state.drag_gid == 0) {
        let _ = ctx.state.coalescer.deadline_due(now);
        return;
    }
    let ffc_ready = ctx.state.ffc && ctx.main_current();
    let drag_ready = ctx.state.drag_gid != 0 && ctx.drag_current();
    if ffc_ready || drag_ready {
        ctx.probe(now);
    }
}

/// Bounded message batch: read and release WM_INPUT directly (the window
/// procedure is default-only), dispatch anything else, then run at most one
/// coalesced motion probe so a burst cannot probe per record.
fn pump_messages(ctx: &mut ThreadCtx) {
    let mut motion = false;
    for _ in 0..MAX_MESSAGES_PER_WAKE {
        // Consume only while an applied active channel is current; a
        // stale active channel stops the batch so the imminent apply
        // can unregister/drain instead of counting under the old mode.
        // A drag-only write therefore never drops queued FFC motion
        // mid-batch, and vice versa.
        if !ctx.pump_current() {
            break;
        }
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        if unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } == 0 {
            break;
        }
        if msg.message == WM_INPUT {
            motion |= ctx.note_record(msg.lParam);
            // Documented WM_INPUT cleanup for the record.
            unsafe {
                DefWindowProcW(msg.hwnd, WM_INPUT, msg.wParam, msg.lParam);
            }
        } else {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    if motion
        && ctx.state.registered
        && ((ctx.state.ffc && ctx.main_current())
            || (ctx.state.drag_gid != 0 && ctx.drag_current()))
    {
        ctx.on_motion(Instant::now());
    }
}

fn side_thread_main(shared: Arc<Shared>, control: Arc<OwnedHandle>, owner_wake: Arc<OwnedHandle>) {
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide(RAW_POINTER_CLASS);
    let mut window_class: WNDCLASSW = unsafe { std::mem::zeroed() };
    window_class.lpfnWndProc = Some(raw_pointer_wndproc);
    window_class.hInstance = hinst;
    window_class.lpszClassName = class.as_ptr();
    let atom = unsafe { RegisterClassW(&window_class) };
    if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
        return fail_without_window(&shared);
    }
    let title = wide("OmniTiler raw pointer source");
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return fail_without_window(&shared);
    }
    let mut ctx = ThreadCtx::new(Arc::clone(&shared), Arc::clone(&control), owner_wake, hwnd);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_loop(&mut ctx)));
    if outcome.is_err() {
        shared.note_diag(DIAG_PUMP, false);
    }
    ctx.teardown();
    shared.valid_arm.store(0, Ordering::Release);
    shared.dead.store(true, Ordering::Release);
}

/// The thread could not create its window: report once, mark the source
/// dead, and let the owner stop retrying.
fn fail_without_window(shared: &Shared) {
    shared.note_diag(DIAG_WINDOW, false);
    shared.valid_arm.store(0, Ordering::Release);
    shared.dead.store(true, Ordering::Release);
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn register_mouse_source(hwnd: HWND) -> bool {
    let devices = [RAWINPUTDEVICE {
        usUsagePage: MOUSE_USAGE_PAGE,
        usUsage: MOUSE_USAGE,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    }];
    unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        ) != 0
    }
}

fn remove_mouse_source() -> bool {
    let devices = [RAWINPUTDEVICE {
        usUsagePage: MOUSE_USAGE_PAGE,
        usUsage: MOUSE_USAGE,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: std::ptr::null_mut(),
    }];
    unsafe {
        RegisterRawInputDevices(
            devices.as_ptr(),
            devices.len() as u32,
            std::mem::size_of::<RAWINPUTDEVICE>() as u32,
        ) != 0
    }
}

/// Read one WM_INPUT record. `Some(motion)` only for a successful mouse
/// read; keyboard and other records are consumed without counting.
fn read_raw_mouse(lparam: LPARAM) -> Option<bool> {
    let hraw = lparam as usize as *mut std::ffi::c_void;
    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size: u32 = 0;
    let probe = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            std::ptr::null_mut(),
            &mut size,
            header_size,
        )
    };
    if probe == u32::MAX
        || (size as usize) < header_size as usize
        || size as usize > RAW_BUFFER_BYTES
    {
        return None;
    }
    let mut buffer = [0u8; RAW_BUFFER_BYTES];
    let read = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            buffer.as_mut_ptr().cast(),
            &mut size,
            header_size,
        )
    };
    if read == u32::MAX || (read as usize) < header_size as usize + std::mem::size_of::<RAWMOUSE>()
    {
        return None;
    }
    // SAFETY: the successful read fully wrote the header and the mouse
    // payload; the byte buffer has alignment 1, so both are read unaligned.
    let header = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<RAWINPUTHEADER>()) };
    if header.dwType != RIM_TYPEMOUSE {
        return None;
    }
    let mouse = unsafe {
        std::ptr::read_unaligned(buffer.as_ptr().add(header_size as usize).cast::<RAWMOUSE>())
    };
    Some(record_motion(mouse.usFlags, mouse.lLastX, mouse.lLastY))
}

#[cfg(test)]
static SERVICE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn arm(shared: &Shared) -> u64 {
        let arm = shared.arm.load(Ordering::SeqCst);
        assert_eq!(
            registration_action(false, 0, true, arm, false),
            RegistrationAction::Register
        );
        shared.note_registered(arm);
        arm
    }

    #[test]
    fn steady_same_focused_root_emits_no_notifications() {
        let mut filter = FfcWakeFilter::default();
        filter.seed(7, 7, 0);
        let mut coalescer = MotionCoalescer::default();
        let start = Instant::now();
        let mut notifications = 0u32;
        let mut probes = 0u32;
        for index in 0..1000u64 {
            let now = start + ms(index);
            if coalescer.on_motion(now) == MotionAction::Probe {
                coalescer.note_probe(now);
                probes += 1;
                if filter.on_probe(7, 7, 0) {
                    notifications += 1;
                }
            }
        }
        assert_eq!(notifications, 0);
        assert!(probes <= 251, "coalescing failed: {probes} probes");
    }

    #[test]
    fn root_crossings_and_departure_wake_once_each() {
        let mut filter = FfcWakeFilter::default();
        filter.seed(1, 1, 0);
        assert!(!filter.on_probe(1, 1, 0));
        assert!(filter.on_probe(2, 1, 0));
        assert!(!filter.on_probe(2, 1, 0));
        // Q3 departure onto the empty desktop/gap.
        assert!(filter.on_probe(0, 1, 0));
        assert!(!filter.on_probe(0, 1, 0));
        // Crossing back onto the focused root still reports the crossing
        // (core may need to clear/rebind its hover); the next sample is quiet.
        assert!(filter.on_probe(1, 1, 0));
        assert!(!filter.on_probe(1, 1, 0));
        // Departure while nothing is focused is still a root crossing.
        assert!(filter.on_probe(0, 0, 0));
        assert!(!filter.on_probe(0, 0, 0));
    }

    #[test]
    fn same_root_motion_wakes_once_after_foreground_change() {
        let mut filter = FfcWakeFilter::default();
        filter.seed(5, 5, 0);
        assert!(!filter.on_probe(5, 5, 0));
        // Keyboard focus moves away while the cursor stays in the same root:
        // the next motion wakes once, then the latch holds.
        assert!(filter.on_probe(5, 9, 0));
        assert!(!filter.on_probe(5, 9, 0));
        assert!(!filter.on_probe(5, 9, 0));
        // Focus returns to the hovered root: the latch resets quietly.
        assert!(!filter.on_probe(5, 5, 0));
        assert!(!filter.on_probe(5, 5, 0));
        // Focus moves away again: exactly one fresh motion wake.
        assert!(filter.on_probe(5, 8, 0));
        assert!(!filter.on_probe(5, 8, 0));
    }

    #[test]
    fn same_root_b_a_round_trip_wakes_once_after_refocus() {
        let mut fg_seq = 0u64;
        let mut filter = FfcWakeFilter::default();
        filter.seed(1, 1, fg_seq);
        assert!(!filter.on_probe(1, 1, fg_seq));
        // Cross onto B while A is foreground: one wake, latch set.
        assert!(filter.on_probe(2, 1, fg_seq));
        // B's focus succeeds and a keyboard refocus returns foreground to
        // A, both delivered on the owner thread (epoch advances twice)
        // with no intervening probe: identical B/A pair, still one wake.
        fg_seq += 2;
        assert!(
            filter.on_probe(2, 1, fg_seq),
            "same-root B/A after a refocus round trip must wake once"
        );
        assert!(!filter.on_probe(2, 1, fg_seq));
    }

    #[test]
    fn refused_focus_same_root_probes_do_not_rewake() {
        let fg_seq = 0u64;
        let mut filter = FfcWakeFilter::default();
        filter.seed(1, 1, fg_seq);
        assert!(!filter.on_probe(1, 1, fg_seq));
        // Cross onto B while A is foreground: one wake, latch set.
        assert!(filter.on_probe(2, 1, fg_seq));
        // Windows refused the focus change: nothing publishes, so repeated
        // motion on the same B/A pair (and same epoch) stays quiet.
        assert!(!filter.on_probe(2, 1, fg_seq));
        assert!(!filter.on_probe(2, 1, fg_seq));
    }

    #[test]
    fn trailing_one_shot_sees_a_sub_interval_crossing() {
        let start = Instant::now();
        let mut coalescer = MotionCoalescer::default();
        let mut filter = FfcWakeFilter::default();
        filter.seed(1, 1, 0);
        assert_eq!(coalescer.on_motion(start), MotionAction::Probe);
        coalescer.note_probe(start);
        // A second sample inside the window schedules exactly one trailing
        // deadline; the wait timeout is the ceil of the remainder.
        assert_eq!(coalescer.on_motion(start + ms(1)), MotionAction::Arm(ms(3)));
        assert_eq!(coalescer.on_motion(start + ms(2)), MotionAction::Idle);
        assert_eq!(coalescer.wait_ms(start + ms(1)), 3);
        assert_eq!(coalescer.wait_ms(start + ms(3)), 1);
        // The wait cannot report due before the monotonic deadline.
        assert!(!coalescer.deadline_due(start + ms(2)));
        assert!(coalescer.deadline_due(start + ms(4)));
        assert_eq!(coalescer.wait_ms(start + ms(4)), INFINITE);
        assert!(!coalescer.deadline_due(start + ms(4)));
        // The trailing probe sees the crossing that arrived after the last
        // processed record and stops inside the window.
        assert!(filter.on_probe(2, 1, 0));
        // After the window, fresh motion is a leading probe again.
        assert_eq!(coalescer.on_motion(start + ms(5)), MotionAction::Probe);
    }

    #[test]
    fn warp_only_publication_never_wakes_the_owner() {
        let shared = Shared::default();
        assert!(shared.set_mode(false, true, 0, false));
        arm(&shared);
        assert_eq!(shared.witness(), Some(1));
        assert!(!shared.claim_notify());
        shared.count_record();
        shared.count_record();
        assert_eq!(shared.witness(), Some(3));
        assert!(!shared.claim_notify());
        assert!(!shared.take_notify());
        // Turning focus-follows-cursor on keeps the registration and arms
        // the wake channel without bumping the generation.
        assert!(shared.set_mode(true, true, 0, false));
        assert_eq!(shared.witness(), Some(3));
        assert!(shared.claim_notify());
        assert!(!shared.claim_notify());
        assert!(shared.take_notify());
        assert!(shared.claim_notify());
        assert!(shared.take_notify());
    }

    #[test]
    fn drag_only_demand_is_separate_from_ffc_and_witness() {
        let shared = Shared::default();
        assert!(shared.set_mode(false, false, 1, false));
        let arm = arm(&shared);
        // Drag registration never publishes the pointer-activity witness
        // (warp/FFC policy unchanged) but counts as registered for retry.
        assert_eq!(shared.witness(), None);
        assert!(shared.registered_for_current_arm());
        assert!(shared.claim_drag(1));
        assert!(!shared.claim_drag(1));
        assert!(!shared.claim_notify());
        assert!(shared.take_drag_notify());
        assert!(!shared.take_drag_notify());
        assert!(!shared.take_notify());
        shared.count_record();
        assert_eq!(shared.witness(), None);
        let generation = shared.generation.load(Ordering::SeqCst);
        // Warp on during drag keeps the same arm/registration and only then
        // publishes the current generation.
        assert!(shared.set_mode(false, true, 1, false));
        assert_eq!(shared.arm.load(Ordering::SeqCst), arm);
        assert_eq!(shared.witness(), Some(generation));
        // Drag off keeps the warp witness and stops drag claims.
        assert!(shared.set_mode(false, true, 0, false));
        assert!(!shared.claim_drag(1));
        assert_eq!(shared.witness(), Some(generation));
    }

    #[test]
    fn drag_disarm_suspend_and_stop_suppress_stale_wakes() {
        let shared = Shared::default();
        assert!(shared.set_mode(false, false, 1, false));
        arm(&shared);
        assert!(shared.claim_drag(1));
        // Disarm clears a claimed-but-untaken drag wake synchronously.
        assert!(shared.set_mode(false, false, 0, false));
        assert!(!shared.take_drag_notify());
        assert!(!shared.claim_drag(1));
        // Suspension likewise clears and blocks claims.
        assert!(shared.set_mode(false, false, 1, false));
        assert!(shared.claim_drag(1));
        assert!(shared.set_mode(false, false, 1, true));
        assert!(!shared.take_drag_notify());
        assert!(!shared.claim_drag(1));
        assert!(!shared.registered_for_current_arm());
        // Resume does not resurrect the suspended bit; fresh motion claims.
        assert!(shared.set_mode(false, false, 1, false));
        assert!(!shared.take_drag_notify());
        assert!(shared.claim_drag(1));
        assert!(shared.take_drag_notify());
        // Stop blocks any later claim or take.
        shared.stop.store(true, Ordering::SeqCst);
        assert!(!shared.claim_drag(1));
        assert!(!shared.take_drag_notify());
    }

    #[test]
    fn drag_only_toggles_preserve_ffc_pending_and_epochs() {
        // Interleaved FFC/drag mode writes at the shared layer: arming or
        // retiring drag alone must never clear an owed FFC wake, bump the
        // FFC arm, or advance the main epoch the side thread resets on.
        let shared = Shared::default();
        assert!(shared.set_mode(true, false, 0, false));
        let arm = arm(&shared);
        let epoch = shared.epoch.load(Ordering::SeqCst);
        let drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        assert!(shared.claim_notify());
        assert!(shared.set_mode(true, false, 7, false));
        assert_eq!(shared.epoch.load(Ordering::SeqCst), epoch);
        assert_eq!(shared.drag_epoch.load(Ordering::SeqCst), drag_epoch + 1);
        assert_eq!(shared.arm.load(Ordering::SeqCst), arm);
        assert!(shared.take_notify());
        // Retiring drag preserves the FFC pending bit too, while the drag
        // pending bound to the retired identity is fenced off.
        assert!(shared.claim_notify());
        assert!(shared.claim_drag(7));
        assert!(shared.set_mode(true, false, 0, false));
        assert_eq!(shared.epoch.load(Ordering::SeqCst), epoch);
        assert!(!shared.take_drag_notify());
        assert!(shared.take_notify());
        // Re-presenting the same drag identity preserves its pending bit
        // even across an FFC toggle; a main change still clears only the
        // FFC pending bit.
        assert!(shared.set_mode(true, false, 7, false));
        assert!(shared.claim_drag(7));
        assert!(shared.set_mode(false, false, 7, false));
        assert!(shared.take_drag_notify());
        assert!(shared.set_mode(true, false, 7, false));
        assert!(shared.claim_notify());
        assert!(shared.set_mode(false, false, 7, false));
        assert!(!shared.take_notify());
    }

    #[test]
    fn stale_drag_producer_cannot_publish_into_rearmed_demand() {
        // The packed (identity, pending) CAS fences producers across
        // retire/rearm/supersede: an old gesture's claim can never land in
        // a new demand, and the owner take revalidates identity so the
        // signaled owner event alone cannot bypass the fence.
        let shared = Shared::default();
        assert!(shared.set_mode(false, false, 1, false));
        assert!(!shared.claim_drag(2));
        assert!(!shared.claim_drag(0));
        assert!(shared.claim_drag(1));
        assert!(shared.take_drag_notify());
        // Pending owed to gesture 1 dies with its retirement.
        assert!(shared.claim_drag(1));
        assert!(shared.set_mode(false, false, 0, false));
        assert!(!shared.take_drag_notify());
        assert!(!shared.claim_drag(1));
        // Rearm under a fresh identity: the old producer and its pending
        // are both fenced; only the new identity can claim and be taken.
        assert!(shared.set_mode(false, false, 2, false));
        assert!(!shared.claim_drag(1));
        assert!(!shared.take_drag_notify());
        assert!(shared.claim_drag(2));
        assert!(shared.take_drag_notify());
        // Supersede in place behaves the same way.
        assert!(shared.claim_drag(2));
        assert!(shared.set_mode(false, false, 3, false));
        assert!(!shared.take_drag_notify());
        assert!(!shared.claim_drag(2));
        assert!(shared.claim_drag(3));
        assert!(shared.take_drag_notify());
        assert!(!shared.take_drag_notify());
    }

    #[test]
    fn drag_only_probe_and_trailing_deadline_claim_without_ffc() {
        // Production side-thread probe entrypoint, drag-only: the coalesced
        // motion claims the drag pending bit without ever seeding or
        // running the FFC filter.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, false, 1, false));
        arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        let now = Instant::now();
        ctx.probe(now);
        assert!(shared.take_drag_notify());
        assert!(!shared.take_notify());
        assert!(!ctx.state.filter.seeded);
        // Trailing deadline: sub-window motion arms one deadline, and the
        // due service claims drag through the same probe.
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        service_due_probe(&mut ctx, now + ms(4));
        assert!(shared.take_drag_notify());
        assert!(!shared.take_notify());
        // With drag demand withdrawn the due service claims nothing.
        ctx.state.drag_gid = 0;
        ctx.state.coalescer.on_motion(now + ms(10));
        ctx.state.coalescer.note_probe(now + ms(10));
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(11)),
            MotionAction::Arm(ms(3))
        );
        service_due_probe(&mut ctx, now + ms(14));
        assert!(!shared.take_drag_notify());
    }

    #[test]
    fn drag_only_apply_preserves_ffc_filter_coalescer_and_trailing() {
        // Production apply entrypoint, interleaved: with FFC active,
        // seeded, and a trailing deadline armed, drag arm/disarm applies
        // take the preserving path (no drain, no filter/coalescer reset,
        // no reseed), while a real FFC mode change still resets.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, false));
        let arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.ffc = true;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        ctx.state.filter.seed(11, 22, 3);
        let now = Instant::now();
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.claim_notify());
        // Drag arm: preserving apply.
        assert!(shared.set_mode(true, false, 9, false));
        ctx.apply_mode(false);
        assert_eq!(ctx.state.drag_gid, 9);
        assert!(ctx.main_current() && ctx.drag_current());
        assert!(ctx.state.filter.seeded);
        assert_eq!(ctx.state.filter.last_root, 11);
        assert_eq!(ctx.state.filter.last_fg, 22);
        assert_eq!(ctx.state.coalescer.deadline, Some(now + ms(4)));
        assert!(shared.take_notify());
        // Interleaved drag claim through the production probe.
        ctx.probe(now + ms(5));
        assert!(shared.take_drag_notify());
        // Drag retire: preserving apply again (re-baseline the filter the
        // probe's native FFC branch may have updated, and drain any FFC
        // wake that branch claimed so the retire leg starts clean).
        let _ = shared.take_notify();
        ctx.state.filter.seed(11, 22, 3);
        assert!(shared.claim_notify());
        assert!(shared.set_mode(true, false, 0, false));
        ctx.apply_mode(false);
        assert_eq!(ctx.state.drag_gid, 0);
        assert!(ctx.state.filter.seeded);
        assert_eq!(ctx.state.filter.last_root, 11);
        assert_eq!(ctx.state.filter.last_fg, 22);
        assert!(shared.take_notify());
        // A genuine FFC mode change keeps the original reset semantics.
        assert!(shared.set_mode(false, false, 0, false));
        ctx.apply_mode(false);
        assert!(!ctx.state.ffc);
        assert!(!ctx.state.filter.seeded);
        assert_eq!(ctx.state.coalescer.deadline, None);
    }

    #[test]
    fn drag_only_epoch_mismatch_does_not_drop_due_ffc_trailing() {
        // Deterministic regression: an FFC trailing deadline is due and a
        // drag-only owner write lands (drag epoch stale, main epoch
        // current) before the side thread applies it. The due service
        // must still run the probe for FFC (main-epoch currency only)
        // instead of consuming the deadline and dropping the wake; the
        // drag claim stays fenced until the preserving apply syncs.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, false));
        let arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.ffc = true;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        ctx.state.filter.seed(11, 22, 3);
        let now = Instant::now();
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        // Drag-only write, deliberately not applied on the side thread.
        assert!(shared.set_mode(true, false, 9, false));
        assert!(ctx.main_current());
        assert!(!ctx.drag_current());
        service_due_probe(&mut ctx, now + ms(4));
        // The probe ran for FFC despite the stale drag epoch: it stamped
        // the coalescer and consumed the deadline, while no drag wake
        // was claimed for the unapplied identity.
        assert_eq!(ctx.state.coalescer.last_probe, Some(now + ms(4)));
        assert_eq!(ctx.state.coalescer.deadline, None);
        assert!(!shared.take_drag_notify());
        // The preserving apply then syncs the drag channel untouched.
        ctx.apply_mode(false);
        assert!(ctx.drag_current());
        assert_eq!(ctx.state.drag_gid, 9);
        assert!(ctx.state.filter.seeded);
    }

    #[test]
    fn suspended_drag_channel_is_not_current_and_due_probe_waits() {
        // Suspension with an unchanged drag identity (the owner now
        // retires the gid synchronously, but the raw channel must not
        // stay live on its own): the drag epoch alone stays current,
        // so only the suspension gate can retire the channel. The due
        // trailing service must leave the deadline pending for the
        // apply instead of consuming it on a suppressed probe.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, false, 1, false));
        let arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        assert!(ctx.drag_current());
        let now = Instant::now();
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.set_mode(false, false, 1, true));
        assert!(!ctx.drag_current());
        service_due_probe(&mut ctx, now + ms(4));
        assert_eq!(ctx.state.coalescer.deadline, Some(now + ms(4)));
        assert!(!shared.claim_drag(1));
        // Resume under the same identity resurrects no pending bit.
        assert!(shared.set_mode(false, false, 1, false));
        assert!(!shared.take_drag_notify());
    }

    #[test]
    fn pump_currency_tracks_only_applied_active_channels() {
        fn applied_ctx(shared: &Arc<Shared>) -> ThreadCtx {
            let mut ctx = ThreadCtx::new(
                Arc::clone(shared),
                Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
                Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
                std::ptr::null_mut(),
            );
            ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
            ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
            ctx
        }

        // Warp-only: witness records keep pumping (warp is a main
        // channel for currency), a drag-only write does not stall the
        // batch, and a stale warp channel breaks to the apply.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, true, 0, false));
        arm(&shared);
        let mut ctx = applied_ctx(&shared);
        ctx.state.warp = true;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        assert!(ctx.pump_current());
        assert!(shared.set_mode(false, true, 9, false));
        assert!(ctx.pump_current(), "warp must survive a drag-only write");
        assert!(shared.set_mode(false, false, 9, false));
        assert!(!ctx.pump_current(), "stale warp must break to the apply");

        // FFC survives a drag-only write; drag survives a main write.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, false));
        arm(&shared);
        let mut ctx = applied_ctx(&shared);
        ctx.state.ffc = true;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        assert!(shared.set_mode(true, false, 9, false));
        assert!(ctx.pump_current(), "FFC must survive a drag-only write");

        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, false, 1, false));
        arm(&shared);
        let mut ctx = applied_ctx(&shared);
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        assert!(shared.set_mode(false, true, 1, false));
        assert!(ctx.pump_current(), "drag must survive a main-only write");
        // Suspension retires the only active channel.
        assert!(shared.set_mode(false, true, 1, true));
        assert!(!ctx.pump_current());

        // Applied-disabled (suspended): both raw epochs applied keeps
        // pump currency alive so queued messages cannot spin behind
        // the suspension gate, while a pending transition still
        // breaks to the apply.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, true));
        let ctx = applied_ctx(&shared);
        assert!(!ctx.drag_current());
        assert!(ctx.pump_current());
        assert!(shared.set_mode(true, false, 0, false));
        assert!(!ctx.pump_current());
    }

    #[test]
    fn drag_claim_post_cas_rollback_only_clears_its_own_identity() {
        // `finish_drag_claim` is the post-CAS revalidation `claim_drag`
        // runs after its CAS sets the pending bit. Simulate a
        // suspension flip landing between that CAS and revalidation by
        // storing `suspended` after a successful claim and re-running
        // the finish step: the bit rolls back and a later resume
        // cannot resurrect it. A finish for a superseded identity must
        // leave the new demand's pending bit intact.
        let shared = Shared::default();
        assert!(shared.set_mode(false, false, 1, false));
        assert!(shared.claim_drag(1));
        shared.suspended.store(true, Ordering::SeqCst);
        assert!(!shared.finish_drag_claim(1));
        shared.suspended.store(false, Ordering::SeqCst);
        assert!(!shared.take_drag_notify());
        assert!(shared.claim_drag(1));
        assert!(shared.take_drag_notify());
        assert!(shared.claim_drag(1));
        assert!(shared.set_mode(false, false, 2, false));
        assert!(shared.claim_drag(2));
        assert!(!shared.finish_drag_claim(1));
        assert!(shared.take_drag_notify());
    }

    #[test]
    fn drag_retire_resets_coalescer_without_remaining_motion_demand() {
        // Drag-only retirement to a fully disabled mode drops the
        // trailing deadline on the preserving apply, so the side
        // thread does not sleep out one last coalesce window.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, false, 1, false));
        arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        let now = Instant::now();
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.set_mode(false, false, 0, false));
        ctx.apply_mode(false);
        assert_eq!(ctx.state.drag_gid, 0);
        assert!(!ctx.state.enabled);
        assert_eq!(ctx.state.coalescer.deadline, None);
        assert_eq!(ctx.state.coalescer.last_probe, None);
        assert_eq!(ctx.state.coalescer.wait_ms(now), INFINITE);

        // The same retirement under warp-only (`ffc = false,
        // warp = true`) keeps the source registered, so `!enabled`
        // alone would leave the drag trailing deadline armed. The
        // preserving apply must still drop it once no drag remains;
        // the seeded filter surviving proves this took the preserving
        // path, not the full main reset.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(false, true, 1, false));
        let warp_arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.warp = true;
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = warp_arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        ctx.state.filter.seed(11, 22, 3);
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.set_mode(false, true, 0, false));
        ctx.apply_mode(false);
        assert_eq!(ctx.state.drag_gid, 0);
        assert!(ctx.state.enabled);
        assert!(ctx.state.registered);
        assert!(ctx.state.warp);
        assert!(!ctx.state.ffc);
        assert_eq!(ctx.state.coalescer.deadline, None);
        assert_eq!(ctx.state.coalescer.last_probe, None);
        assert_eq!(ctx.state.coalescer.wait_ms(now), INFINITE);
        assert!(ctx.state.filter.seeded);
        assert_eq!(ctx.state.filter.last_root, 11);
        assert_eq!(ctx.state.filter.last_fg, 22);

        // Negative control: the same retirement with FFC still enabled
        // unregisters nothing and must leave the FFC trailing deadline
        // (and filter) untouched.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 1, false));
        let arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.ffc = true;
        ctx.state.drag_gid = 1;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        ctx.state.filter.seed(11, 22, 3);
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.set_mode(true, false, 0, false));
        ctx.apply_mode(false);
        assert_eq!(ctx.state.drag_gid, 0);
        assert!(ctx.state.enabled);
        assert_eq!(ctx.state.coalescer.deadline, Some(now + ms(4)));
        assert!(ctx.state.filter.seeded);
        assert_eq!(ctx.state.filter.last_root, 11);
        assert_eq!(ctx.state.filter.last_fg, 22);
    }

    #[test]
    fn combined_main_and_drag_apply_resets_ffc_coalescer() {
        // A combined warp+drag transition applied in one pass takes
        // the full main path (coalescer/filter reset), never the
        // drag-only preserving path, and syncs both epochs and the
        // tracked warp flag.
        let shared = Arc::new(Shared::default());
        assert!(shared.set_mode(true, false, 0, false));
        let arm = arm(&shared);
        let mut ctx = ThreadCtx::new(
            Arc::clone(&shared),
            Arc::new(crate::ffi::create_auto_reset_event().expect("control event")),
            Arc::new(crate::ffi::create_auto_reset_event().expect("owner event")),
            std::ptr::null_mut(),
        );
        ctx.state.ffc = true;
        ctx.state.enabled = true;
        ctx.state.registered = true;
        ctx.state.registered_arm = arm;
        ctx.state.applied_epoch = shared.epoch.load(Ordering::SeqCst);
        ctx.state.applied_drag_epoch = shared.drag_epoch.load(Ordering::SeqCst);
        ctx.state.filter.seed(11, 22, 3);
        let now = Instant::now();
        ctx.state.coalescer.note_probe(now);
        assert_eq!(
            ctx.state.coalescer.on_motion(now + ms(1)),
            MotionAction::Arm(ms(3))
        );
        assert!(shared.set_mode(true, true, 9, false));
        ctx.apply_mode(false);
        assert!(ctx.state.warp);
        assert_eq!(ctx.state.drag_gid, 9);
        assert_eq!(ctx.state.coalescer.deadline, None);
        assert_eq!(ctx.state.coalescer.last_probe, None);
        assert!(ctx.main_current() && ctx.drag_current());
    }

    #[test]
    fn suspend_disable_and_rearm_never_alias_old_baselines() {
        let shared = Shared::default();
        assert!(shared.set_mode(true, false, 0, false));
        let first_arm = arm(&shared);
        let baseline = shared.witness().expect("armed witness");
        assert!(shared.claim_notify());
        assert!(shared.take_notify());
        // Suspend: unavailable immediately and on the applied removal.
        assert!(shared.set_mode(true, false, 0, true));
        assert_eq!(shared.witness(), None);
        assert!(!shared.claim_notify());
        assert_eq!(
            registration_action(true, first_arm, false, first_arm, false),
            RegistrationAction::Remove
        );
        shared.note_removed();
        assert_eq!(shared.witness(), None);
        // Off after suspend stays unavailable.
        assert!(shared.set_mode(false, false, 0, false));
        assert_eq!(shared.witness(), None);
        // Rearm registers a fresh arm and a strictly newer generation, so
        // the pre-suspend baseline can never compare equal.
        assert!(shared.set_mode(true, false, 0, false));
        let second_arm = shared.arm.load(Ordering::SeqCst);
        assert_ne!(first_arm, second_arm);
        assert_eq!(
            registration_action(false, 0, true, second_arm, false),
            RegistrationAction::Register
        );
        shared.note_registered(second_arm);
        let fresh = shared.witness().expect("rearmed witness");
        assert!(fresh > baseline);
        // The stale pending notification was suppressed; a reset filter
        // still wakes once for an unfocused same root.
        assert!(!shared.take_notify());
        let mut filter = FfcWakeFilter::default();
        filter.seed(1, 1, 0);
        assert!(filter.on_probe(1, 2, 0));
        assert!(!filter.on_probe(1, 2, 0));
    }

    #[test]
    fn failed_release_hides_the_witness_and_stays_pending() {
        let shared = Shared::default();
        assert!(shared.set_mode(true, false, 0, false));
        let arm = arm(&shared);
        assert!(shared.witness().is_some());
        assert!(shared.set_mode(false, false, 0, false));
        assert_eq!(shared.witness(), None);
        assert_eq!(
            registration_action(true, arm, false, arm, false),
            RegistrationAction::Remove
        );
        shared.note_remove_failed();
        assert_eq!(shared.witness(), None);
        assert!(shared.release_pending.load(Ordering::Acquire));
        // A retry asks for the same remove until a success is reported.
        assert_eq!(
            registration_action(true, arm, false, arm, true),
            RegistrationAction::Remove
        );
        shared.note_removed();
        assert!(!shared.release_pending.load(Ordering::Acquire));
    }

    #[test]
    fn mouse_record_motion_classification() {
        assert!(!record_motion(0, 0, 0));
        assert!(record_motion(0, 1, 0));
        assert!(record_motion(0, 0, -1));
        assert!(record_motion(MOUSE_MOVE_ABSOLUTE, 0, 0));
    }

    fn wait_for_active(service: &RawPointerService) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if service.active() {
                return true;
            }
            if service.dead() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn service_lifecycle_registers_releases_and_hides_the_witness() {
        let _lock = SERVICE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut service = RawPointerService::start().expect("raw pointer service start");
        // Warp-only: the witness is published, but publication never wakes.
        service.set_mode(false, true, 0, false);
        assert!(
            wait_for_active(&service),
            "registration did not complete (diag {:?})",
            service.take_diag(0)
        );
        let armed = pointer_activity().expect("witness after registration");
        assert!(!service.take_notify());
        assert_eq!(
            service.take_diag(0).map(|(_, diag)| diag.op),
            Some("register")
        );
        // Focus-follows-cursor on keeps the same registration and enables
        // the wake channel without advancing the witness.
        service.set_mode(true, true, 0, false);
        assert_eq!(pointer_activity(), Some(armed));
        assert!(!service.take_notify());
        // Suspend removes the registration synchronously (witness hidden
        // immediately) and reports the release.
        service.set_mode(true, false, 0, true);
        assert_eq!(pointer_activity(), None);
        assert!(!service.dead());
        let start = Instant::now();
        let mut released = false;
        while start.elapsed() < Duration::from_secs(3) {
            if let Some((_, diag)) = service.take_diag(0)
                && diag.op == "remove"
            {
                assert!(diag.ok, "release failed");
                released = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(released, "release outcome never reported");
        assert!(!service.needs_release());
        assert_eq!(pointer_activity(), None);
        // Rearm publishes a strictly newer generation: a baseline captured
        // before the suspension cannot alias it.
        service.set_mode(true, false, 0, false);
        assert!(wait_for_active(&service), "rearm did not register");
        let rearmed = pointer_activity().expect("witness after rearm");
        assert!(rearmed > armed, "{rearmed} !> {armed}");
        // Disable hides the witness and removes the registration.
        service.set_mode(false, false, 0, false);
        assert_eq!(pointer_activity(), None);
        // Drag-only demand registers on the real side thread without
        // publishing the witness or arming the FFC pending bit.
        service.set_mode(false, false, 1, false);
        assert!(
            wait_for_active(&service),
            "drag-only registration did not complete"
        );
        assert_eq!(pointer_activity(), None);
        assert!(service.test_claim_drag_notify(1));
        assert!(!service.test_claim_drag_notify(1));
        assert!(service.take_drag_notify());
        assert!(!service.take_notify());
        assert!(service.test_claim_drag_notify(1));
        // Disarm (END) clears the stale pending bit synchronously and the
        // side thread removes the registration.
        service.set_mode(false, false, 0, false);
        assert!(!service.take_drag_notify());
        assert!(!service.test_claim_drag_notify(1));
        let start = Instant::now();
        let mut removed = false;
        while start.elapsed() < Duration::from_secs(3) {
            if let Some((_, diag)) = service.take_diag(0)
                && diag.op == "remove"
            {
                assert!(diag.ok, "drag release failed");
                removed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(removed, "drag release outcome never reported");
        assert_eq!(pointer_activity(), None);
        service.stop();
        assert_eq!(pointer_activity(), None);
    }
}

// --------------------------------------------------------------------------
// Live probe (ignored by default): proves through the production side-thread
// path that `SetCursorPos` does not advance the Raw Input generation while a
// delivered mouse record does (liveness). It moves the real cursor, so it
// obeys the live-input safety boundary: the foreground window must resolve to
// this test process's own probe window immediately before every move, the
// cursor preimage is restored under the same gate, and any failed proof
// aborts before input instead of retrying elsewhere.
// --------------------------------------------------------------------------
#[cfg(test)]
mod live_probe {
    use super::*;
    use std::thread::sleep;

    /// One owned top-level probe window used only to prove test-owned
    /// foreground before the cursor is moved. It never registers Raw Input:
    /// the side-thread window is the single per-process target.
    struct ProbeWindow {
        hwnd: u64,
    }

    impl ProbeWindow {
        fn create() -> Option<Self> {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, RegisterClassW, WNDCLASSW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
                WS_VISIBLE,
            };
            let class = wide("OmniTilerRawPointerProbe");
            let title = wide("OmniTiler raw pointer probe");
            let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
            let mut cls: WNDCLASSW = unsafe { std::mem::zeroed() };
            cls.lpfnWndProc = Some(probe_wndproc);
            cls.hInstance = hinst;
            cls.lpszClassName = class.as_ptr();
            let atom = unsafe { RegisterClassW(&cls) };
            if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
                return None;
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    120,
                    120,
                    420,
                    260,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                return None;
            }
            pump_for(50);
            Some(Self {
                hwnd: hwnd as usize as u64,
            })
        }
    }

    impl Drop for ProbeWindow {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.hwnd as usize as HWND);
            }
        }
    }

    unsafe extern "system" fn probe_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// Restore the cursor preimage only while the probe window still holds
    /// the foreground in this process (the input-ownership invariant).
    struct CursorRestore {
        pre: (i32, i32),
        hwnd: u64,
        armed: bool,
    }

    impl Drop for CursorRestore {
        fn drop(&mut self) {
            if self.armed && owned_foreground(self.hwnd) {
                crate::ffi::input::set_cursor_pos(self.pre.0, self.pre.1);
            }
        }
    }

    fn owned_foreground(hwnd: u64) -> bool {
        crate::ffi::foreground_window() == hwnd
            && crate::ffi::window_pid(hwnd) == crate::ffi::current_process_id()
    }

    fn root_window(mut hwnd: u64) -> u64 {
        loop {
            let parent = crate::ffi::parent_of(hwnd);
            let next = if parent != 0 {
                parent
            } else {
                crate::ffi::owner_of(hwnd)
            };
            if next == 0 || next == hwnd {
                return hwnd;
            }
            hwnd = next;
        }
    }

    fn pump_for(millis: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(millis) {
            crate::ffi::drain_messages();
            sleep(Duration::from_millis(5));
        }
        crate::ffi::drain_messages();
    }

    fn wait_witness(timeout: Duration) -> Option<u64> {
        let start = Instant::now();
        loop {
            if let Some(generation) = pointer_activity() {
                return Some(generation);
            }
            if start.elapsed() >= timeout {
                return None;
            }
            pump_for(10);
        }
    }

    #[test]
    #[ignore = "live probe; moves the cursor only under a proven test-owned foreground"]
    fn live_set_cursor_pos_does_not_advance_raw_input_generation() {
        let _lock = super::SERVICE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let window = ProbeWindow::create().expect("probe window creation");
        let hwnd = window.hwnd;
        if !crate::ffi::set_foreground_window(hwnd) {
            panic!("refused: SetForegroundWindow failed; no input sent");
        }
        pump_for(150);
        if !owned_foreground(hwnd) {
            panic!(
                "refused: foreground {} is not the test-owned probe window; no input sent",
                crate::ffi::foreground_window()
            );
        }
        let pre = crate::ffi::cursor_pos().expect("live cursor readable");
        let mut restore = CursorRestore {
            pre,
            hwnd,
            armed: false,
        };
        // Two points inside the probe window, verified through
        // WindowFromPoint before any position write.
        let targets = [(250, 220), (330, 250)];
        for target in targets {
            let hit = crate::ffi::window_at_point(target.0, target.1);
            if hit == 0 || root_window(hit) != hwnd {
                panic!("refused: warp target point is not under the probe window; no input sent");
            }
        }
        let mut service = RawPointerService::start().unwrap_or_else(|| {
            panic!("refused: raw pointer service failed to start; no input sent")
        });
        service.set_mode(false, true, 0, false);
        let baseline = wait_witness(Duration::from_secs(2)).unwrap_or_else(|| {
            panic!("refused: raw pointer witness did not register; no input sent")
        });
        restore.armed = true;
        // Leg 1: a real position setter must not look like hardware input.
        for (index, target) in targets.into_iter().enumerate() {
            if !owned_foreground(hwnd) {
                panic!("refused: foreground changed before SetCursorPos leg; no input sent");
            }
            let hit = crate::ffi::window_at_point(target.0, target.1);
            if hit == 0 || root_window(hit) != hwnd {
                panic!("refused: SetCursorPos target is not under the probe window");
            }
            assert!(
                crate::ffi::set_cursor_pos(target.0, target.1),
                "SetCursorPos leg {index} failed"
            );
            pump_for(200);
        }
        let after_sets = pointer_activity().expect("witness installed");
        assert_eq!(
            after_sets, baseline,
            "SetCursorPos advanced the Raw Input generation (baseline {baseline}, after {after_sets})"
        );
        // Leg 2: witness liveness. Raw Input does not distinguish injected
        // from physical input, so this leg never claims hardware origin; it
        // proves the same side-thread handler that must see user motion
        // actually sees a delivered mouse record.
        assert!(
            owned_foreground(hwnd),
            "refused: foreground changed before synthetic leg"
        );
        let inserted = crate::ffi::input::send_mouse_move_relative(1, 0);
        assert!(
            inserted > 0,
            "synthetic move was not inserted; Raw Input witness liveness unproven"
        );
        pump_for(200);
        let after_inject = pointer_activity().expect("witness installed");
        println!(
            "raw-input witness: SetCursorPos gen {baseline} -> {after_sets} (unchanged); \
             synthetic move inserted={inserted}, gen {after_sets} -> {after_inject}"
        );
        assert!(
            after_inject > after_sets,
            "Raw Input witness did not observe injected motion \
             (gen {after_sets} -> {after_inject}); witness liveness unproven"
        );
        assert!(
            owned_foreground(hwnd),
            "probe ownership changed before teardown"
        );
        service.stop();
        assert_eq!(
            pointer_activity(),
            None,
            "witness stayed readable after shutdown"
        );
    }
}
