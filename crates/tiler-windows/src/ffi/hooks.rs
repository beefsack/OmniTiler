//! WinEvent hook ownership.
//!
//! `SetWinEventHook` takes no caller context, so the single `extern`
//! trampoline lives here and forwards to a process-global safe sink
//! installed by the owner loop. Hook handles are RAII: drop unhooks.
//! Event filtering (which edges become wakes) stays with the caller.

use std::os::windows::io::{AsRawHandle as _, OwnedHandle, RawHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW,
};

/// One delivered WinEvent, plain values only.
#[derive(Debug, Clone, Copy)]
pub struct WinEvent {
    pub event: u32,
    pub hwnd: u64,
    pub id_object: i32,
    pub thread: u32,
    pub time: u32,
}

/// Safe receiver for hook deliveries. Runs on the installing (loop)
/// thread while it pumps messages; implementations must follow the same
/// lock discipline as before (never hold owner locks across a pump).
pub trait WinEventSink: Send + Sync {
    fn on_win_event(&self, event: WinEvent);
}

fn global_sink() -> &'static Mutex<Option<Arc<dyn WinEventSink>>> {
    static SINK: OnceLock<Mutex<Option<Arc<dyn WinEventSink>>>> = OnceLock::new();
    SINK.get_or_init(|| Mutex::new(None))
}

/// Install the process-global hook-event sink (the owner loop calls this
/// once before installing its hooks; later installs replace it).
pub fn set_win_event_sink(sink: Arc<dyn WinEventSink>) {
    if let Ok(mut guard) = global_sink().lock() {
        *guard = Some(sink);
    }
}

unsafe extern "system" fn win_event_trampoline(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    thread: u32,
    time: u32,
) {
    let sink = global_sink().lock().ok().and_then(|guard| guard.clone());
    if let Some(sink) = sink {
        // The sink is safe caller code: a panic must never unwind across
        // the `extern` edge (fail closed, drop the event).
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.on_win_event(WinEvent {
                event,
                hwnd: hwnd as usize as u64,
                id_object,
                thread,
                time,
            });
        }));
    }
}

/// One installed WinEvent hook; drop unhooks. Confined to the installing
/// thread like before (the handle type is not `Send`/`Sync`).
pub struct WinEventHook {
    raw: HWINEVENTHOOK,
}

impl Drop for WinEventHook {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                UnhookWinEvent(self.raw);
            }
        }
    }
}

/// Install one out-of-context hook for `[event_min, event_max]`;
/// `None` when the API refuses it (the caller degrades, as before).
pub fn install_win_event_hook(event_min: u32, event_max: u32) -> Option<WinEventHook> {
    install_win_event_hook_for(event_min, event_max, 0)
}

/// PID-scoped install: only events from `pid` are delivered to the sink.
/// Thread scope stays all threads of that process (`idthread = 0`). The
/// existing all-process wrapper above is unchanged.
pub fn install_win_event_hook_for_pid(
    event_min: u32,
    event_max: u32,
    pid: u32,
) -> Option<WinEventHook> {
    install_win_event_hook_for(event_min, event_max, pid)
}

fn install_win_event_hook_for(event_min: u32, event_max: u32, pid: u32) -> Option<WinEventHook> {
    let raw = unsafe {
        SetWinEventHook(
            event_min,
            event_max,
            std::ptr::null_mut(),
            Some(win_event_trampoline),
            pid,
            0,
            windows_sys::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(WinEventHook { raw })
}

/// Bounded installation-ready handshake for the dedicated location
/// pump, waited on internally by [`LocationPump::start`] only. The
/// owner refuses the run on failure before its first read/dispatch, so
/// no geometry change can be missed between owner startup reads and
/// hook installation.
const LOCATION_READY_WAIT: Duration = Duration::from_secs(2);

/// Win32 object id for window-scoped events (`OBJID_WINDOW`).
const LOCATION_OBJID_WINDOW: i32 = 0;

/// Pure native shape rule for the location trampoline: only a real
/// `EVENT_OBJECT_LOCATIONCHANGE` with a non-null HWND and a window object
/// id is a geometry edge. Checked on plain callback values *before* any
/// shared lock, snapshot read, or owner signal, so menu/scrollbar/client
/// noise and null-HWND deliveries never reach the sink at all.
pub(crate) fn location_shape_accepted(event: u32, hwnd: u64, id_object: i32) -> bool {
    event == EVENT_OBJECT_LOCATIONCHANGE && hwnd != 0 && id_object == LOCATION_OBJID_WINDOW
}

thread_local! {
    /// Location sink for trampoline deliveries on this thread. Only
    /// the dedicated pump thread installs the location hook, and
    /// [`LocationPump::start`] initializes this slot from its sink
    /// argument on that thread; the slot is cleared before the thread
    /// exits, so no process-global retains the sink (and its
    /// owner-wake event `Arc`) after stop or a startup failure.
    static LOCATION_SINK: std::cell::RefCell<Option<Arc<dyn WinEventSink>>> =
        const { std::cell::RefCell::new(None) };
}

fn set_location_sink_on_current_thread(sink: Option<Arc<dyn WinEventSink>>) {
    LOCATION_SINK.with(|slot| *slot.borrow_mut() = sink);
}

/// Location-only trampoline. The shape check runs first on plain
/// values; rejected deliveries touch no sink slot and signal nothing.
/// Accepted edges forward to this thread's location sink under the
/// same panic containment as the main trampoline.
unsafe extern "system" fn location_trampoline(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    thread: u32,
    time: u32,
) {
    let hwnd_u64 = hwnd as usize as u64;
    if !location_shape_accepted(event, hwnd_u64, id_object) {
        return;
    }
    let sink = LOCATION_SINK
        .try_with(|slot| slot.borrow().clone())
        .ok()
        .flatten();
    if let Some(sink) = sink {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.on_win_event(WinEvent {
                event,
                hwnd: hwnd_u64,
                id_object,
                thread,
                time,
            });
        }));
    }
}

/// Install the single out-of-context location-only hook (all processes,
/// all threads) on the calling pump thread; `None` when refused. The
/// returned handle must be dropped (unhooked) on that same thread.
fn install_location_hook() -> Option<WinEventHook> {
    let raw = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            std::ptr::null_mut(),
            Some(location_trampoline),
            0,
            0,
            windows_sys::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(WinEventHook { raw })
}

/// Max messages the location pump dispatches in one
/// `drain_messages_bounded` pass before rechecking control at the
/// wait: a message flood cannot starve shutdown behind an unbounded
/// drain, and the bounded drain also rechecks the stop flag between
/// messages. Pairing note: `PeekMessageW` clears new-input bits
/// even for messages it does not remove, so stopping at this budget
/// can leave queued messages a plain flags-`0` wait would not
/// report; the location wait therefore uses `MWMO_INPUTAVAILABLE`
/// (see `pump::msg_wait_input_available`) instead.
const LOCATION_DRAIN_BUDGET: usize = 64;

struct LocationControl {
    event: OwnedHandle,
    stopping: AtomicBool,
}

impl LocationControl {
    fn new() -> Option<Self> {
        Some(Self {
            event: crate::ffi::create_auto_reset_event()?,
            stopping: AtomicBool::new(false),
        })
    }

    fn request_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = crate::ffi::signal_event(&self.event);
    }
}

/// Outcome of one location-pump wait+drain step (see
/// [`location_wait_and_drain_bounded`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocationPumpStep {
    /// Stop requested: the flag was already set before the wait, the
    /// control handle signaled, or the flag was observed during the
    /// drain. The caller breaks without re-waiting.
    Stop,
    /// The queue was ready and a bounded drain ran. A sent/system
    /// wake may leave no removable posted message for it to find.
    Message,
    Timeout,
    Failed,
}

/// One shared location-pump step: check the stop flag, wait on the
/// control event plus this thread's message queue with the dedicated
/// `MWMO_INPUTAVAILABLE` wait, then bounded-drain with the stop flag
/// as the (non-consuming) drain predicate. Production passes
/// `u32::MAX`; the regression test passes `0` to prove a backlog
/// left by a budget-exhausted drain is immediately ready again.
fn location_wait_and_drain_bounded(control: &LocationControl, timeout_ms: u32) -> LocationPumpStep {
    let stopping = || control.stopping.load(Ordering::SeqCst);
    if stopping() {
        return LocationPumpStep::Stop;
    }
    match crate::ffi::pump::msg_wait_input_available(&[control.event.as_raw_handle()], timeout_ms) {
        crate::ffi::MsgWaitOutcome::Signaled(_) => LocationPumpStep::Stop,
        crate::ffi::MsgWaitOutcome::Message => {
            if crate::ffi::drain_messages_bounded(&stopping, LOCATION_DRAIN_BUDGET) {
                LocationPumpStep::Stop
            } else {
                LocationPumpStep::Message
            }
        }
        crate::ffi::MsgWaitOutcome::Timeout => LocationPumpStep::Timeout,
        crate::ffi::MsgWaitOutcome::Failed => LocationPumpStep::Failed,
    }
}

/// Dedicated location pump thread: takes ownership of the location
/// sink (thread-local on this thread, cleared when it exits), primes
/// its message queue, installs the location-only hook, reports
/// readiness, then blocks in an infinite dedicated
/// `MsgWaitForMultipleObjectsEx` (`MWMO_INPUTAVAILABLE`) over the
/// control event plus its message queue (no timer, no poll). The
/// stop flag is checked before each wait and between dispatched messages.
/// A stop request sets the flag first, then signals the event to wake the
/// pump if it is blocked. The hook unhooks on this thread before exit.
fn location_pump_main(
    control: Arc<LocationControl>,
    sink: Arc<dyn WinEventSink>,
    ready: std::sync::mpsc::Sender<bool>,
) {
    set_location_sink_on_current_thread(Some(sink));
    crate::ffi::prime_thread_queue();
    let hook = install_location_hook();
    let _ = ready.send(hook.is_some());
    let Some(hook) = hook else {
        set_location_sink_on_current_thread(None);
        return;
    };
    loop {
        match location_wait_and_drain_bounded(&control, u32::MAX) {
            LocationPumpStep::Stop | LocationPumpStep::Failed => break,
            LocationPumpStep::Message | LocationPumpStep::Timeout => {}
        }
    }
    drop(hook);
    set_location_sink_on_current_thread(None);
}

/// Owner handle for exactly one dedicated location pump thread.
/// [`start`](Self::start) waits internally for installation readiness;
/// [`stop`](Self::stop) (and `Drop`) set the atomic stop flag, signal
/// the control event, and join, so the pump unhooks on its own thread
/// and never outlives the owner run.
pub struct LocationPump {
    control: Arc<LocationControl>,
    owner_wake: Arc<OwnedHandle>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LocationPump {
    /// Spawn the pump thread around the caller-owned owner wake event
    /// (the same auto-reset handle the location sink signals) and wait
    /// inside this call for its installation-ready report: `Some` only
    /// when the location hook installed on the pump thread. On spawn,
    /// install, or ready-timeout failure the thread is signaled and
    /// joined here — failure cleanup on the pump thread, which owns
    /// the sink thread-locally — before returning `None`; the caller
    /// decides whether that refuses the run.
    pub fn start(sink: Arc<dyn WinEventSink>, owner_wake: Arc<OwnedHandle>) -> Option<Self> {
        let control = Arc::new(LocationControl::new()?);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread_control = Arc::clone(&control);
        let thread = std::thread::Builder::new()
            .name("omnitiler-location".to_owned())
            .spawn(move || location_pump_main(thread_control, sink, ready_tx))
            .ok()?;
        if !matches!(ready_rx.recv_timeout(LOCATION_READY_WAIT), Ok(true)) {
            control.request_stop();
            let _ = thread.join();
            return None;
        }
        Some(Self {
            control,
            owner_wake,
            thread: Some(thread),
        })
    }

    /// Owner notification event for the outer wait: signaled (coalesced
    /// by the auto-reset event) by the location sink after each valid
    /// geometry edge is stashed.
    pub fn owner_raw(&self) -> RawHandle {
        self.owner_wake.as_raw_handle()
    }

    /// Stop the pump: set the atomic stop flag, signal the control
    /// event (waking the blocked wait), and join (the hook unhooks
    /// on the pump thread before it exits). Idempotent.
    pub fn stop(&mut self) {
        self.control.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LocationPump {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Bounded installation-ready handshake for the dedicated visibility
/// pump, waited on internally by [`VisibilityPump::start`] only. The
/// owner refuses the run on failure before its first read/dispatch, so
/// no visibility change can be missed between owner startup reads and
/// hook installation.
const VISIBILITY_READY_WAIT: Duration = Duration::from_secs(2);

/// Pure native shape rule for the visibility trampoline: only a real
/// `EVENT_OBJECT_SHOW`/`EVENT_OBJECT_HIDE` with a non-null HWND and a
/// window object id is a visibility edge. Checked on plain callback
/// values *before* any shared lock, snapshot read, generation bump, or
/// owner signal, so menu/scrollbar/client noise and null-HWND
/// deliveries never reach the sink at all.
pub(crate) fn visibility_shape_accepted(event: u32, hwnd: u64, id_object: i32) -> bool {
    matches!(event, EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE)
        && hwnd != 0
        && id_object == LOCATION_OBJID_WINDOW
}

thread_local! {
    /// Visibility sink for trampoline deliveries on this thread. Only
    /// the dedicated pump thread installs the visibility hook, and
    /// [`VisibilityPump::start`] initializes this slot from its sink
    /// argument on that thread; the slot is cleared before the thread
    /// exits, so no process-global retains the sink (and its
    /// owner-wake event `Arc`) after stop or a startup failure.
    static VISIBILITY_SINK: std::cell::RefCell<Option<Arc<dyn WinEventSink>>> =
        const { std::cell::RefCell::new(None) };
}

fn set_visibility_sink_on_current_thread(sink: Option<Arc<dyn WinEventSink>>) {
    VISIBILITY_SINK.with(|slot| *slot.borrow_mut() = sink);
}

#[cfg(test)]
pub(crate) fn set_visibility_sink_on_current_thread_for_test(sink: Option<Arc<dyn WinEventSink>>) {
    set_visibility_sink_on_current_thread(sink);
}

/// Visibility-only trampoline. The shape check runs first on plain
/// values; rejected deliveries touch no sink slot and signal nothing.
/// Accepted edges forward to this thread's visibility sink under the
/// same panic containment as the main trampoline.
unsafe extern "system" fn visibility_trampoline(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    thread: u32,
    time: u32,
) {
    let hwnd_u64 = hwnd as usize as u64;
    if !visibility_shape_accepted(event, hwnd_u64, id_object) {
        return;
    }
    let sink = VISIBILITY_SINK
        .try_with(|slot| slot.borrow().clone())
        .ok()
        .flatten();
    if let Some(sink) = sink {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink.on_win_event(WinEvent {
                event,
                hwnd: hwnd_u64,
                id_object,
                thread,
                time,
            });
        }));
    }
}

/// Install the single out-of-context visibility-only hook (all
/// processes, all threads) on the calling pump thread; `None` when
/// refused. The returned handle must be dropped (unhooked) on that
/// same thread.
fn install_visibility_hook() -> Option<WinEventHook> {
    let raw = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_SHOW.min(EVENT_OBJECT_HIDE),
            EVENT_OBJECT_SHOW.max(EVENT_OBJECT_HIDE),
            std::ptr::null_mut(),
            Some(visibility_trampoline),
            0,
            0,
            windows_sys::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(WinEventHook { raw })
}

/// Max messages the visibility pump dispatches in one
/// `drain_messages_bounded` pass before rechecking control at the
/// wait: a message flood cannot starve shutdown behind an unbounded
/// drain, and the bounded drain also rechecks the stop flag between
/// messages. Pairing note: `PeekMessageW` clears new-input bits
/// even for messages it does not remove, so stopping at this budget
/// can leave queued messages a plain flags-`0` wait would not
/// report; the visibility wait therefore uses `MWMO_INPUTAVAILABLE`
/// (see `pump::msg_wait_input_available`) instead.
const VISIBILITY_DRAIN_BUDGET: usize = LOCATION_DRAIN_BUDGET;

struct VisibilityControl {
    event: OwnedHandle,
    stopping: AtomicBool,
}

impl VisibilityControl {
    fn new() -> Option<Self> {
        Some(Self {
            event: crate::ffi::create_auto_reset_event()?,
            stopping: AtomicBool::new(false),
        })
    }

    fn request_stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = crate::ffi::signal_event(&self.event);
    }
}

/// Outcome of one visibility-pump wait+drain step (see
/// [`visibility_wait_and_drain_bounded`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisibilityPumpStep {
    /// Stop requested: the flag was already set before the wait, the
    /// control handle signaled, or the flag was observed during the
    /// drain. The caller breaks without re-waiting.
    Stop,
    /// The queue was ready and a bounded drain ran. A sent/system
    /// wake may leave no removable posted message for it to find.
    Message,
    Timeout,
    Failed,
}

/// One shared visibility-pump step: check the stop flag, wait on the
/// control event plus this thread's message queue with the dedicated
/// `MWMO_INPUTAVAILABLE` wait, then bounded-drain with the stop flag
/// as the (non-consuming) drain predicate. Production passes
/// `u32::MAX`; the regression test passes `0` to prove a backlog
/// left by a budget-exhausted drain is immediately ready again.
fn visibility_wait_and_drain_bounded(
    control: &VisibilityControl,
    timeout_ms: u32,
) -> VisibilityPumpStep {
    let stopping = || control.stopping.load(Ordering::SeqCst);
    if stopping() {
        return VisibilityPumpStep::Stop;
    }
    match crate::ffi::pump::msg_wait_input_available(&[control.event.as_raw_handle()], timeout_ms) {
        crate::ffi::MsgWaitOutcome::Signaled(_) => VisibilityPumpStep::Stop,
        crate::ffi::MsgWaitOutcome::Message => {
            if crate::ffi::drain_messages_bounded(&stopping, VISIBILITY_DRAIN_BUDGET) {
                VisibilityPumpStep::Stop
            } else {
                VisibilityPumpStep::Message
            }
        }
        crate::ffi::MsgWaitOutcome::Timeout => VisibilityPumpStep::Timeout,
        crate::ffi::MsgWaitOutcome::Failed => VisibilityPumpStep::Failed,
    }
}

/// Dedicated visibility pump thread: takes ownership of the
/// visibility sink (thread-local on this thread, cleared when it
/// exits), primes its message queue, installs the visibility-only
/// hook, reports readiness, then blocks in an infinite dedicated
/// `MsgWaitForMultipleObjectsEx` (`MWMO_INPUTAVAILABLE`) over the
/// control event plus its message queue (no timer, no poll). The
/// stop flag is checked before each wait and between dispatched
/// messages. A stop request sets the flag first, then signals the
/// event to wake the pump if it is blocked. The hook unhooks on
/// this thread before exit.
fn visibility_pump_main(
    control: Arc<VisibilityControl>,
    sink: Arc<dyn WinEventSink>,
    ready: std::sync::mpsc::Sender<bool>,
) {
    set_visibility_sink_on_current_thread(Some(sink));
    crate::ffi::prime_thread_queue();
    let hook = install_visibility_hook();
    let _ = ready.send(hook.is_some());
    let Some(hook) = hook else {
        set_visibility_sink_on_current_thread(None);
        return;
    };
    loop {
        match visibility_wait_and_drain_bounded(&control, u32::MAX) {
            VisibilityPumpStep::Stop | VisibilityPumpStep::Failed => break,
            VisibilityPumpStep::Message | VisibilityPumpStep::Timeout => {}
        }
    }
    drop(hook);
    set_visibility_sink_on_current_thread(None);
}

/// Owner handle for exactly one dedicated visibility pump thread.
/// [`start`](Self::start) waits internally for installation readiness;
/// [`stop`](Self::stop) (and `Drop`) set the atomic stop flag, signal
/// the control event, and join, so the pump unhooks on its own thread
/// and never outlives the owner run.
///
/// Visibility waits must never pump the owner queue: dispatched
/// SHOW/HIDE edges bump the visibility generation and hook queue, so the
/// in-flight apply fails its own freshness check and stops before its
/// focus and departure posts. Events therefore arrive on this side pump,
/// which signals the owner wake event instead.
pub struct VisibilityPump {
    control: Arc<VisibilityControl>,
    owner_wake: Arc<OwnedHandle>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl VisibilityPump {
    /// Spawn the pump thread around the caller-owned owner wake event
    /// (the same auto-reset handle the visibility sink signals) and wait
    /// inside this call for its installation-ready report: `Some` only
    /// when the visibility hook installed on the pump thread. On spawn,
    /// install, or ready-timeout failure the thread is signaled and
    /// joined here — failure cleanup on the pump thread, which owns
    /// the sink thread-locally — before returning `None`; the caller
    /// decides whether that refuses the run.
    pub fn start(sink: Arc<dyn WinEventSink>, owner_wake: Arc<OwnedHandle>) -> Option<Self> {
        let control = Arc::new(VisibilityControl::new()?);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread_control = Arc::clone(&control);
        let thread = std::thread::Builder::new()
            .name("omnitiler-visibility".to_owned())
            .spawn(move || visibility_pump_main(thread_control, sink, ready_tx))
            .ok()?;
        if !matches!(ready_rx.recv_timeout(VISIBILITY_READY_WAIT), Ok(true)) {
            control.request_stop();
            let _ = thread.join();
            return None;
        }
        Some(Self {
            control,
            owner_wake,
            thread: Some(thread),
        })
    }

    /// Owner notification event for the outer wait: signaled (coalesced
    /// by the auto-reset event) by the visibility sink after each valid
    /// visibility edge is stashed.
    pub fn owner_raw(&self) -> RawHandle {
        self.owner_wake.as_raw_handle()
    }

    /// Stop the pump: set the atomic stop flag, signal the control
    /// event (waking the blocked wait), and join (the hook unhooks
    /// on the pump thread before it exits). Idempotent.
    pub fn stop(&mut self) {
        self.control.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for VisibilityPump {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
pub(crate) fn drive_visibility_event(
    event: u32,
    hwnd: u64,
    id_object: i32,
    thread: u32,
    time: u32,
) {
    // Offline drive through the visibility trampoline: no hook is
    // installed, the fabricated handle is only converted to an id.
    unsafe {
        visibility_trampoline(
            std::ptr::null_mut(),
            event,
            hwnd as usize as HWND,
            id_object,
            0,
            thread,
            time,
        );
    }
}

#[cfg(test)]
pub(crate) fn drive_location_event(event: u32, hwnd: u64, id_object: i32, thread: u32, time: u32) {
    // Offline drive through the location trampoline: no hook is
    // installed, the fabricated handle is only converted to an id.
    unsafe {
        location_trampoline(
            std::ptr::null_mut(),
            event,
            hwnd as usize as HWND,
            id_object,
            0,
            thread,
            time,
        );
    }
}

/// Taskbar-scoped WinEvent queue: only the pid-scoped taskbar hooks below
/// push here (Explorer-owned create/destroy/show/hide/location traffic),
/// so game and app windows never appear. Plain values, same lock
/// discipline as the main queue (never held across a message pump).
/// Storage itself is bounded ([`TASKBAR_DRAIN_CAP`]): the push path drops
/// excess and records coalesced overflow, so no backlog can accumulate
/// between drains.
#[cfg(not(test))]
fn taskbar_queue() -> &'static Mutex<TaskbarQueue> {
    static QUEUE: OnceLock<Mutex<TaskbarQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(TaskbarQueue::new()))
}

#[cfg(test)]
thread_local! {
    static TEST_TASKBAR_QUEUE: Arc<Mutex<TaskbarQueue>> = Arc::new(Mutex::new(TaskbarQueue::new()));
}

/// Test storage for [`taskbar_queue`]: each test thread owns its queue, so
/// parallel drain tests never observe each other's edges. Push/take/drain
/// code is unchanged and runs the production path.
#[cfg(test)]
fn taskbar_queue() -> Arc<Mutex<TaskbarQueue>> {
    TEST_TASKBAR_QUEUE.with(Arc::clone)
}

/// Max retained taskbar events: overflow coalesces to the overflow flag
/// (sheer volume is itself change) at enqueue time, so the queue never
/// grows without bound and validation stays bounded.
pub const TASKBAR_DRAIN_CAP: usize = 64;

/// Bounded taskbar-event store: at most [`TASKBAR_DRAIN_CAP`] retained
/// events plus one coalesced-overflow bit. Pure push/take logic so the cap
/// and clean-take contract unit-test without globals.
struct TaskbarQueue {
    events: Vec<WinEvent>,
    overflowed: bool,
}

impl TaskbarQueue {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            overflowed: false,
        }
    }

    fn push(&mut self, event: WinEvent) {
        if self.events.len() < TASKBAR_DRAIN_CAP {
            self.events.push(event);
        } else {
            self.overflowed = true;
        }
    }

    fn take(&mut self) -> (Vec<WinEvent>, bool) {
        (
            std::mem::take(&mut self.events),
            std::mem::replace(&mut self.overflowed, false),
        )
    }
}

/// Taskbar-scope trampoline: routes pid-filtered Explorer events to the
/// taskbar queue only. Shape filtering (window-object ids) lives once with
/// the product drain; this stays a plain bounded push with the same
/// panic containment as the main trampoline, and it runs solely for
/// Explorer-delivered events, never for game or app traffic.
unsafe extern "system" fn taskbar_trampoline(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    thread: u32,
    time: u32,
) {
    // No sink callback runs here, so nothing unwinds across the `extern`
    // edge; lock poison drops the event (fail closed).
    if let Ok(mut guard) = taskbar_queue().lock() {
        guard.push(WinEvent {
            event,
            hwnd: hwnd as usize as u64,
            id_object,
            thread,
            time,
        });
    }
}

/// Install one out-of-context pid-scoped hook routing to the taskbar queue;
/// `None` when the API refuses it (the caller degrades to broadcast-only
/// invalidation, as before). Scope is fixed at install: the caller
/// reinstalls on Explorer identity change.
pub fn install_taskbar_hook(event_min: u32, event_max: u32, pid: u32) -> Option<WinEventHook> {
    let raw = unsafe {
        SetWinEventHook(
            event_min,
            event_max,
            std::ptr::null_mut(),
            Some(taskbar_trampoline),
            pid,
            0,
            windows_sys::Win32::UI::WindowsAndMessaging::WINEVENT_OUTOFCONTEXT,
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(WinEventHook { raw })
}

/// Take queued taskbar-scope events (consumed once by the loop drain).
/// Returns the retained batch plus whether enqueue-time overflow coalesced:
/// the caller treats overflow as change. The take always empties the store,
/// so no stale backlog survives a drain.
pub fn take_taskbar_events() -> (Vec<WinEvent>, bool) {
    taskbar_queue()
        .lock()
        .map(|mut queue| queue.take())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn drive_taskbar_event(event: u32, hwnd: u64, id_object: i32, thread: u32, time: u32) {
    // Offline drive through the taskbar trampoline: no hook is installed,
    // the fabricated handle is only converted to an id, never dereferenced.
    // Populates the taskbar queue without touching the global sink, so
    // product-drain tests stay hermetic under parallel execution.
    unsafe {
        taskbar_trampoline(
            std::ptr::null_mut(),
            event,
            hwnd as usize as HWND,
            id_object,
            0,
            thread,
            time,
        );
    }
}

#[cfg(test)]
fn drive_win_event(event: u32, hwnd: u64, id_object: i32, thread: u32, time: u32) {
    // Offline drive through the real trampoline: no hook is installed, the
    // fabricated handle is only converted to an id, never dereferenced.
    unsafe {
        win_event_trampoline(
            std::ptr::null_mut(),
            event,
            hwnd as usize as HWND,
            id_object,
            0,
            thread,
            time,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Record {
        events: Mutex<Vec<WinEvent>>,
    }

    impl WinEventSink for Record {
        fn on_win_event(&self, event: WinEvent) {
            self.events.lock().expect("record lock").push(event);
        }
    }

    struct Panic;

    impl WinEventSink for Panic {
        fn on_win_event(&self, _event: WinEvent) {
            panic!("sink boom");
        }
    }

    #[test]
    fn trampoline_forwards_values_and_contains_sink_panic() {
        let record = Arc::new(Record {
            events: Mutex::new(Vec::new()),
        });
        set_win_event_sink(record.clone());
        drive_win_event(0x8005, 0x1234, 7, 42, 99);
        let events = record.events.lock().expect("record lock");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, 0x8005);
        assert_eq!(events[0].hwnd, 0x1234);
        assert_eq!(events[0].id_object, 7);
        assert_eq!(events[0].thread, 42);
        assert_eq!(events[0].time, 99);
        drop(events);
        // A panicking sink must not unwind across the `extern` edge: the
        // drive returns normally and the event is dropped.
        set_win_event_sink(Arc::new(Panic));
        drive_win_event(0x8005, 0x1234, 7, 42, 99);
        set_win_event_sink(record);
    }

    fn taskbar_event(hwnd: u64) -> WinEvent {
        WinEvent {
            event: 0x8000,
            hwnd,
            id_object: 0,
            thread: 11,
            time: 1,
        }
    }

    #[test]
    fn taskbar_queue_bounds_storage_and_coalesces_overflow() {
        // Local pure fixture: no globals, so parallel tests cannot race.
        // Producer-shaped burst: cap plus excess pushes.
        let mut queue = TaskbarQueue::new();
        for hwnd in 0..(TASKBAR_DRAIN_CAP as u64 + 10) {
            queue.push(taskbar_event(1000 + hwnd));
        }
        // First take returns exactly the cap plus the overflow bit.
        let (batch, overflowed) = queue.take();
        assert_eq!(batch.len(), TASKBAR_DRAIN_CAP);
        assert!(overflowed);
        assert_eq!(batch[0].hwnd, 1000);
        assert_eq!(
            batch[TASKBAR_DRAIN_CAP - 1].hwnd,
            1000 + TASKBAR_DRAIN_CAP as u64 - 1
        );
        // Second take is clean: no stale backlog survives a drain.
        let (again, overflowed) = queue.take();
        assert!(again.is_empty());
        assert!(!overflowed);
        // The store stays usable after overflow.
        queue.push(taskbar_event(2000));
        let (batch, overflowed) = queue.take();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].hwnd, 2000);
        assert!(!overflowed);
    }

    #[test]
    fn taskbar_queue_without_overflow_takes_clean() {
        let mut queue = TaskbarQueue::new();
        queue.push(taskbar_event(3000));
        queue.push(taskbar_event(3001));
        let (batch, overflowed) = queue.take();
        assert_eq!(batch.len(), 2);
        assert!(!overflowed);
        let (again, overflowed) = queue.take();
        assert!(again.is_empty());
        assert!(!overflowed);
    }

    #[test]
    fn taskbar_concurrent_producers_stay_isolated() {
        // Intended test contract: each test thread's injected taskbar traffic
        // is visible only to that thread's drain, so parallel pager tests
        // never steal or pollute each other's edges. All producers stage
        // before any consumer drains (barrier), which is deterministic: on a
        // single shared queue exactly one consumer would take the whole
        // burst and every assertion below would fail.
        use std::sync::{Arc, Barrier};
        const THREADS: usize = 8;
        const PER_THREAD: u64 = 5;
        let _ = super::take_taskbar_events();
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                let barrier = barrier.clone();
                std::thread::spawn(move || -> Result<(), String> {
                    let base = 50_000 + (t as u64) * 1_000;
                    for i in 0..PER_THREAD {
                        super::drive_taskbar_event(0x8000, base + i, 0, 11, 1);
                    }
                    barrier.wait();
                    let (batch, overflowed) = super::take_taskbar_events();
                    if overflowed {
                        return Err(format!("thread {t}: unexpected overflow"));
                    }
                    if batch.len() as u64 != PER_THREAD {
                        return Err(format!(
                            "thread {t}: took {} of {PER_THREAD} staged events",
                            batch.len()
                        ));
                    }
                    for (i, event) in batch.iter().enumerate() {
                        let want = super::WinEvent {
                            event: 0x8000,
                            hwnd: base + i as u64,
                            id_object: 0,
                            thread: 11,
                            time: 1,
                        };
                        if event.event != want.event
                            || event.hwnd != want.hwnd
                            || event.id_object != want.id_object
                            || event.thread != want.thread
                            || event.time != want.time
                        {
                            return Err(format!("thread {t}: position {i} carries {event:?}"));
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        for (t, handle) in handles.into_iter().enumerate() {
            let outcome = handle.join().expect("worker thread must join");
            assert!(outcome.is_ok(), "worker {t}: {}", outcome.unwrap_err());
        }
    }

    #[test]
    fn taskbar_callback_route_preserves_fields_and_cap() {
        // The isolated queue still runs the production callback route
        // (trampoline push, bounded store, take oracle): every field
        // survives, overflow coalesces at the cap, and the take stays clean.
        let _ = super::take_taskbar_events();
        for i in 0..(super::TASKBAR_DRAIN_CAP as u64 + 10) {
            super::drive_taskbar_event(0x8005, 7000 + i, 0, 42, 7);
        }
        let (batch, overflowed) = super::take_taskbar_events();
        assert_eq!(batch.len(), super::TASKBAR_DRAIN_CAP);
        assert!(overflowed);
        assert_eq!(batch[0].hwnd, 7000);
        assert_eq!(
            batch[super::TASKBAR_DRAIN_CAP - 1].hwnd,
            7000 + super::TASKBAR_DRAIN_CAP as u64 - 1
        );
        for event in &batch {
            assert_eq!(event.event, 0x8005);
            assert_eq!(event.id_object, 0);
            assert_eq!(event.thread, 42);
            assert_eq!(event.time, 7);
        }
        let (again, overflowed) = super::take_taskbar_events();
        assert!(again.is_empty());
        assert!(!overflowed);
    }

    #[test]
    fn location_trampoline_drops_bad_shape_before_sink() {
        // Native shape routing: null HWND, non-window object ids, and
        // non-location events are dropped by the pure shape rule before
        // any sink access, so the recording sink stays empty. A valid
        // window-scoped location edge forwards every field unchanged.
        // Values use the imported constant so they cannot drift.
        let record = Arc::new(Record {
            events: Mutex::new(Vec::new()),
        });
        set_location_sink_on_current_thread(Some(record.clone()));
        super::drive_location_event(EVENT_OBJECT_LOCATIONCHANGE, 0, 0, 42, 7);
        super::drive_location_event(EVENT_OBJECT_LOCATIONCHANGE, 0x1234, 1, 42, 7);
        super::drive_location_event(EVENT_OBJECT_LOCATIONCHANGE, 0x1234, -3, 42, 7);
        super::drive_location_event(0x8005, 0x1234, 0, 42, 7);
        assert!(
            record.events.lock().expect("record lock").is_empty(),
            "bad shape must never reach the sink"
        );
        super::drive_location_event(EVENT_OBJECT_LOCATIONCHANGE, 0x1234, 0, 42, 7);
        let events = record.events.lock().expect("record lock");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, EVENT_OBJECT_LOCATIONCHANGE);
        assert_eq!(events[0].hwnd, 0x1234);
        assert_eq!(events[0].id_object, 0);
        assert_eq!(events[0].thread, 42);
        assert_eq!(events[0].time, 7);
    }

    #[test]
    fn location_input_available_wait_drains_aged_backlog() {
        // Stage one more post than the first pass can drain. PeekMessageW
        // clears the new-input bits, so a flags-0 wait would report Timeout
        // on step 2 despite the queued message. No post or signal occurs
        // between steps, and step 3 confirms the queue is empty.
        let worker = std::thread::spawn(|| {
            use windows_sys::Win32::System::Threading::GetCurrentThreadId;
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};

            crate::ffi::prime_thread_queue();
            let control = LocationControl::new().expect("control event");
            let thread_id = unsafe { GetCurrentThreadId() };
            for _ in 0..=LOCATION_DRAIN_BUDGET {
                assert_ne!(unsafe { PostThreadMessageW(thread_id, WM_USER, 0, 0) }, 0);
            }
            assert_eq!(
                location_wait_and_drain_bounded(&control, 0),
                LocationPumpStep::Message
            );
            assert_eq!(
                location_wait_and_drain_bounded(&control, 0),
                LocationPumpStep::Message
            );
            assert_eq!(
                location_wait_and_drain_bounded(&control, 0),
                LocationPumpStep::Timeout
            );
        });
        worker.join().unwrap();
    }

    #[test]
    fn visibility_trampoline_drops_bad_shape_before_sink() {
        // Native shape routing (mirrors location): null HWND,
        // non-window object ids, and non-visibility events are dropped
        // by the pure shape rule before any sink access, so the
        // recording sink stays empty. Valid window-scoped SHOW and
        // HIDE edges forward every field unchanged, in delivery order.
        let record = Arc::new(Record {
            events: Mutex::new(Vec::new()),
        });
        set_visibility_sink_on_current_thread(Some(record.clone()));
        super::drive_visibility_event(EVENT_OBJECT_SHOW, 0, 0, 42, 7);
        super::drive_visibility_event(EVENT_OBJECT_HIDE, 0, 0, 42, 7);
        super::drive_visibility_event(EVENT_OBJECT_SHOW, 0x1234, 1, 42, 7);
        super::drive_visibility_event(EVENT_OBJECT_HIDE, 0x1234, -3, 42, 7);
        super::drive_visibility_event(0x8005, 0x1234, 0, 42, 7);
        super::drive_visibility_event(EVENT_OBJECT_LOCATIONCHANGE, 0x1234, 0, 42, 7);
        assert!(
            record.events.lock().expect("record lock").is_empty(),
            "bad shape must never reach the sink"
        );
        super::drive_visibility_event(EVENT_OBJECT_SHOW, 0x1234, 0, 42, 7);
        super::drive_visibility_event(EVENT_OBJECT_HIDE, 0x1234, 0, 43, 8);
        let events = record.events.lock().expect("record lock");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event, EVENT_OBJECT_SHOW);
        assert_eq!(events[1].event, EVENT_OBJECT_HIDE);
        for event in events.iter() {
            assert_eq!(event.hwnd, 0x1234);
            assert_eq!(event.id_object, 0);
        }
        assert_eq!((events[0].thread, events[0].time), (42, 7));
        assert_eq!((events[1].thread, events[1].time), (43, 8));
        // The owner trampoline route stays separate: driving the main
        // trampoline must not reach this thread's visibility sink.
        drop(events);
        super::drive_win_event(EVENT_OBJECT_SHOW, 0x1234, 0, 42, 7);
        assert_eq!(
            record.events.lock().expect("record lock").len(),
            2,
            "owner trampoline must not feed the visibility sink slot"
        );
        set_visibility_sink_on_current_thread(None);
    }

    #[test]
    fn visibility_input_available_wait_drains_aged_backlog() {
        // Same bounded-drain pairing as location: stage one more post
        // than the first pass can drain; the MWMO_INPUTAVAILABLE wait
        // reports the aged backlog on step 2 despite PeekMessageW
        // clearing new-input bits, and step 3 confirms the queue is
        // empty. No post or signal occurs between steps.
        let worker = std::thread::spawn(|| {
            use windows_sys::Win32::System::Threading::GetCurrentThreadId;
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_USER};

            crate::ffi::prime_thread_queue();
            let control = VisibilityControl::new().expect("control event");
            let thread_id = unsafe { GetCurrentThreadId() };
            for _ in 0..=VISIBILITY_DRAIN_BUDGET {
                assert_ne!(unsafe { PostThreadMessageW(thread_id, WM_USER, 0, 0) }, 0);
            }
            assert_eq!(
                visibility_wait_and_drain_bounded(&control, 0),
                VisibilityPumpStep::Message
            );
            assert_eq!(
                visibility_wait_and_drain_bounded(&control, 0),
                VisibilityPumpStep::Message
            );
            assert_eq!(
                visibility_wait_and_drain_bounded(&control, 0),
                VisibilityPumpStep::Timeout
            );
        });
        worker.join().unwrap();
    }
}
