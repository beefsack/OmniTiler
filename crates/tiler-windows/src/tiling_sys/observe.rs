#![forbid(unsafe_code)]
use super::*;

// Win32 object id for window-scoped events (filters out menu/scrollbar noise).
const OBJID_WINDOW: i32 = 0;

// Hook delivery: owner-thread out-of-context callbacks (foreground,
// movesize, create/destroy) run on the installing (loop)
// thread while it pumps messages, sharing one queue lock under a
// strict invariant - the loop never holds it across a message pump -
// and taking it blocking (never try_lock-and-drop, lossless).
// Locationchange and window-scoped SHOW/HIDE are the exceptions: they
// run on dedicated pump threads into per-run private inboxes
// (see `promote_location_inbox` / `promote_visibility_stash`), promoted
// into this same queue only in `run_loop` immediately before the
// consuming drain, so a side-thread edge can never abort an in-flight
// apply batch through the hook-pending guard.
//
// Visibility generation: every window-scoped SHOW/HIDE notification
// bumps a bounded process-global counter at sink dispatch on the
// visibility pump thread, alongside stashing the `Wake` edge in the
// private inbox (never the owner hook queue). The joint visibility
// batch compares this counter across its wait to decide `Notified`
// (re-snapshot) versus `Unrelated` (wait again on the same fixed
// deadline): state alone confirms, never the event. Unrelated hook
// edges never bump it, so they can neither confirm nor reset the
// deadline nor spin the wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HookCause {
    Foreground,
    Visibility,
    Other,
    Unknown,
}

impl HookCause {
    /// Closed trace vocabulary for hook invalidation causes. No HWND,
    /// titles, or identity: counts only.
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Visibility => "visibility",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }
}

/// Delivery-time read attached to one queued wake edge. `Unknown` means no
/// usable read (destroy, unreadable, or double-absent); `DeliveryRead`
/// carries the pid plus the visible-membership tag as observed when the
/// out-of-context callback delivered, before the owner drain. Delivery can
/// predate HWND reuse, so this never proves the original generation and
/// never decides gates, membership, or causality: it is a diagnostic hint
/// the drain-time join validates against current member state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DeliverySnapshot {
    Unknown,
    DeliveryRead {
        pid: Option<u32>,
        tag: Option<String>,
    },
}

impl DeliverySnapshot {
    pub(super) const fn as_str(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::DeliveryRead { .. } => "delivery-read",
        }
    }

    pub(super) fn has_tag(&self) -> bool {
        matches!(self, Self::DeliveryRead { tag: Some(_), .. })
    }
}

/// One preserved window wake edge: the exact native event plus a
/// delivery-time HWND read. `cause` keeps the unchanged gate vocabulary
/// (foreground/visibility/other/unknown); `event` keeps the exact kind
/// (create vs destroy vs location) and `delivery` keeps the uncertain
/// delivery read. Destroy always reads `Unknown`: the window is gone and
/// the number may already be reused, so a delivery read must never bind the
/// edge to a new generation. `thread`/`time` ride along for exactness and
/// never enter product logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WakeEdge {
    pub hwnd: isize,
    pub cause: HookCause,
    pub event: u32,
    pub id_object: i32,
    pub thread: u32,
    pub time: u32,
    /// Callback-time monotonic stamp (same `mono_ms` basis as log rows):
    /// when the out-of-context hook callback queued this edge. Primitive
    /// metadata only: the callback never logs. Joins the deferred-vs-delayed
    /// question at the drain, never a causal claim on its own.
    pub queued_mono_ms: u64,
    pub delivery: DeliverySnapshot,
}

impl WakeEdge {
    pub(super) fn kind_str(&self) -> &'static str {
        edge_kind_str(self.event)
    }

    #[cfg(test)]
    pub(super) fn test(hwnd: isize, cause: HookCause) -> Self {
        let event = match cause {
            HookCause::Foreground => EVENT_SYSTEM_FOREGROUND,
            HookCause::Visibility => EVENT_OBJECT_SHOW,
            HookCause::Other => EVENT_OBJECT_LOCATIONCHANGE,
            HookCause::Unknown => 0x800A,
        };
        Self {
            hwnd,
            cause,
            event,
            id_object: OBJID_WINDOW,
            thread: 0,
            time: 0,
            queued_mono_ms: 0,
            delivery: DeliverySnapshot::Unknown,
        }
    }

    #[cfg(test)]
    pub(super) fn test_with_event(hwnd: isize, event: u32, delivery: DeliverySnapshot) -> Self {
        Self {
            hwnd,
            cause: wake_cause(event),
            event,
            id_object: OBJID_WINDOW,
            thread: 7,
            time: 9,
            queued_mono_ms: 0,
            delivery,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum HookEvent {
    Wake(WakeEdge),
    /// Esc sequence captured at WinEvent delivery time in the event
    /// callback, carried to START. The pump only carries it to the START
    /// snapshot and never re-reads it later, so an Esc that arrives
    /// between the real START and the owner drain still latches (mirrors
    /// the KDE Finish pointer on MoveSizeEnd).
    MoveSizeStart(isize, u64),
    /// Release cursor captured at WinEvent delivery time in the event
    /// callback, carried to settle. `None` when the read failed: settle
    /// routes cursor-less moves as no-change. Captured here (the KDE Finish
    /// pointer), never re-read later on the pump. The END-time Esc sequence
    /// rides along so a physical Esc AFTER the END (before the owner drain)
    /// can never cancel the completed drop: settle latches ended gestures
    /// only when the END snapshot differs from START.
    MoveSizeEnd(isize, Option<(i32, i32)>, u64),
}

#[cfg(not(test))]
pub(super) fn hook_queue() -> &'static Mutex<Vec<HookEvent>> {
    static QUEUE: OnceLock<Mutex<Vec<HookEvent>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(test)]
thread_local! {
    static TEST_HOOK_QUEUE: std::sync::Arc<Mutex<Vec<HookEvent>>> =
        std::sync::Arc::new(Mutex::new(Vec::new()));
}

/// Test storage for [`hook_queue`]: each test thread owns its queue, so
/// parallel drain tests never observe each other's edges.
#[cfg(test)]
pub(super) fn hook_queue() -> std::sync::Arc<Mutex<Vec<HookEvent>>> {
    TEST_HOOK_QUEUE.with(std::sync::Arc::clone)
}

/// Bounded window-visibility generation bumped once per window-scoped
/// SHOW/HIDE dispatch on the dedicated visibility pump thread. The
/// counter lives on the per-run [`VisibilityEventSink`] (shared
/// `Arc<AtomicU64>`), so producer and waiter always read one counter
/// without a process global; it wraps silently on overflow: only
/// inequality across one wait is ever read, never an absolute value.
/// `VisibilityEventSink::promoted_generation` records the generation
/// value drained at the last promotion, and the difference decides
/// whether visibility edges sit unpromoted in the private inbox - the
/// race-safe outer pending check (`VisibilityEventSink::has_pending_edges`).
/// The generation itself is never drained and carries no payload, so
/// unrelated edges stay queued for the outer loop and intake /
/// reconcile never run reentrantly inside a batch wait.
#[cfg(test)]
/// Test seam: install `sink` on this thread for the visibility
/// trampoline drive helper (production install is via
/// `VisibilityPump::start` on the pump thread).
pub(super) fn set_visibility_sink_for_test(
    sink: Option<std::sync::Arc<dyn crate::ffi::WinEventSink>>,
) {
    crate::ffi::hooks::set_visibility_sink_on_current_thread_for_test(sink);
}

fn push_hook(event: HookEvent) {
    if let Ok(mut queue) = hook_queue().lock() {
        queue.push(event);
    }
}

/// Trace-only opt-in for journey capture. Set once from the owner
/// `--trace` flag before hooks install; the callback checks it before
/// pushing (no switch hook installed when off, so no switch delivery at
/// all by default).
#[cfg(not(test))]
static SWITCH_DIAG_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Sampled delivery snapshot the owner publishes for the callback:
/// last assigned command sequence (`0` before the first dispatch) plus
/// the current core revision after the latest delivery. Same pumped thread,
/// plain `u64`s, no core lock.
#[cfg(not(test))]
static PUBLISHED_JOURNEY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(not(test))]
static PUBLISHED_JOURNEY_REV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Bounded-queue overflow count: edges dropped because the journey queue
/// was full. Folded into the drain `omitted`, never silent.
#[cfg(not(test))]
static JOURNEY_DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    static TEST_SWITCH_DIAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_PUBLISHED_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_PUBLISHED_REV: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_JOURNEY_DROPPED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(not(test))]
pub(super) fn set_switch_diag_enabled(enabled: bool) {
    SWITCH_DIAG_ENABLED.store(enabled, std::sync::atomic::Ordering::SeqCst);
}
#[cfg(test)]
pub(super) fn set_switch_diag_enabled(enabled: bool) {
    TEST_SWITCH_DIAG.with(|v| v.set(enabled));
}

#[cfg(not(test))]
pub(super) fn switch_diag_enabled() -> bool {
    SWITCH_DIAG_ENABLED.load(std::sync::atomic::Ordering::SeqCst)
}
#[cfg(test)]
pub(super) fn switch_diag_enabled() -> bool {
    TEST_SWITCH_DIAG.with(|v| v.get())
}

/// Owner publish of the delivery snapshot. Called before any pump that
/// can deliver journey callbacks: per turn plus immediately after each
/// core delivery. Trace-gated by the caller.
pub(super) fn publish_journey_snapshot(command_seq: u64, core_revision: u64) {
    #[cfg(not(test))]
    {
        PUBLISHED_JOURNEY_SEQ.store(command_seq, std::sync::atomic::Ordering::SeqCst);
        PUBLISHED_JOURNEY_REV.store(core_revision, std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(test)]
    {
        TEST_PUBLISHED_SEQ.with(|v| v.set(command_seq));
        TEST_PUBLISHED_REV.with(|v| v.set(core_revision));
    }
}

/// Callback-side sample of the last published snapshot. Same pumped
/// thread as the publisher; current at delivery, never proof of
/// generation-time order.
fn journey_snapshot() -> (u64, u64) {
    #[cfg(not(test))]
    {
        (
            PUBLISHED_JOURNEY_SEQ.load(std::sync::atomic::Ordering::SeqCst),
            PUBLISHED_JOURNEY_REV.load(std::sync::atomic::Ordering::SeqCst),
        )
    }
    #[cfg(test)]
    {
        (
            TEST_PUBLISHED_SEQ.with(|v| v.get()),
            TEST_PUBLISHED_REV.with(|v| v.get()),
        )
    }
}

fn note_journey_dropped(count: u64) {
    #[cfg(not(test))]
    {
        JOURNEY_DROPPED.fetch_add(count, std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(test)]
    {
        TEST_JOURNEY_DROPPED.with(|v| v.set(v.get().saturating_add(count)));
    }
}

/// Take-and-reset of the bounded-queue overflow count.
pub(super) fn take_journey_dropped() -> u64 {
    #[cfg(not(test))]
    {
        JOURNEY_DROPPED.swap(0, std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(test)]
    {
        TEST_JOURNEY_DROPPED.with(|v| {
            let count = v.get();
            v.set(0);
            count
        })
    }
}

/// Pure switch filter: only START/END become diagnostic edges. Checked
/// before (and independently of) the window-object wake rule, since switch
/// events are system-scoped, never wakes, never gates.
pub(super) fn is_switch_event(event: u32) -> bool {
    matches!(event, EVENT_SYSTEM_SWITCHSTART | EVENT_SYSTEM_SWITCHEND)
}

/// Trace-only switch hook range: installed only when tracing, so a default
/// run adds no hook. Foreground rides its always-installed product hook.
pub(super) fn switch_hook_range(trace: bool) -> Option<(u32, u32)> {
    trace.then_some((EVENT_SYSTEM_SWITCHSTART, EVENT_SYSTEM_SWITCHEND))
}

/// Exact journey kind vocabulary for trace-only rows.
pub(super) fn switch_kind_str(event: u32) -> &'static str {
    if event == EVENT_SYSTEM_SWITCHSTART {
        "switchstart"
    } else if event == EVENT_SYSTEM_SWITCHEND {
        "switchend"
    } else if event == EVENT_SYSTEM_FOREGROUND {
        "foreground"
    } else {
        "unknown"
    }
}

/// One recorded journey delivery in callback order (SWITCHSTART/SWITCHEND
/// plus a trace-only duplicate of each FOREGROUND delivery; array order
/// is callback order). Plain values only: the event HWND, its owning
/// pid/tid (`0` when unreadable), the callback event thread/time, the
/// queueing timestamp, the foreground observed in the callback, and the
/// sampled command sequence plus core revision at delivery. Never wakes,
/// never gates, never enters core/focus/memory decisions. An END with no
/// preceding START records as-is; no pairing, no cancellation inferred.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SwitchEdge {
    pub hwnd: u64,
    pub event: u32,
    pub source_pid: u32,
    pub source_tid: u32,
    pub thread: u32,
    pub time: u32,
    pub queued_mono_ms: u64,
    pub observed_foreground_at_delivery: u64,
    pub observed_command_seq_at_delivery: u64,
    pub observed_core_revision_at_delivery: u64,
}

#[cfg(not(test))]
fn switch_queue() -> &'static Mutex<Vec<SwitchEdge>> {
    static QUEUE: OnceLock<Mutex<Vec<SwitchEdge>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(test)]
thread_local! {
    static TEST_SWITCH_QUEUE: std::sync::Arc<Mutex<Vec<SwitchEdge>>> =
        std::sync::Arc::new(Mutex::new(Vec::new()));
}

/// Test storage for [`switch_queue`]: each test thread owns its queue, so
/// parallel switch tests never observe each other's edges.
#[cfg(test)]
fn switch_queue() -> std::sync::Arc<Mutex<Vec<SwitchEdge>>> {
    TEST_SWITCH_QUEUE.with(std::sync::Arc::clone)
}

pub(super) fn push_switch(edge: SwitchEdge) {
    if let Ok(mut queue) = switch_queue().lock() {
        if queue.len() >= MAX_JOURNEY_QUEUE {
            drop(queue);
            note_journey_dropped(1);
            return;
        }
        queue.push(edge);
    }
}

/// Consuming take of queued SWITCH edges. Called only on natural owner
/// turns (never arms a wait, never wakes); the take always empties the
/// store so no stale backlog survives a drain.
pub(super) fn take_switch_edges() -> Vec<SwitchEdge> {
    switch_queue()
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default()
}

/// Max SWITCH edges retained per trace-only diagnostic emission. Excess
/// folds into an honest omitted count, never a silent drop.
pub(super) const MAX_SWITCH_TRACE_EDGES: usize = 32;

/// Max journey edges queued. Beyond this the push drops the incoming edge
/// and counts it via [`take_journey_dropped`], so omitted rows never
/// masquerade as full evidence.
pub(super) const MAX_JOURNEY_QUEUE: usize = 128;

/// Record one journey delivery: source pid/tid plus the foreground and
/// the published snapshot observed at delivery, all fail-closed to zero.
/// The pid/tid reads can reflect HWND reuse (a new generation behind the
/// number), never generation identity; reads only, never gates. Reads run
/// before the queue lock like `snapshot_delivery`.
fn record_journey(hwnd_u64: u64, event: u32, thread: u32, time: u32) {
    let (command_seq, core_revision) = journey_snapshot();
    push_switch(SwitchEdge {
        hwnd: hwnd_u64,
        event,
        source_pid: crate::ffi::window_pid(hwnd_u64),
        source_tid: crate::ffi::window_thread_id(hwnd_u64),
        thread,
        time,
        queued_mono_ms: super::trace::log_mono_ms(),
        observed_foreground_at_delivery: crate::ffi::foreground_window(),
        observed_command_seq_at_delivery: command_seq,
        observed_core_revision_at_delivery: core_revision,
    });
}

/// Pure window-edge wake rule: which delivered WinEvents become loop wakes.
/// Foreground always wakes; object create/destroy/show/hide/location wake
/// only for window objects (`id_object == OBJID_WINDOW`), so menu, client,
/// scrollbar and other sub-object noise never wakes. Child windows (taskbar
/// descendants included) carry `OBJID_WINDOW` with their own HWND, so they
/// wake exactly like top-level windows. Move/size transitions are handled
/// separately above and never pass through here.
pub(super) fn window_edge_wakes(event: u32, id_object: i32) -> bool {
    id_object == OBJID_WINDOW
        && matches!(
            event,
            EVENT_SYSTEM_FOREGROUND
                | EVENT_OBJECT_CREATE
                | EVENT_OBJECT_DESTROY
                | EVENT_OBJECT_SHOW
                | EVENT_OBJECT_HIDE
                | EVENT_OBJECT_LOCATIONCHANGE
        )
}

/// Pure wake-cause rule: which cause one delivered WinEvent carries.
/// Total over the [`window_edge_wakes`] set: foreground stays distinct,
/// SHOW/HIDE carry visibility, CREATE/DESTROY/LOCATIONCHANGE fold to other
/// (semantically equivalent topology edges), and anything outside the set
/// (unreachable through the sink) reads unknown without waking.
pub(super) fn wake_cause(event: u32) -> HookCause {
    if event == EVENT_SYSTEM_FOREGROUND {
        HookCause::Foreground
    } else if matches!(event, EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE) {
        HookCause::Visibility
    } else if matches!(
        event,
        EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_LOCATIONCHANGE
    ) {
        HookCause::Other
    } else {
        HookCause::Unknown
    }
}

/// Exact per-event kind vocabulary for trace-only pending-edge rows.
/// Distinct from [`wake_cause`]: create/destroy/location never coalesce
/// here, and the strings never gate or reconcile anything.
pub(super) fn edge_kind_str(event: u32) -> &'static str {
    if event == EVENT_SYSTEM_FOREGROUND {
        "foreground"
    } else if event == EVENT_OBJECT_CREATE {
        "create"
    } else if event == EVENT_OBJECT_DESTROY {
        "destroy"
    } else if event == EVENT_OBJECT_SHOW {
        "show"
    } else if event == EVENT_OBJECT_HIDE {
        "hide"
    } else if event == EVENT_OBJECT_LOCATIONCHANGE {
        "location"
    } else {
        "unknown"
    }
}

/// Delivery-time read for one window edge. Destroy short-circuits to
/// `Unknown` without reading: the window is gone and the number may already
/// be reused, so any successful read could belong to a new generation.
/// Other edges read only the two synchronous USER reads safe in the
/// callback (`GetWindowThreadProcessId` pid plus the visible-membership tag
/// property via the existing safe getter); both fail closed to `None`, and
/// a double-absent read stays `Unknown` rather than fabricating identity.
/// The returned pid/tag is the delivery observation only: out-of-context
/// delivery can predate HWND reuse, so it never proves the original
/// generation and never drives gates or membership. Callback cost is one
/// bounded USER pid read plus one bounded property read (small fixed-size
/// 16-hex render, no heap growth beyond the row itself, no new `unsafe`);
/// both reads run before the queue lock, never while holding it.
fn snapshot_delivery(event: u32, hwnd_u64: u64) -> DeliverySnapshot {
    if event == EVENT_OBJECT_DESTROY {
        return DeliverySnapshot::Unknown;
    }
    let pid = crate::ffi::window_pid(hwnd_u64);
    let tag = crate::product_hide::sys::read_member_tag(hwnd_u64);
    let pid = (pid != 0).then_some(pid);
    if pid.is_none() && tag.is_none() {
        DeliverySnapshot::Unknown
    } else {
        DeliverySnapshot::DeliveryRead { pid, tag }
    }
}

thread_local! {
    // Last foreground HWND delivered on this thread (epoch dedup).
    static LAST_FOREGROUND_HWND: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// Clear the owner-thread foreground HWND dedup at the lifecycle
/// boundaries so a reused thread does not inherit the previous
/// foreground HWND. Location snapshot suspension needs no guard:
/// it lives on the per-run `LocationEventSink`, which starts
/// unsuspended and dies with its joined pump, so no flag can be
/// inherited by the next run.
pub(super) struct ForegroundDeliveryGuard;

impl ForegroundDeliveryGuard {
    pub(super) fn new() -> Self {
        Self::reset();
        Self
    }

    fn reset() {
        LAST_FOREGROUND_HWND.set(None);
    }
}

impl Drop for ForegroundDeliveryGuard {
    fn drop(&mut self) {
        Self::reset();
    }
}

/// Owner-thread dedup for foreground deliveries: true only when the HWND
/// differs from the last delivered one on this thread.
fn note_foreground_delivery(hwnd: u64) -> bool {
    LAST_FOREGROUND_HWND.with(|last| {
        if last.get() == Some(hwnd) {
            false
        } else {
            last.set(Some(hwnd));
            true
        }
    })
}

/// Max geometry edges retained in the private per-run location
/// inbox between promotions. One entry per HWND at most (repeat
/// moves of the same window coalesce in place), so the bound
/// is distinct windows moved during one promotion interval, never a
/// repeat-move flood. Beyond the cap a new HWND's edge is dropped at
/// stash time, but the owner wake still signals and the owner turn
/// re-enumerates every window's geometry fresh, so no final geometry
/// is lost: intermediate edges are notifications, never state.
pub(super) const MAX_STASHED_LOCATION_EDGES: usize = 128;

/// Private per-run location inbox content: geometry edges delivered
/// on the dedicated location pump thread wait here, invisible to the
/// owner hook queue, until `run_loop` promotes them immediately
/// before its consuming drain (see [`promote_location_inbox`]). This
/// ordering is load-bearing: the world apply path checks the
/// non-consuming hook-pending guard before each independent write,
/// and a location edge appended asynchronously mid-batch (the
/// owner's own `SetWindowPos` echo) would abort every sibling write.
/// Inboxed edges never trip that guard; promoted edges are drained
/// at the same boundary that promotes them, before the next apply
/// batch starts. Ordering is per-batch: a promoted batch appends
/// behind owner edges already queued, preserving order within each
/// side; a delivery arriving after promotion belongs to the next
/// batch.
#[derive(Default)]
pub(super) struct LocationStash {
    edges: Vec<WakeEdge>,
}

impl LocationStash {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Bounded per-HWND coalescing push: a repeat move for an already
    /// stashed HWND replaces that entry in place (latest delivery
    /// facts, original queue position); a new HWND beyond the cap is
    /// dropped (the wake still signals; see the cap note above).
    pub(super) fn push(&mut self, edge: WakeEdge) {
        if let Some(existing) = self.edges.iter_mut().find(|e| e.hwnd == edge.hwnd) {
            *existing = edge;
            return;
        }
        if self.edges.len() < MAX_STASHED_LOCATION_EDGES {
            self.edges.push(edge);
        }
    }

    fn take(&mut self) -> Vec<WakeEdge> {
        std::mem::take(&mut self.edges)
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}

/// Promote every edge in one location inbox into the existing owner
/// hook queue, in inbox order. Called ONLY in `run_loop` immediately
/// before the consuming drain — never from the generic pre/post
/// message pumps, the hook-pending guard, or between independent
/// writes — so a side-thread location edge can never abort an
/// in-flight apply batch. Ordering is per-batch: the promoted batch
/// appends behind owner edges already queued at promotion time,
/// preserving relative order among promoted edges and among those
/// owner edges; other hook ordering is unchanged. Returns how many
/// edges were promoted. The inbox lock is released before the queue
/// lock is taken (the sink only ever locks its inbox), so no lock
/// ordering exists.
pub(super) fn promote_location_inbox(inbox: &Mutex<LocationStash>) -> usize {
    let edges = match inbox.lock() {
        Ok(mut stash) => stash.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    let count = edges.len();
    if count == 0 {
        return 0;
    }
    let queue_owner = hook_queue();
    let mut queue = match queue_owner.lock() {
        Ok(queue) => queue,
        Err(poisoned) => poisoned.into_inner(),
    };
    queue.extend(edges.into_iter().map(HookEvent::Wake));
    count
}

/// Dedicated-pump location sink: stashes each valid geometry edge
/// into its own per-run inbox, then signals the coalesced auto-reset
/// owner wake. Push-then-signal ordering plus the owner's staged
/// queue check at its next boundary make the handoff lossless (no
/// wake can strand an edge, and a cap-dropped edge still wakes a
/// turn that re-enumerates geometry). The inbox lives and dies with
/// this sink instance: no process-global stash survives a run, and
/// snapshot suspension lives on this instance too, never globally.
pub(super) struct LocationEventSink {
    wake: Arc<OwnedHandle>,
    trace: bool,
    suspended: std::sync::atomic::AtomicBool,
    inbox: Mutex<LocationStash>,
}

impl LocationEventSink {
    pub(super) fn new(wake: Arc<OwnedHandle>, trace: bool) -> Self {
        Self {
            wake,
            trace,
            suspended: std::sync::atomic::AtomicBool::new(false),
            inbox: Mutex::new(LocationStash::new()),
        }
    }

    /// Owner-thread suspend/resume transition for this run's sink
    /// only: the dedicated pump thread reads the same atomic, so a
    /// new sink (starting unsuspended) never inherits a prior run's
    /// suspension.
    pub(super) fn set_snapshot_suspended(&self, suspended: bool) {
        self.suspended
            .store(suspended, std::sync::atomic::Ordering::SeqCst);
    }

    /// Location-sink dispatch on the dedicated pump thread: shape-valid
    /// edges (re-checked with the trampoline's pure rule, before any lock,
    /// suspension read, or snapshot) stash privately into this sink's
    /// inbox; shape-invalid edges return false with no snapshot, no lock,
    /// and no owner signal. Returns true for stashed edges (including
    /// suspended ones, so the caller still wakes the owner — a fullscreen
    /// foreground resizing changes the suspend verdict the owner
    /// rechecks); only the diagnostic snapshot read is skipped while
    /// suspended. Trace snapshots keep the historical gating exactly:
    /// captured only when this sink traces and is not suspended.
    fn dispatch_location(
        &self,
        ev: crate::ffi::WinEvent,
        snapshot: impl FnOnce(u32, u64) -> DeliverySnapshot,
    ) -> bool {
        if !crate::ffi::hooks::location_shape_accepted(ev.event, ev.hwnd, ev.id_object) {
            return false;
        }
        let delivery = if self.trace && !self.suspended.load(std::sync::atomic::Ordering::SeqCst) {
            snapshot(ev.event, ev.hwnd)
        } else {
            DeliverySnapshot::Unknown
        };
        if let Ok(mut stash) = self.inbox.lock() {
            stash.push(WakeEdge {
                hwnd: ev.hwnd as isize,
                cause: wake_cause(ev.event),
                event: ev.event,
                id_object: ev.id_object,
                thread: ev.thread,
                time: ev.time,
                queued_mono_ms: super::trace::log_mono_ms(),
                delivery,
            });
        }
        true
    }

    /// Promote this run's inbox into the owner hook queue. The sole
    /// call site is `run_loop`, immediately before its consuming
    /// drain; see [`promote_location_inbox`] for the batch-ordering
    /// rule.
    pub(super) fn promote_inbox(&self) -> usize {
        promote_location_inbox(&self.inbox)
    }
}

impl crate::ffi::WinEventSink for LocationEventSink {
    fn on_win_event(&self, ev: crate::ffi::WinEvent) {
        if self.dispatch_location(ev, snapshot_delivery) {
            let _ = crate::ffi::signal_event(&self.wake);
        }
    }
}

/// Max visibility edges retained in the private per-run visibility
/// inbox between promotions. One entry per (HWND, event) at most
/// (repeat shows/hides of the same window and direction coalesce
/// in place; a show followed by a hide keeps both, latest last), so
/// the bound is distinct window-directions during one promotion
/// interval, never a repeat flood. Beyond the cap a new entry is
/// dropped at stash time, but the generation still bumps and the
/// owner wake still signals, and the owner turn re-enumerates every
/// window's visibility fresh, so no final visibility is lost:
/// intermediate edges are notifications, never state.
pub(super) const MAX_STASHED_VISIBILITY_EDGES: usize = 128;

/// Private per-run visibility inbox content: SHOW/HIDE edges
/// delivered on the dedicated visibility pump thread wait here,
/// invisible to the owner hook queue, until `run_loop` promotes
/// them immediately before its consuming drain (see
/// [`promote_visibility_stash`]). This ordering is load-bearing:
/// the world apply path checks the non-consuming hook-pending
/// guard before each independent write, and a visibility edge
/// appended asynchronously mid-batch (the owner's own hide echo)
/// would abort every sibling write. Inboxed edges never trip that
/// guard; promoted edges are drained at the same boundary that
/// promotes them, before the next apply batch starts. Ordering is
/// per-batch: a promoted batch appends behind owner edges already
/// queued, preserving order within each side; a delivery arriving
/// after promotion belongs to the next batch.
#[derive(Default)]
pub(super) struct VisibilityStash {
    edges: Vec<WakeEdge>,
}

impl VisibilityStash {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Bounded per-(HWND, event) coalescing push: a repeat of the
    /// same direction for an already stashed HWND replaces that
    /// entry in place (latest delivery facts, original queue
    /// position); the opposite direction is a distinct entry. A new
    /// entry beyond the cap is dropped (the generation bump and
    /// wake still happen; see the cap note above).
    pub(super) fn push(&mut self, edge: WakeEdge) {
        if let Some(existing) = self
            .edges
            .iter_mut()
            .find(|e| e.hwnd == edge.hwnd && e.event == edge.event)
        {
            *existing = edge;
            return;
        }
        if self.edges.len() < MAX_STASHED_VISIBILITY_EDGES {
            self.edges.push(edge);
        }
    }

    fn take(&mut self) -> Vec<WakeEdge> {
        std::mem::take(&mut self.edges)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}

/// Promote and drain one visibility inbox into the existing owner
/// hook queue, in inbox order. Called ONLY in `run_loop`
/// immediately before the consuming drain — never from the generic
/// pre/post message pumps, the hook-pending guard,
/// `VisibilityEventSink::wait_for_generation`, or between independent
/// writes — so a side-thread visibility edge can never abort an
/// in-flight apply batch. Ordering is per-batch: the promoted batch
/// appends behind owner edges already queued at promotion time,
/// preserving relative order among promoted edges and among those
/// owner edges; other hook ordering is unchanged. Returns how many
/// edges were promoted. The inbox lock is released before the queue
/// lock is taken (the sink only ever locks its inbox), so no lock
/// ordering exists. The generation snapshot is taken under the inbox
/// lock (see `promote_inbox`) so the promoted marker covers exactly
/// the deliveries whose edges were taken here.
fn promote_visibility_stash(edges: Vec<WakeEdge>) -> usize {
    let count = edges.len();
    if count == 0 {
        return 0;
    }
    let queue_owner = hook_queue();
    let mut queue = match queue_owner.lock() {
        Ok(queue) => queue,
        Err(poisoned) => poisoned.into_inner(),
    };
    queue.extend(edges.into_iter().map(HookEvent::Wake));
    count
}

/// Dedicated-pump visibility sink: stashes each valid SHOW/HIDE
/// edge into its own per-run inbox, bumps the visibility
/// generation, then signals the coalesced auto-reset owner wake.
/// Bump-then-stash-then-signal: the generation moves before the
/// wake so a waiter woken by the signal can always observe the new
/// generation (and a waiter that only compares generations never
/// needs the signal at all). The inbox lives and dies with this
/// sink instance: no process-global stash survives a run.
pub(super) struct VisibilityEventSink {
    wake: Arc<OwnedHandle>,
    trace: bool,
    generation: Arc<std::sync::atomic::AtomicU64>,
    inbox: Mutex<VisibilityStash>,
    /// Generation value drained at the last promotion. Interior
    /// mutable because the sink is pump-thread owned while promotion
    /// runs on the owner thread (the pump referenced through the
    /// shared `Arc`): guarded by the inbox lock - set under the same
    /// lock that takes the edges, from the generation snapshot read
    /// under that lock, so it covers exactly the deliveries whose
    /// edges were taken. A producer bumping after the snapshot
    /// leaves `generation != promoted`, keeping `has_pending_edges`
    /// true until the next promotion.
    promoted_generation: std::sync::atomic::AtomicU64,
}

/// Batch waiter seam for the durable product batches: generation
/// reads and bounded waits delegate to the sink's own primitives.
/// Waiting never pumps owner messages and never promotes the inbox;
/// promotion stays at the sole outer drain boundary in `run_loop`.
impl crate::product_hide::sys::BatchVisibilityWaiter for VisibilityEventSink {
    fn generation(&self) -> u64 {
        self.generation()
    }
    fn wait_for_generation(&self, from_generation: u64, timeout_ms: u32) -> bool {
        self.wait_for_generation(from_generation, timeout_ms)
    }
}
impl VisibilityEventSink {
    pub(super) fn new(wake: Arc<OwnedHandle>, trace: bool) -> Self {
        Self {
            wake,
            trace,
            generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            inbox: Mutex::new(VisibilityStash::new()),
            promoted_generation: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Current visibility generation: snapshot before a wait and
    /// compare after. Wraps silently; read only for inequality.
    pub(super) fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Wait that returns promptly once the generation moves past
    /// `from_generation`, or when this sink's wake event signals, or
    /// on real timeout. A wait handle (not a message pump) is the only
    /// thing waited on, so this never dispatches owner-thread
    /// messages and never promotes inboxed edges. Non-blocking fast
    /// path first: an already-moved generation returns without
    /// waiting and without consuming the wake. Otherwise one
    /// [`wait_event_timeout`] waits up to the deadline; the wake
    /// alone never confirms - callers re-read [`generation`](Self::generation)
    /// themselves (the sink bumps before it signals, but a wake from
    /// another producer carrying no bump must not confirm).
    /// `u32::MAX` means wait indefinitely for the wake.
    pub(super) fn wait_for_generation(&self, from_generation: u64, timeout_ms: u32) -> bool {
        if self.generation() != from_generation {
            return true;
        }
        crate::ffi::wait_event_timeout(&self.wake, timeout_ms)
    }

    /// Race-safe outer pending check: true when visibility edges sit
    /// unpromoted in this sink's private inbox. Reads the inbox
    /// (non-empty) OR the generation against the promoted marker;
    /// the generation arm covers deliveries whose edges were
    /// capacity-dropped at stash time and deliveries arriving after
    /// the last promotion. The shared auto-reset wake alone is NOT
    /// sufficient evidence: another consumer may have consumed the
    /// signalled wake after this turn's promotion, leaving edges
    /// stranded behind an infinite outer wait. `run_loop` consults
    /// this before selecting the wait timeout, so a pending inbox
    /// forces an immediate (zero-timeout) collect; a producer
    /// dispatching after the check signals the wake, which the
    /// selected wait then observes at once. Never promotes: promotion
    /// stays at the outer drain boundary only.
    pub(super) fn has_pending_edges(&self) -> bool {
        let inbox_nonempty = self
            .inbox
            .lock()
            .map(|stash| !stash.is_empty())
            .unwrap_or(false);
        inbox_nonempty
            || self.generation()
                != self
                    .promoted_generation
                    .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Visibility-sink dispatch on the dedicated pump thread:
    /// shape-valid edges (re-checked with the trampoline's pure
    /// rule, before any lock, snapshot, or generation bump) bump
    /// the generation and stash privately into this sink's inbox;
    /// shape-invalid edges return false with no bump, no snapshot,
    /// no lock, and no owner signal. Returns true for stashed (or
    /// capacity-dropped) edges. Trace snapshots keep the historical
    /// gating: captured only when this sink traces (there is no
    /// suspension here).
    fn dispatch_visibility(
        &self,
        ev: crate::ffi::WinEvent,
        snapshot: impl FnOnce(u32, u64) -> DeliverySnapshot,
    ) -> bool {
        if !crate::ffi::hooks::visibility_shape_accepted(ev.event, ev.hwnd, ev.id_object) {
            return false;
        }
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let delivery = if self.trace {
            snapshot(ev.event, ev.hwnd)
        } else {
            DeliverySnapshot::Unknown
        };
        if let Ok(mut stash) = self.inbox.lock() {
            stash.push(WakeEdge {
                hwnd: ev.hwnd as isize,
                cause: wake_cause(ev.event),
                event: ev.event,
                id_object: ev.id_object,
                thread: ev.thread,
                time: ev.time,
                queued_mono_ms: super::trace::log_mono_ms(),
                delivery,
            });
        }
        true
    }

    /// Promote this run's inbox into the owner hook queue. The sole
    /// call site is `run_loop`, immediately before its consuming
    /// drain; see [`promote_visibility_stash`] for the
    /// batch-ordering rule. The promoted marker is set from the
    /// generation snapshot read under the inbox lock, so a delivery
    /// racing this promotion stays pending for the next boundary.
    pub(super) fn promote_inbox(&self) -> usize {
        let edges = {
            let mut inbox = match self.inbox.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let snapshot = self.generation();
            let edges = inbox.take();
            self.promoted_generation
                .store(snapshot, std::sync::atomic::Ordering::SeqCst);
            edges
        };
        promote_visibility_stash(edges)
    }
}

impl crate::ffi::WinEventSink for VisibilityEventSink {
    fn on_win_event(&self, ev: crate::ffi::WinEvent) {
        if self.dispatch_visibility(ev, snapshot_delivery) {
            let _ = crate::ffi::signal_event(&self.wake);
        }
    }
}

/// Owner-loop hook-event sink: the `extern` trampoline lives in
/// `crate::ffi` and forwards here; this filtering (which edges become
/// wakes, event-time cursor/sequence capture) is unchanged policy.
pub(super) struct LoopEventSink;

/// Selected only for trace runs; the default sink takes no delivery snapshot.
pub(super) struct JourneyEventSink;

impl crate::ffi::WinEventSink for JourneyEventSink {
    fn on_win_event(&self, ev: crate::ffi::WinEvent) {
        if switch_diag_enabled()
            && (is_switch_event(ev.event) || ev.event == EVENT_SYSTEM_FOREGROUND)
        {
            record_journey(ev.hwnd, ev.event, ev.thread, ev.time);
        }
        if !is_switch_event(ev.event) {
            LoopEventSink::dispatch(ev, true, snapshot_delivery);
        }
    }
}

impl crate::ffi::WinEventSink for LoopEventSink {
    fn on_win_event(&self, ev: crate::ffi::WinEvent) {
        Self::dispatch(ev, false, snapshot_delivery);
    }
}

impl LoopEventSink {
    fn dispatch(
        ev: crate::ffi::WinEvent,
        trace: bool,
        snapshot: impl FnOnce(u32, u64) -> DeliverySnapshot,
    ) {
        // Locationchange and SHOW/HIDE never arrive here in production:
        // the owner global ranges are gone and the dedicated
        // location/visibility pumps own them (private stash, promoted
        // at owner boundaries). Dropping them here keeps the owner
        // callback free of location/visibility snapshots and is the
        // separation the visibility regression proves: an owner-feed
        // SHOW/HIDE enqueues nothing and bumps no generation.
        if matches!(
            ev.event,
            EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE
        ) {
            return;
        }
        // Desktop switch (secure desktop, UAC, lock, virtual-desktop
        // change): a recovery landmark. Latch atomically for the owner
        // loop (which discards carried edges and rebinds the keyboard
        // hook through the pump inbox) and queue the usual wake edge so
        // the turn runs promptly. Handled first and returns: the event
        // is system-scoped, never a window edge.
        if let Some(kind) = crate::tray::landmark_kind_for_event(ev.event) {
            crate::tray_sys::note_landmark(kind);
            push_hook(HookEvent::Wake(WakeEdge {
                hwnd: ev.hwnd as isize,
                cause: HookCause::Other,
                event: ev.event,
                id_object: ev.id_object,
                thread: ev.thread,
                time: ev.time,
                queued_mono_ms: super::trace::log_mono_ms(),
                delivery: DeliverySnapshot::Unknown,
            }));
            return;
        }
        if ev.event == EVENT_SYSTEM_FOREGROUND && note_foreground_delivery(ev.hwnd) {
            // Before queueing: intermediate deliveries (B accepted, then
            // keyboard back to A) advance the raw-input epoch even when a
            // later snapshot only shows the final HWND.
            crate::ffi::raw_input::note_foreground_change();
        }
        if ev.event == EVENT_SYSTEM_MOVESIZESTART {
            // Event-time Esc sequence sampled directly from the shared atomic
            // clock, so a physical Esc between the real START and the owner
            // drain keeps a newer sequence than the snapshot and still latches.
            // Delayed batch sequences never decide this comparison.
            push_hook(HookEvent::MoveSizeStart(
                ev.hwnd as isize,
                crate::snapkey::sys::shared_esc_seq(),
            ));
        } else if ev.event == EVENT_SYSTEM_MOVESIZEEND {
            // KDE Finish pointer: capture the release cursor now, at event
            // time in the callback. The pump only carries it to settle and
            // never re-reads it later. The END-time Esc sequence is captured
            // alongside so post-END edges order correctly at the drain.
            push_hook(HookEvent::MoveSizeEnd(
                ev.hwnd as isize,
                cursor_pos(),
                crate::snapkey::sys::shared_esc_seq(),
            ));
        } else if window_edge_wakes(ev.event, ev.id_object) {
            let cause = wake_cause(ev.event);
            let delivery = if trace {
                snapshot(ev.event, ev.hwnd)
            } else {
                DeliverySnapshot::Unknown
            };
            push_hook(HookEvent::Wake(WakeEdge {
                hwnd: ev.hwnd as isize,
                cause,
                event: ev.event,
                id_object: ev.id_object,
                thread: ev.thread,
                time: ev.time,
                // Delivery timestamp only: same monotonic basis as the log
                // rows, captured without logging (the callback never logs).
                queued_mono_ms: super::trace::log_mono_ms(),
                delivery,
            }));
        }
    }
}

/// Explicit owner pump boundary: drain pending loop-thread messages
/// (delivering owner hook callbacks), then return. Returns true when
/// anything flowed: the caller treats that as a wake hint, so work
/// staged on this thread (hook edges, tray picks, overlay clicks)
/// never strands behind a blocking wait. A queued `WM_QUIT` latches
/// the terminal stop inside the drain and ends it (see
/// `crate::ffi::pump`); callers check the latch before any fresh
/// write. Location and visibility inbox promotion deliberately does
/// NOT happen here or in any generic pre/post pump: `run_loop`
/// promotes its per-run sink inboxes once, immediately before the
/// consuming drain, so a side-thread edge can never abort sibling
/// writes mid-batch.
pub(super) fn drain_owner_messages() -> bool {
    crate::ffi::drain_messages()
}

/// Non-destructive hook-queue probe over *promoted* edges only: true
/// when drained edges already wait. The private location and
/// visibility stashes are deliberately invisible here — this probe is
/// the apply-batch guard (`real_hook_pending`), and an unpromoted
/// side-thread edge (including the owner's own write echo) must never
/// abort sibling writes. Once promoted, the guard reads them
/// non-consumingly until the consuming drain takes the queue at its
/// boundary.
pub(super) fn hook_edges_pending() -> bool {
    hook_queue()
        .lock()
        .map(|queue| !queue.is_empty())
        .unwrap_or(false)
}

/// Trace-only pending-cause peek: per-cause counts over the queued edges
/// without draining them, so the poll gate and the drain below observe the
/// identical queue. Fixed order (foreground, visibility, other, gesture,
/// unknown), nonzero causes only, at most five entries: bounded by the
/// closed cause vocabulary. No HWND, titles, content, or identity: counts
/// only. Gesture START/END fold to one `gesture` bucket (semantically
/// equivalent movement edges); every wake cause stays distinct and no two
/// causes ever coalesce.
pub(super) fn hook_cause_summary() -> Vec<(&'static str, u64)> {
    let (mut foreground, mut visibility, mut other, mut gesture, mut unknown) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    if let Ok(queue) = hook_queue().lock() {
        for event in queue.iter() {
            match event {
                HookEvent::Wake(edge) => match edge.cause {
                    HookCause::Foreground => {
                        foreground = foreground.saturating_add(1);
                    }
                    HookCause::Visibility => {
                        visibility = visibility.saturating_add(1);
                    }
                    HookCause::Other => {
                        other = other.saturating_add(1);
                    }
                    HookCause::Unknown => {
                        unknown = unknown.saturating_add(1);
                    }
                },
                HookEvent::MoveSizeStart(..) | HookEvent::MoveSizeEnd(..) => {
                    gesture = gesture.saturating_add(1);
                }
            }
        }
    }
    let mut out = Vec::with_capacity(5);
    for (cause, count) in [
        (HookCause::Foreground.as_str(), foreground),
        (HookCause::Visibility.as_str(), visibility),
        (HookCause::Other.as_str(), other),
        ("gesture", gesture),
        (HookCause::Unknown.as_str(), unknown),
    ] {
        if count > 0 {
            out.push((cause, count));
        }
    }
    out
}

/// Max trace-only pending-edge rows per diagnostic emission: compact and
/// bounded; the remainder folds into an honest omitted count.
pub(super) const MAX_PENDING_EDGE_ROWS: usize = 8;

/// One drained `EVENT_SYSTEM_FOREGROUND` edge with its delivery/owner
/// timestamps for the in-flight focus join. `event_ms` is the WinEvent
/// delivery time (system event-time basis, wraps); `queued_mono_ms` is the
/// hook-callback queue time and `drain_mono_ms` the owner-drain time (both
/// the shared log `mono_ms` basis). Detection, delivery, and observation
/// stay distinct fields: no causal claim is encoded here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ForegroundEdgeMeta {
    pub hwnd: u64,
    pub event_ms: u32,
    pub thread: u32,
    pub queued_mono_ms: u64,
    pub drain_mono_ms: u64,
    /// Delivery-time read from the hook callback (pid plus membership
    /// tag as observed at delivery): the drain-time join below validates
    /// it against current member state exactly like the pending preview.
    pub delivery: DeliverySnapshot,
}

/// Max drained foreground edges retained for the flight join per pass: the
/// generic pending preview above stays capped at eight rows, so correlated
/// foreground edges ride this separate bound instead of being lost to it.
/// Excess folds into an honest omitted count, never a silent drop.
pub(super) const MAX_FOREGROUND_TRACE_EDGES: usize = 32;
/// Max correlated foreground rows rendered on one wake-attribution line.
pub(super) const MAX_FOREGROUND_TRACE_ROWS: usize = 8;

/// One current member candidate for delivery-join validation: the live
/// `(hwnd, pid)` plus the stored visible-membership tag and the opaque
/// session token. The production drain builds these from `member_tokens`
/// plus `member_tags`; tests build them by hand. Creation is deliberately
/// absent: the callback cannot read it, so the join validates pid plus the
/// reuse-discriminating tag only and says so on mismatch.
#[derive(Debug, Clone, Copy)]
pub(super) struct MemberJoinView<'a> {
    pub hwnd: u64,
    pub pid: u32,
    pub token: &'a str,
    pub stored_tag: Option<&'a str>,
}

/// Validate one queued delivery read against current member state. Returns
/// the opaque token on an exact single-candidate pid-plus-tag match and
/// `None` with a bounded reason otherwise: `no-member`, `ambiguous`
/// (several generations share the number), `unknown-delivery` (destroy or
/// an unreadable delivery read, never proof), `pid-mismatch`, or
/// `tag-mismatch` (absent or different stored tag, including a delivery
/// read that predates reuse). No silent bind: a lone candidate still needs
/// the full match, and the reason never carries identity values.
pub(super) fn join_delivery_token(
    hwnd: u64,
    snapshot: &DeliverySnapshot,
    members: &[MemberJoinView<'_>],
) -> (Option<String>, &'static str) {
    let mut candidate: Option<&MemberJoinView<'_>> = None;
    let mut count = 0u32;
    for member in members {
        if member.hwnd == hwnd {
            count += 1;
            candidate = Some(member);
        }
    }
    let Some(single) = (count == 1).then_some(candidate).flatten() else {
        return if count == 0 {
            (None, "no-member")
        } else {
            (None, "ambiguous")
        };
    };
    let DeliverySnapshot::DeliveryRead { pid, tag } = snapshot else {
        return (None, "unknown-delivery");
    };
    let Some(pid) = pid else {
        return (None, "unknown-delivery");
    };
    if *pid != single.pid {
        return (None, "pid-mismatch");
    }
    let Some(tag) = tag else {
        return (None, "unknown-delivery");
    };
    if single.stored_tag != Some(tag.as_str()) {
        return (None, "tag-mismatch");
    }
    (Some(single.token.to_owned()), "matched")
}

/// Trace-only pending-edge peek: one compact row per queued wake edge
/// without draining, so the poll gate and the drain below observe the
/// identical queue. Each row carries the exact edge kind (create vs
/// destroy vs location never coalesce), the unchanged gate cause, the
/// caller-joined managed flag plus the validated token/join reason, the
/// class, and the abstract delivery read (`unknown` vs `delivery-read`
/// plus whether a tag was present). No HWND, pid, thread, time, titles,
/// paths, or tag values: opaque tokens, classes, and bounded vocabulary
/// only. Rows cap at [`MAX_PENDING_EDGE_ROWS`] with the queue lock held
/// only for the bounded copy plus an honest total; native class reads run
/// after the lock is released. Gesture edges are skipped here (they ride
/// the cause summary `gesture` bucket); wake causes never coalesce. No
/// causal claim: rows are pending notifications only, never proof of what
/// changed.
pub(super) fn pending_edge_rows(
    join: impl Fn(u64, &DeliverySnapshot) -> (bool, Option<String>, &'static str),
    class_of: impl Fn(u64) -> Option<String>,
) -> (Vec<serde_json::Value>, usize) {
    let (edges, total) = hook_queue()
        .lock()
        .map(|queue| {
            let total = queue
                .iter()
                .filter(|event| matches!(event, HookEvent::Wake(_)))
                .count();
            let edges: Vec<WakeEdge> = queue
                .iter()
                .filter_map(|event| match event {
                    HookEvent::Wake(edge) => Some(edge.clone()),
                    HookEvent::MoveSizeStart(..) | HookEvent::MoveSizeEnd(..) => None,
                })
                .take(MAX_PENDING_EDGE_ROWS)
                .collect();
            (edges, total)
        })
        .unwrap_or_default();
    let mut rows = Vec::with_capacity(edges.len());
    for edge in &edges {
        let hwnd_u64 = edge.hwnd as u64;
        let (managed, token, join_reason) = join(hwnd_u64, &edge.delivery);
        let class = class_of(hwnd_u64);
        let mut row = serde_json::json!({
            "kind": edge.kind_str(),
            "cause": edge.cause.as_str(),
            "managed": managed,
            "join": join_reason,
            "delivery": edge.delivery.as_str(),
            "tagged": edge.delivery.has_tag(),
        });
        if let Some(token) = token {
            row["token"] = serde_json::Value::from(token);
        } else {
            row["token"] = serde_json::Value::Null;
        }
        if let Some(class) = class {
            if class.is_empty() {
                row["class"] = serde_json::Value::Null;
            } else {
                row["class"] = serde_json::Value::from(class);
            }
        } else {
            row["class"] = serde_json::Value::Null;
        }
        rows.push(row);
    }
    let omitted = total.saturating_sub(rows.len());
    (rows, omitted)
}

/// Product outer wait: pump loop-thread messages (delivering hook callbacks)
/// then wait for more plus the input-pump intent wake, the renderer ack
/// wake, and extra notification handles (directory watches, async
/// completion events). Returns what woke the wait so the loop can drain an ack-only wake
/// without reposting frames, reconciling, or polling settings: renderer acks
/// wake the owner immediately with no polling latency, but an ack alone
/// never triggers owner work by itself, so the ack wake cannot feed back
/// into a post/ack/post busy loop. A pending wake (offered before this wait)
/// returns immediately; bursts coalesce to one wake; the timeout is the
/// caller-computed minimum over the armed deadlines (`u32::MAX` blocks at
/// healthy idle). One thread owns install, pump, and uninstall: no join,
/// no hang.
pub(super) fn pump_wait_with_intent(
    timeout_ms: u32,
    wake: Option<&OwnedHandle>,
    ack_wake: Option<&OwnedHandle>,
    extra: &[std::os::windows::io::RawHandle],
) -> WaitWake {
    drain_owner_messages();
    let mut woke = WaitWake {
        input: false,
        ack: false,
        message: false,
        notify: false,
        timeout: false,
        failed: false,
    };
    {
        // Capacity mirrors `ffi::pump::MAX_WAIT` headroom: input + ack +
        // seven extras (the owner wait's largest real set) fits with
        // room to spare; only the bound truncates, never the mapping.
        const MAX_WAIT: usize = 16;
        let mut raws = [std::ptr::null_mut(); MAX_WAIT];
        let mut count: usize = 0;
        if let Some(handle) = wake {
            raws[0] = handle.as_handle().as_raw_handle();
            count = 1;
        }
        if let Some(handle) = ack_wake {
            raws[count] = handle.as_handle().as_raw_handle();
            count += 1;
        }
        let extra_base = count;
        for raw in extra {
            if count >= MAX_WAIT {
                break;
            }
            raws[count] = *raw;
            count += 1;
        }
        // A satisfied wait object: index 0 is the input wake when
        // present; the ack wake (when present) is the next index;
        // anything at or past `extra_base` is an extra notification
        // handle (directory watch or async completion), all of which
        // demand a full turn.
        let has_input = wake.is_some();
        match crate::ffi::msg_wait(&raws[..count], timeout_ms) {
            crate::ffi::MsgWaitOutcome::Timeout => {
                woke.timeout = true;
            }
            crate::ffi::MsgWaitOutcome::Signaled(index) => {
                if has_input && index == 0 {
                    woke.input = true;
                } else if index < extra_base {
                    woke.ack = true;
                } else {
                    woke.notify = true;
                }
            }
            crate::ffi::MsgWaitOutcome::Message => {
                woke.message = true;
            }
            crate::ffi::MsgWaitOutcome::Failed => {
                // WAIT_FAILED or abandoned: counted separately as `failed`, never
                // merged into `timeout` (genuine 258 only). Control flow keeps the
                // existing fallback: a failed return takes the periodic-work path
                // below like before, with no new recovery and no timing claim (a
                // failed wait returns immediately; not proven delayed).
                woke.failed = true;
            }
        }
    }
    // Post-wait delivery boundary: dispatched callbacks below may queue
    // hook events for this turn's consuming drain. Location inbox
    // edges are NOT promoted here (generic post-wait pump): `run_loop`
    // promotes its per-run inbox once, immediately before that drain,
    // never between writes inside a tick. Once any message flows,
    // this turn does full owner work even when the wait itself
    // returned an ack or timeout reason.
    if crate::ffi::drain_messages() {
        woke.message = true;
    }
    woke
}

/// What woke the product outer wait: any combination may hold (an ack plus
/// queued messages is common). `timeout` is the genuine deadline expiry
/// (`WAIT_TIMEOUT` 258) only; `failed` is `WAIT_FAILED`/abandoned, counted
/// separately and never merged into timeout. `notify` is any extra
/// notification handle (directory watch or async completion): always a full
/// turn, since the file or result still needs its poll/drain. Ack-only turns
/// drain acks and service the pending finish without reposting, reconciling,
/// or settings/input work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WaitWake {
    pub(super) input: bool,
    pub(super) ack: bool,
    pub(super) message: bool,
    pub(super) notify: bool,
    pub(super) timeout: bool,
    pub(super) failed: bool,
}

impl WaitWake {
    /// Full owner turn: fresh input, real messages, an extra notification,
    /// the genuine deadline expiry (which preserves the armed retry /
    /// restore cadences), or the pre-existing failed-wait fallback
    /// path (unchanged control flow; only the counter differs).
    /// Hook-callback events collected after the wait also force a full turn
    /// at the call site, so no input starves behind ack traffic.
    #[must_use]
    pub(super) const fn full_turn(self) -> bool {
        self.input || self.message || self.notify || self.timeout || self.failed
    }
}

/// Input pump wait split `(turns, waits, work, msg, timeout, failed)` for
/// one [`pump_waits_line`] report: one coherent diag-slot snapshot.
pub(super) type InputWaitSplit = (u64, u64, u64, u64, u64, u64);
/// Renderer wait split `(waits, work, msg, timeout, failed, acks)` for one
/// [`pump_waits_line`] report: four independent atomic loads plus the ack
/// sequence, so a concurrent bump can skew the sum by one.
pub(super) type RenderWaitSplit = (u64, u64, u64, u64, u64, u64);

/// Trace-only outer-wait return counts (outer product wait only; the
/// focus/proof `pump_wait` path never constructs one of these). Reason hits
/// count set `WaitWake` flags per return, so combinations (ack plus messages
/// is common) can exceed `waits`; `timeout` counts genuine 258 expiries only
/// while `failed` counts `WAIT_FAILED`/abandoned separately; `ack_only`
/// counts the early-return subset. Timeout-cause attribution rides the same
/// counters: `wait_staged` counts staged zero-timeout collects,
/// `src_timeouts` counts genuine timeouts per [`OwnerWaitSource`]
/// discriminant (staged collects land in the `Staged` bucket),
/// `zero_future_subms` counts unstaged zero-requested timeouts whose winning
/// deadline was still in the future at selection (sub-millisecond remainder
/// meeting the millisecond conversion), `zero_already_due` counts unstaged
/// zero-requested timeouts already due at selection, and `early_timeouts`
/// counts timeouts returning before the requested duration elapsed.
/// `wake_detail_suppressed` counts trace-only wake-attribution detail rows
/// omitted as filtered empty-message detail (message-only wait with no
/// retained effective hook evidence); total wait accounting above is
/// unchanged, and the count rides the existing naturally emitted/final
/// `pump-waits` summary with no timer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct OwnerWaitCounts {
    pub(super) waits: u64,
    pub(super) ack_only: u64,
    pub(super) input: u64,
    pub(super) ack: u64,
    pub(super) msg: u64,
    pub(super) notify: u64,
    pub(super) timeout: u64,
    pub(super) failed: u64,
    pub(super) wait_staged: u64,
    pub(super) src_timeouts: [u64; OWNER_WAIT_SOURCE_ORDER.len()],
    pub(super) zero_future_subms: u64,
    pub(super) zero_already_due: u64,
    pub(super) early_timeouts: u64,
    pub(super) wake_detail_suppressed: u64,
}

impl OwnerWaitCounts {
    /// One outer wait return: one `waits` plus one hit per set reason flag.
    /// The accompanying [`OwnerWaitDiag`] is pure bookkeeping (no wake, no
    /// actuation): staged collects count separately, genuine timeouts land
    /// in their cause bucket, and early/zero-requested expiries split out.
    pub(super) fn note_wait(&mut self, wait: WaitWake, diag: OwnerWaitDiag) {
        self.waits = self.waits.saturating_add(1);
        if wait.input {
            self.input = self.input.saturating_add(1);
        }
        if wait.ack {
            self.ack = self.ack.saturating_add(1);
        }
        if wait.message {
            self.msg = self.msg.saturating_add(1);
        }
        if wait.notify {
            self.notify = self.notify.saturating_add(1);
        }
        if wait.timeout {
            self.timeout = self.timeout.saturating_add(1);
        }
        if wait.failed {
            self.failed = self.failed.saturating_add(1);
        }
        if diag.staged {
            self.wait_staged = self.wait_staged.saturating_add(1);
        }
        if wait.timeout {
            let bucket = diag.source as usize;
            if bucket < self.src_timeouts.len() {
                self.src_timeouts[bucket] = self.src_timeouts[bucket].saturating_add(1);
            }
            if !diag.staged && diag.requested_ms == 0 {
                if diag.already_due {
                    self.zero_already_due = self.zero_already_due.saturating_add(1);
                } else {
                    self.zero_future_subms = self.zero_future_subms.saturating_add(1);
                }
            }
            if diag.elapsed_ms < u64::from(diag.requested_ms) {
                self.early_timeouts = self.early_timeouts.saturating_add(1);
            }
        }
    }

    /// One ack-only early return (a subset of `waits`, never a full turn).
    pub(super) fn note_ack_only(&mut self) {
        self.ack_only = self.ack_only.saturating_add(1);
    }

    /// One omitted wake-attribution detail row: filtered empty-message
    /// detail only (a filtered row means no retained wake detail, not proof
    /// of no owner work). Saturating; total wait accounting is unchanged.
    pub(super) fn note_suppressed_detail(&mut self) {
        self.wake_detail_suppressed = self.wake_detail_suppressed.saturating_add(1);
    }
}

/// Pure trace-only pump-waits report line shared by the periodic throttle
/// (emitted on naturally occurring owner turns only, never tied to a
/// monitor check) and the clean-loop-exit final flush (so quiet runs still
/// leave one measurable accumulated wait split). Takes only read-only
/// snapshots: the owner counts plus the input-diag six-tuple
/// `(turns, waits, work, msg, timeout, failed)` and the renderer six-tuple
/// `(waits, work, msg, timeout, failed, acks)`. No locks, no drains, no
/// syscalls: calling it twice changes nothing, and it cannot wake, arm, or
/// actuate anything. `flushed` marks the lifecycle (`"end-of-run"` on the
/// final flush, `None` on periodic lines).
pub(super) fn pump_waits_line(
    ow: &OwnerWaitCounts,
    input: InputWaitSplit,
    render: RenderWaitSplit,
    flushed: Option<&str>,
) -> serde_json::Value {
    let mut line = serde_json::json!({
        "event": "pump-waits",
        "owner_waits": ow.waits,
        "owner_ack_only": ow.ack_only,
        "owner_input": ow.input,
        "owner_ack": ow.ack,
        "owner_msg": ow.msg,
        "owner_notify": ow.notify,
        "owner_timeout": ow.timeout,
        "owner_failed": ow.failed,
        "owner_wait_staged": ow.wait_staged,
        "owner_src_timeouts": ow.src_timeouts,
        "owner_src_order": OWNER_WAIT_SOURCE_ORDER,
        "owner_zero_future_subms": ow.zero_future_subms,
        "owner_zero_already_due": ow.zero_already_due,
        "owner_early_timeouts": ow.early_timeouts,
        "owner_wake_detail_suppressed": ow.wake_detail_suppressed,
        "input_turns": input.0,
        "input_waits": input.1,
        "input_work": input.2,
        "input_msg": input.3,
        "input_timeout": input.4,
        "input_failed": input.5,
        "render_waits": render.0,
        "render_work": render.1,
        "render_msg": render.2,
        "render_timeout": render.3,
        "render_failed": render.4,
        "render_acks": render.5,
        "scope": "outer-only-plus-native-waits",
        "excludes": "focus-proof-nested-waits,stop-short-circuit",
    });
    if let Some(flushed) = flushed {
        line["flushed"] = serde_json::Value::from(flushed);
    }
    line
}

#[derive(Debug, Clone)]
pub(super) struct ObservedWindow {
    pub(super) hwnd: u64,
    pub(super) token: String,
    /// Native outer rectangle from the same `GetWindowRect` read the frame
    /// insets were measured against: one coherent observe pair, never a
    /// second torn read.
    pub(super) outer: Rect,
    pub(super) visible: Rect,
    pub(super) insets: FrameInsets,
    pub(super) identity: ObservedTarget,
    pub(super) facts: WindowFacts,
    /// Fresh visible-membership lifetime tag (`MEMBER_TAG_PROP`), read with
    /// the same observation. This is the ONLY membership stamp the receipt
    /// paths may compare against the stored tag. `None` reads as unstamped
    /// (hold), never as proof.
    pub(super) member_tag: Option<String>,
}

pub(super) fn class_of(hwnd: HWND) -> String {
    crate::ffi::class_name(hwnd as usize as u64)
}

/// Bound on cached observed process facts. One entry per live foreign
/// process; dead entries are swept every observation pass, so a long session
/// touching many short-lived apps stays bounded.
const OBSERVED_PROCESS_CACHE_CAP: usize = 64;

/// One held query-limited handle with the two reads that stay fresh per
/// observation. The handle pins the process creation for its whole lifetime,
/// so facts keyed by PID can never outlive their process and a recycled PID
/// must open a new handle before it can be observed.
type IdentityResult<T> = std::result::Result<T, crate::native::IdentityError>;

trait ProcessPin {
    fn integrity(&self) -> IdentityResult<u32>;
    fn liveness(&self) -> IdentityResult<bool>;
}

impl ProcessPin for HeldProcess {
    fn integrity(&self) -> IdentityResult<u32> {
        HeldProcess::integrity(self)
    }

    fn liveness(&self) -> IdentityResult<bool> {
        HeldProcess::liveness(self)
    }
}

/// Facts that are immutable inside one pinned process lifetime: creation
/// key, user SID, session id, and image path. Integrity stays a live token
/// read, and the per-HWND lifetime tag is read from the window itself on
/// every observation.
struct CachedObservedProcess {
    pid: u32,
    identity: crate::model::ProcessIdentity,
    pin: Box<dyn ProcessPin>,
}

thread_local! {
    static OBSERVED_PROCESSES: std::cell::RefCell<Vec<CachedObservedProcess>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Read the live HWND owner PID (test seam first, then the production read).
fn live_window_pid(hwnd_u64: u64) -> u32 {
    #[cfg(test)]
    if let Some(pid) = TEST_WINDOW_PIDS.with(|pids| pids.borrow().get(&hwnd_u64).copied()) {
        return pid;
    }
    crate::ffi::window_pid(hwnd_u64)
}

/// Open one observed process pin. Test-only seam scripts the open outcome so
/// cache reuse and invalidation are provable without native processes; the
/// production path is the existing [`HeldProcess`] open plus identity read.
fn open_observed_process(pid: u32) -> Option<(Box<dyn ProcessPin>, crate::model::ProcessIdentity)> {
    #[cfg(test)]
    {
        TEST_PROCESS_OPENS.with(|count| count.set(count.get().saturating_add(1)));
        if let Some(script) = TEST_PROCESS_SCRIPTS.with(|scripts| {
            scripts
                .borrow_mut()
                .get_mut(&pid)
                .and_then(std::collections::VecDeque::pop_front)
        }) {
            return Some((Box::new(script.pin), script.identity));
        }
    }
    let held = HeldProcess::open(pid).ok()?;
    let identity = held.identity().ok()?;
    Some((Box::new(held), identity))
}

/// Resolve one process's observable facts, reusing the pinned handle only
/// while it strictly proves the same live process. Integrity is re-read on
/// every reuse; a denied or unreadable read is never cached as admitted and
/// the next observation retries it.
fn observed_process_facts(pid: u32) -> Option<(crate::model::ProcessIdentity, u32)> {
    OBSERVED_PROCESSES.with(|cache| {
        let mut cache = cache.borrow_mut();
        let mut reused = None;
        if let Some(index) = cache.iter().position(|entry| entry.pid == pid) {
            if cache[index].pin.liveness().ok() == Some(true) {
                reused = Some(index);
            } else {
                // Exited or unreadable: the pinned object no longer proves
                // this PID's current creation, so drop it before reopening.
                cache.remove(index);
            }
        }
        if let Some(index) = reused {
            let integrity = cache[index].pin.integrity().ok()?;
            return Some((cache[index].identity.clone(), integrity));
        }
        let (pin, identity) = open_observed_process(pid)?;
        let integrity = pin.integrity().ok()?;
        let entry = CachedObservedProcess {
            pid,
            identity: identity.clone(),
            pin,
        };
        if cache.len() >= OBSERVED_PROCESS_CACHE_CAP {
            cache.remove(0);
        }
        cache.push(entry);
        Some((identity, integrity))
    })
}

/// Drop every cached process whose held handle no longer proves it alive.
/// Runs once at each observation pass so exited apps never keep their process
/// object (and query handle) pinned across the rest of the session. Eviction
/// is not a death inference: an unreadable liveness read drops the cache
/// entry and the next observation reopens fail-closed.
pub(super) fn sweep_observed_processes() {
    OBSERVED_PROCESSES.with(|cache| {
        cache
            .borrow_mut()
            .retain(|entry| entry.pin.liveness().ok() == Some(true));
    });
}

pub(super) fn window_identity(
    hwnd: HWND,
    hwnd_u64: u64,
    me: &ProcessIdentity,
) -> Option<ObservedTarget> {
    let pid = live_window_pid(hwnd as usize as u64);
    // The owner never tiles its own process. Its separate-process Settings
    // UI (same executable, settings class) is an ordinary slotless member
    // via the dialog gate below, not here.
    if pid == 0 || pid == me.pid {
        return None;
    }
    let (ident, rid) = observed_process_facts(pid)?;
    if ident.pid != pid {
        return None;
    }
    if ident.user_sid != me.user_sid || ident.session_id != me.session_id {
        return None;
    }
    if !is_medium_rid(rid) {
        return None;
    }
    Some(ObservedTarget {
        hwnd: hwnd_u64,
        pid,
        process_creation: ident.process_creation,
        exe_path: ident.exe_path,
        user_sid: ident.user_sid,
        session_id: ident.session_id,
    })
}

#[cfg(test)]
struct TestOpenScript {
    identity: crate::model::ProcessIdentity,
    pin: TestProcessPin,
}

#[cfg(test)]
struct TestProcessPin {
    alive: std::rc::Rc<std::cell::Cell<bool>>,
    integrity: std::rc::Rc<std::cell::Cell<Option<std::result::Result<u32, ()>>>>,
}

#[cfg(test)]
impl ProcessPin for TestProcessPin {
    fn integrity(&self) -> IdentityResult<u32> {
        match self.integrity.get() {
            Some(Ok(rid)) => Ok(rid),
            Some(Err(())) | None => Err(crate::native::IdentityError::Absent),
        }
    }

    fn liveness(&self) -> IdentityResult<bool> {
        Ok(self.alive.get())
    }
}

#[cfg(test)]
thread_local! {
    static TEST_WINDOW_PIDS: std::cell::RefCell<std::collections::HashMap<u64, u32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static TEST_PROCESS_SCRIPTS: std::cell::RefCell<
        std::collections::HashMap<u32, std::collections::VecDeque<TestOpenScript>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    static TEST_PROCESS_OPENS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Scripted observed process for one test: the returned control flips
/// liveness and the integrity read on the exact `HeldProcess` stand-in the
/// next open (or the cached reuse) reads.
#[cfg(test)]
#[derive(Clone)]
pub(super) struct TestObservedProcess {
    alive: std::rc::Rc<std::cell::Cell<bool>>,
    integrity: std::rc::Rc<std::cell::Cell<Option<std::result::Result<u32, ()>>>>,
}

#[cfg(test)]
impl TestObservedProcess {
    pub(super) fn kill(&self) {
        self.alive.set(false);
    }

    pub(super) fn set_integrity(&self, integrity: std::result::Result<u32, ()>) {
        self.integrity.set(Some(integrity));
    }
}

/// Script the next observed-process open for `pid`. Each call queues one
/// handle outcome; an unscripted open falls through to the production path.
#[cfg(test)]
pub(super) fn inject_observed_process(
    pid: u32,
    identity: crate::model::ProcessIdentity,
    alive: bool,
    integrity: std::result::Result<u32, ()>,
) -> TestObservedProcess {
    let control = TestObservedProcess {
        alive: std::rc::Rc::new(std::cell::Cell::new(alive)),
        integrity: std::rc::Rc::new(std::cell::Cell::new(Some(integrity))),
    };
    TEST_PROCESS_SCRIPTS.with(|scripts| {
        scripts
            .borrow_mut()
            .entry(pid)
            .or_default()
            .push_back(TestOpenScript {
                identity,
                pin: TestProcessPin {
                    alive: std::rc::Rc::clone(&control.alive),
                    integrity: std::rc::Rc::clone(&control.integrity),
                },
            });
    });
    control
}

/// Script the live HWND owner PID for observation tests.
#[cfg(test)]
pub(super) fn inject_observed_window_pid(hwnd: u64, pid: u32) {
    TEST_WINDOW_PIDS.with(|pids| {
        pids.borrow_mut().insert(hwnd, pid);
    });
}

#[cfg(test)]
thread_local! {
    /// Scripted drag-preview probe outcomes by HWND (test-only, offline):
    /// stands in for the single-window `observe_window` probe the refresh
    /// runs after a bound preview. A scripted `Some` is returned exactly;
    /// unscripted HWNDs fall through to the production read, so fixtures
    /// stay native-free without a native call. Cleared with
    /// [`clear_observed_process_cache`].
    static TEST_DRAG_PREVIEW_PROBES: std::cell::RefCell<
        std::collections::HashMap<u64, std::result::Result<ObservedWindow, ObserveFailure>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Script one drag-preview probe outcome for `hwnd` (test-only, offline).
/// `Ok` stands in for a successful single-window probe; `Err` for a
/// failed one (the production `no-target` shape stays the caller's).
#[cfg(test)]
pub(super) fn inject_drag_preview_probe(
    hwnd: u64,
    outcome: std::result::Result<ObservedWindow, ObserveFailure>,
) {
    TEST_DRAG_PREVIEW_PROBES.with(|probes| {
        probes.borrow_mut().insert(hwnd, outcome);
    });
}

/// Scripted drag-preview probe for `hwnd` when one stands scripted:
/// outer `None` means no script stands in (fall through to the production
/// read); inner `Some`/`None` select success/failure exactly.
#[cfg(test)]
pub(super) fn drag_preview_probe_scripted(hwnd: u64) -> Option<Option<ObservedWindow>> {
    TEST_DRAG_PREVIEW_PROBES.with(|probes| {
        probes
            .borrow()
            .get(&hwnd)
            .map(|outcome| outcome.as_ref().ok().cloned())
    })
}

/// Number of observed-process open attempts in this test thread.
#[cfg(test)]
pub(super) fn observed_process_open_count() -> u32 {
    TEST_PROCESS_OPENS.with(std::cell::Cell::get)
}

/// Drop all observation-cache fixtures and cached entries for this thread.
#[cfg(test)]
pub(super) fn clear_observed_process_cache() {
    OBSERVED_PROCESSES.with(|cache| cache.borrow_mut().clear());
    TEST_WINDOW_PIDS.with(|pids| pids.borrow_mut().clear());
    TEST_PROCESS_SCRIPTS.with(|scripts| scripts.borrow_mut().clear());
    TEST_PROCESS_OPENS.with(|count| count.set(0));
    TEST_DRAG_PREVIEW_PROBES.with(|probes| probes.borrow_mut().clear());
}

/// Cached PIDs in this test thread, for sweep assertions.
#[cfg(test)]
pub(super) fn cached_observed_pids() -> Vec<u32> {
    OBSERVED_PROCESSES.with(|cache| cache.borrow().iter().map(|entry| entry.pid).collect())
}

/// Fresh foreground lifetime for renderer-posted frames: pid/creation plus
/// the visible-membership tag, or `None` when the foreground is missing,
/// ours, or unreadable. The renderer refuses narrowly on `None` per the
/// binding contract (no unprovable stale show); readable unchanged
/// foregrounds keep ordinary unfocused-hold behavior. The target/mover
/// fence still applies independently, and the owner re-fences on its next
/// refresh.
pub(super) fn foreground_lifetime(me: &ProcessIdentity) -> Option<WindowLifetime> {
    let foreground = crate::ffi::foreground_window();
    if foreground == 0 {
        return None;
    }
    let identity = window_identity(foreground as isize as HWND, foreground, me)?;
    Some(WindowLifetime {
        pid: identity.pid,
        creation: identity.process_creation,
        member_tag: crate::product_hide::sys::read_member_tag(foreground),
    })
}

/// Identity plus distinct window state known after identity resolution but
/// before any frame query: the stable token and the full frozen-matchable
/// identity survive even when DWM has no frame to read.
#[derive(Debug, Clone)]
pub struct KnownIdentity {
    pub identity: ObservedTarget,
    pub token: String,
}

/// Failure modes of [`observe_window`]. Identity and state stay available
/// independently of geometry: a minimized (or otherwise frameless) window
/// reports its known identity with an accurate reason instead of masquerading
/// as a changed identity, and its token stays stable across ticks.
#[derive(Debug, Clone)]
pub enum ObserveFailure {
    /// Identity never resolved (invisible, vanished, foreign session/SID,
    /// elevated, or unreadable owner): a true unknown, counted in aggregate.
    Unknown,
    /// Identity resolved: retain it, keep its token stable, and skip geometry
    /// with this reason. Boxed: the identity is large and only travels the
    /// cold failure path. `Minimized` is decided from window state before any
    /// frame query; `Unreadable` means the frames failed after identity.
    Known(Box<KnownIdentity>, SkipReason),
}

/// Observe one window fully: identity/state first, geometry second. `IsIconic`
/// is read before any frame query because iconic windows have no DWM frame;
/// a minimized window returns its known identity with `Minimized` rather than
/// an identity error. DWM cloak-query failure fails closed as `Unreadable`,
/// never as eligible. Fullscreen uses whole `rcMonitor` bounds via the
/// portable predicate: captionless covering any monitor's full rect, never
/// dimensions alone.
pub(super) fn observe_window(
    hwnd: HWND,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
    site: super::trace::ObserveSite,
) -> std::result::Result<ObservedWindow, ObserveFailure> {
    observe_window_inner(hwnd, me, fulls, tokens, false, site)
}

/// Fresh facts read of a hidden window the caller already proved: the
/// caller holds the exact owned committed hidden claim (ledger plus
/// identity/lifetime gates) for this HWND, and the window still reads
/// invisible. Bypasses only the visible gate; every other read (identity,
/// iconic, frames, cloak, style, class, fullscreen predicate) is the
/// shared path, so the facts carry the same classification as a visible
/// read. The caller decides the safety use; this never proves visibility.
pub(super) fn observe_window_hidden_verified(
    hwnd: HWND,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
    site: super::trace::ObserveSite,
) -> std::result::Result<ObservedWindow, ObserveFailure> {
    observe_window_inner(hwnd, me, fulls, tokens, true, site)
}

fn observe_window_inner(
    hwnd: HWND,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
    allow_hidden: bool,
    site: super::trace::ObserveSite,
) -> std::result::Result<ObservedWindow, ObserveFailure> {
    // One shared span: total, apply context, and the caller's site
    // all record this same elapsed value (trace-only `site`).
    let _cost_span = super::trace::cost_observe_span(site);
    use ObserveFailure::{Known, Unknown};
    let hwnd_u64 = hwnd as usize as u64;
    if !allow_hidden && !crate::ffi::is_visible(hwnd_u64) {
        return Err(Unknown);
    }
    let identity = window_identity(hwnd, hwnd_u64, me).ok_or(Unknown)?;
    let token = tokens.token_for(hwnd_u64, &identity.process_creation);
    // Token clones below are per-failure (cold paths); the final use moves.
    let known = |reason| {
        Known(
            Box::new(KnownIdentity {
                identity: identity.clone(),
                token: token.clone(),
            }),
            reason,
        )
    };
    // Window state before frames: an iconic window has no composited frame,
    // so its DWM queries would fail spuriously below.
    if crate::ffi::is_iconic(hwnd_u64) {
        return Err(known(SkipReason::Minimized));
    }
    let Some(outer_raw) = crate::ffi::window_rect(hwnd_u64) else {
        return Err(known(SkipReason::Unreadable));
    };
    let outer = rect_from_win(outer_raw).ok_or_else(|| known(SkipReason::Unreadable))?;
    let visible = match crate::ffi::extended_frame_bounds(hwnd_u64) {
        Some(visible_raw) => {
            rect_from_win(visible_raw).ok_or_else(|| known(SkipReason::Unreadable))?
        }
        None => return Err(known(SkipReason::Unreadable)),
    };
    if !tiler_core::bounds::valid_carried_rect(visible.x, visible.y, visible.w, visible.h) {
        return Err(known(SkipReason::Unreadable));
    }
    let Some(cloaked) = crate::ffi::cloaked(hwnd_u64) else {
        return Err(known(SkipReason::Unreadable));
    };
    let style = crate::ffi::window_style(hwnd_u64);
    let Some(exstyle) = crate::ffi::window_exstyle_checked(hwnd_u64) else {
        return Err(known(SkipReason::Unreadable));
    };
    let owned = crate::ffi::owner_of(hwnd_u64) != 0;
    let class = class_of(hwnd);
    let shell_kind = crate::tiling::shell_kind_of(&class, &identity.exe_path);
    let captionless = style & WS_CAPTION == 0;
    let facts = WindowFacts {
        visible: crate::ffi::is_visible(hwnd_u64),
        minimized: crate::ffi::is_iconic(hwnd_u64),
        maximized: crate::ffi::is_zoomed(hwnd_u64),
        cloaked,
        elevated: false,
        shell_kind,
        tool_window: exstyle & WS_EX_TOOLWINDOW != 0,
        owned,
        captionless_fullscreen: is_borderless_fullscreen(captionless, visible, fulls),
        no_activate: exstyle & WS_EX_NOACTIVATE != 0,
        topmost: exstyle & windows_sys::Win32::UI::WindowsAndMessaging::WS_EX_TOPMOST != 0,
        // Own Settings rides the ordinary membership gate (never a
        // dialog); generic unowned `#32770` dialogs still refuse.
        dialog: crate::tiling::workspace_dialog_refuses(
            &class,
            owned,
            &identity.exe_path,
            &me.exe_path,
        ),
    };
    Ok(ObservedWindow {
        hwnd: hwnd_u64,
        token,
        outer,
        visible,
        insets: FrameInsets::measure(outer, visible),
        identity,
        facts,
        member_tag: crate::product_hide::sys::read_member_tag(hwnd_u64),
    })
}

#[cfg(test)]
mod cause_tests {
    use super::*;

    fn clear_queue() {
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
    }

    #[test]
    fn wake_causes_classify_distinctly() {
        // Pure rule: foreground, visibility, topology, and unknown never
        // share a cause. The wake filter itself is unchanged (asserted
        // alongside so a cause edit cannot widen the hook scope).
        assert!(window_edge_wakes(EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW));
        assert_eq!(wake_cause(EVENT_SYSTEM_FOREGROUND), HookCause::Foreground);
        for event in [EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE] {
            assert!(window_edge_wakes(event, OBJID_WINDOW));
            assert_eq!(wake_cause(event), HookCause::Visibility);
        }
        for event in [
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_LOCATIONCHANGE,
        ] {
            assert!(window_edge_wakes(event, OBJID_WINDOW));
            assert_eq!(wake_cause(event), HookCause::Other);
        }
        assert!(!window_edge_wakes(EVENT_OBJECT_SHOW, OBJID_WINDOW + 1));
        assert_eq!(wake_cause(EVENT_SYSTEM_MOVESIZESTART), HookCause::Unknown);
    }

    #[test]
    fn every_cause_survives_summary_and_still_invalidates() {
        // Each cause pushed alone: the non-consuming production poll
        // (`hook_edges_pending`) reads true without draining, and the peek
        // still reports that same cause afterwards. Every cause therefore
        // still trips the pre-setter gate exactly like the old bare wake.
        for (hwnd, cause) in [
            (1, HookCause::Foreground),
            (2, HookCause::Visibility),
            (3, HookCause::Other),
            (4, HookCause::Unknown),
        ] {
            clear_queue();
            push_hook(HookEvent::Wake(WakeEdge::test(hwnd, cause)));
            assert!(hook_edges_pending(), "{cause:?} must invalidate");
            let summary = hook_cause_summary();
            assert_eq!(summary, vec![(cause.as_str(), 1)], "{cause:?} survives");
            assert!(hook_edges_pending(), "{cause:?} peek must not drain");
            clear_queue();
        }
        // Gesture edges fold to one `gesture` bucket and invalidate too;
        // mixed batches keep every wake cause distinct (coalescing only the
        // semantically equivalent movement edges).
        clear_queue();
        push_hook(HookEvent::Wake(WakeEdge::test(11, HookCause::Foreground)));
        push_hook(HookEvent::Wake(WakeEdge::test(12, HookCause::Visibility)));
        push_hook(HookEvent::MoveSizeStart(13, 7));
        push_hook(HookEvent::MoveSizeEnd(13, None, 7));
        assert!(hook_edges_pending());
        assert_eq!(
            hook_cause_summary(),
            vec![("foreground", 1), ("visibility", 1), ("gesture", 2)]
        );
        assert!(hook_edges_pending(), "summary peek must not drain");
        clear_queue();
        assert!(!hook_edges_pending());
        assert!(hook_cause_summary().is_empty());
    }

    #[test]
    fn exact_event_kind_survives_without_coalescing() {
        // CREATE/DESTROY/LOCATION share the gate cause but keep distinct
        // exact kinds plus exact native fields; the cause summary still
        // folds them to `other` so the gate is unchanged. The join runs
        // the production validator with no members, hence `no-member`.
        fn join(hwnd: u64, snapshot: &DeliverySnapshot) -> (bool, Option<String>, &'static str) {
            let (token, reason) = join_delivery_token(hwnd, snapshot, &[]);
            (false, token, reason)
        }
        clear_queue();
        let create = WakeEdge::test_with_event(
            21,
            EVENT_OBJECT_CREATE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(101),
                tag: Some("aa".to_owned()),
            },
        );
        let destroy =
            WakeEdge::test_with_event(21, EVENT_OBJECT_DESTROY, DeliverySnapshot::Unknown);
        let location = WakeEdge::test_with_event(
            21,
            EVENT_OBJECT_LOCATIONCHANGE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(101),
                tag: Some("aa".to_owned()),
            },
        );
        assert_eq!(create.cause, HookCause::Other);
        assert_eq!(destroy.cause, HookCause::Other);
        assert_eq!(location.cause, HookCause::Other);
        assert_eq!(create.kind_str(), "create");
        assert_eq!(destroy.kind_str(), "destroy");
        assert_eq!(location.kind_str(), "location");
        assert_ne!(create, destroy);
        assert_ne!(create, location);
        push_hook(HookEvent::Wake(create.clone()));
        push_hook(HookEvent::Wake(destroy.clone()));
        push_hook(HookEvent::Wake(location.clone()));
        assert_eq!(hook_cause_summary(), vec![("other", 3)]);
        assert!(hook_edges_pending(), "peek must not drain");
        let (rows, omitted) = pending_edge_rows(join, |_| None);
        assert_eq!(omitted, 0);
        let kinds: Vec<&str> = rows
            .iter()
            .map(|row| row["kind"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(kinds, vec!["create", "destroy", "location"]);
        for row in &rows {
            assert_eq!(row["token"], serde_json::Value::Null);
            assert_eq!(row["join"], serde_json::json!("no-member"));
        }
        // Exact native fields survive the queue round-trip.
        assert_eq!(create.event, EVENT_OBJECT_CREATE);
        assert_eq!(create.id_object, OBJID_WINDOW);
        assert_eq!((create.thread, create.time), (7, 9));
        clear_queue();
    }

    #[test]
    fn same_hwnd_distinct_deliveries_never_conflate() {
        // One HWND number, two member-tag generations: both delivery reads
        // stay ambiguous through the production validator, even when a
        // read exactly matches one generation's stored tag.
        let members = [
            MemberJoinView {
                hwnd: 31,
                pid: 201,
                token: "wA",
                stored_tag: Some("tag-a"),
            },
            MemberJoinView {
                hwnd: 31,
                pid: 201,
                token: "wB",
                stored_tag: Some("tag-b"),
            },
        ];
        let join = |hwnd: u64, snapshot: &DeliverySnapshot| {
            let (token, reason) = join_delivery_token(hwnd, snapshot, &members);
            (true, token, reason)
        };
        let first = WakeEdge::test_with_event(
            31,
            EVENT_OBJECT_LOCATIONCHANGE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(201),
                tag: Some("tag-a".to_owned()),
            },
        );
        let second = WakeEdge::test_with_event(
            31,
            EVENT_OBJECT_LOCATIONCHANGE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(201),
                tag: Some("tag-b".to_owned()),
            },
        );
        assert_ne!(first, second, "tag change must be a distinct edge");
        clear_queue();
        push_hook(HookEvent::Wake(first));
        push_hook(HookEvent::Wake(second));
        let (rows, _) = pending_edge_rows(join, |_| Some("SomeClass".to_owned()));
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row["managed"], serde_json::json!(true));
            assert_eq!(row["token"], serde_json::Value::Null);
            assert_eq!(row["join"], serde_json::json!("ambiguous"));
            assert_eq!(row["delivery"], serde_json::json!("delivery-read"));
            assert_eq!(row["tagged"], serde_json::json!(true));
            assert_eq!(row["class"], serde_json::json!("SomeClass"));
        }
        // No thread, time, pid, or tag values leak into product rows.
        for row in &rows {
            assert!(row.get("thread").is_none());
            assert!(row.get("time").is_none());
            assert!(row.get("pid").is_none());
            assert!(row.get("hwnd").is_none());
        }
        clear_queue();
    }

    #[test]
    fn single_generation_still_validates_pid_and_tag() {
        // A lone candidate is not enough: the delivery read must match the
        // stored pid plus the stored tag. A stale tag (edge predating
        // reuse), a wrong pid, and an unknown delivery all report null
        // with their reason; only the exact match joins.
        let members = [MemberJoinView {
            hwnd: 33,
            pid: 202,
            token: "w7",
            stored_tag: Some("tag-new"),
        }];
        let join = |hwnd: u64, snapshot: &DeliverySnapshot| {
            let (token, reason) = join_delivery_token(hwnd, snapshot, &members);
            (true, token, reason)
        };
        let stale = WakeEdge::test_with_event(
            33,
            EVENT_OBJECT_CREATE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(202),
                tag: Some("tag-old".to_owned()),
            },
        );
        let wrong_pid = WakeEdge::test_with_event(
            33,
            EVENT_OBJECT_LOCATIONCHANGE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(999),
                tag: Some("tag-new".to_owned()),
            },
        );
        let unknown =
            WakeEdge::test_with_event(33, EVENT_OBJECT_DESTROY, DeliverySnapshot::Unknown);
        let fresh = WakeEdge::test_with_event(
            33,
            EVENT_OBJECT_LOCATIONCHANGE,
            DeliverySnapshot::DeliveryRead {
                pid: Some(202),
                tag: Some("tag-new".to_owned()),
            },
        );
        clear_queue();
        push_hook(HookEvent::Wake(stale));
        push_hook(HookEvent::Wake(wrong_pid));
        push_hook(HookEvent::Wake(unknown));
        push_hook(HookEvent::Wake(fresh));
        let (rows, _) = pending_edge_rows(join, |_| None);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["token"], serde_json::Value::Null);
        assert_eq!(rows[0]["join"], serde_json::json!("tag-mismatch"));
        assert_eq!(rows[1]["token"], serde_json::Value::Null);
        assert_eq!(rows[1]["join"], serde_json::json!("pid-mismatch"));
        assert_eq!(rows[2]["token"], serde_json::Value::Null);
        assert_eq!(rows[2]["join"], serde_json::json!("unknown-delivery"));
        assert_eq!(rows[3]["token"], serde_json::json!("w7"));
        assert_eq!(rows[3]["join"], serde_json::json!("matched"));
        // An empty class reads as null, never fabricated.
        let (rows, _) = pending_edge_rows(join, |_| Some(String::new()));
        assert_eq!(rows[3]["class"], serde_json::Value::Null);
        clear_queue();
    }

    #[test]
    fn pending_rows_bound_copy_and_count_honestly() {
        // Ten queued wakes copy only the first eight rows; the remainder
        // folds into the omitted count and the queue stays intact.
        fn join(hwnd: u64, snapshot: &DeliverySnapshot) -> (bool, Option<String>, &'static str) {
            let (token, reason) = join_delivery_token(hwnd, snapshot, &[]);
            (false, token, reason)
        }
        clear_queue();
        for hwnd in 50..60 {
            push_hook(HookEvent::Wake(WakeEdge::test_with_event(
                hwnd,
                EVENT_OBJECT_LOCATIONCHANGE,
                DeliverySnapshot::DeliveryRead {
                    pid: Some(300),
                    tag: Some("t".to_owned()),
                },
            )));
        }
        let (rows, omitted) = pending_edge_rows(join, |_| None);
        assert_eq!(rows.len(), MAX_PENDING_EDGE_ROWS);
        assert_eq!(omitted, 10 - MAX_PENDING_EDGE_ROWS);
        assert!(hook_edges_pending(), "diag peek must not drain");
        assert_eq!(hook_cause_summary(), vec![("other", 10)]);
        clear_queue();
    }

    #[test]
    fn location_dispatch_stashes_and_snapshots_only_when_tracing_and_not_suspended() {
        clear_queue();
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let event = crate::ffi::WinEvent {
            event: EVENT_OBJECT_LOCATIONCHANGE,
            hwnd: 42,
            id_object: OBJID_WINDOW,
            thread: 11,
            time: 12,
        };
        // The owner sink never handles location anymore: no snapshot,
        // no queue entry from that route.
        let mut owner_calls = 0;
        LoopEventSink::dispatch(event, true, |_, _| {
            owner_calls += 1;
            DeliverySnapshot::Unknown
        });
        assert_eq!(owner_calls, 0, "owner sink must not snapshot location");
        assert!(!hook_edges_pending());
        let captured = DeliverySnapshot::DeliveryRead {
            pid: Some(400),
            tag: Some("tag-f".to_string()),
        };
        let mut calls = 0;
        for (trace, suspended, expect_capture) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let sink = LocationEventSink::new(std::sync::Arc::clone(&wake), trace);
            sink.set_snapshot_suspended(suspended);
            let before = calls;
            assert!(
                sink.dispatch_location(event, |kind, hwnd| {
                    assert_eq!((kind, hwnd), (EVENT_OBJECT_LOCATIONCHANGE, 42));
                    calls += 1;
                    captured.clone()
                }),
                "valid location (incl. suspended) must stash and wake"
            );
            assert_eq!(calls - before, i32::from(expect_capture));
            // Private stash: invisible to the queue and its pending
            // guard until an explicit boundary promotes it.
            assert!(!hook_edges_pending(), "stash must stay invisible");
            assert_eq!(sink.promote_inbox(), 1);
            assert!(hook_edges_pending(), "promoted edge is now pending");
            let HookEvent::Wake(edge) = hook_queue().lock().unwrap().pop().unwrap() else {
                panic!("location must remain a product wake");
            };
            assert_eq!(edge.kind_str(), "location");
            assert_eq!((edge.hwnd, edge.thread, edge.time), (42, 11, 12));
            assert_eq!(
                edge.delivery,
                if expect_capture {
                    captured.clone()
                } else {
                    DeliverySnapshot::Unknown
                }
            );
        }
        clear_queue();
    }

    #[test]
    fn location_sink_drops_bad_shape_without_signal_or_snapshot() {
        clear_queue();
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = LocationEventSink::new(std::sync::Arc::clone(&wake), true);
        use crate::ffi::WinEventSink as _;
        for (event, hwnd, id_object) in [
            (EVENT_OBJECT_LOCATIONCHANGE, 0, OBJID_WINDOW),
            (EVENT_OBJECT_LOCATIONCHANGE, 42, OBJID_WINDOW + 1),
            (EVENT_OBJECT_LOCATIONCHANGE, 42, -3),
            (EVENT_OBJECT_CREATE, 42, OBJID_WINDOW),
        ] {
            sink.on_win_event(crate::ffi::WinEvent {
                event,
                hwnd,
                id_object,
                thread: 11,
                time: 12,
            });
        }
        assert!(
            !crate::ffi::event_signaled(&wake),
            "bad shape must never signal the owner wake"
        );
        assert_eq!(sink.promote_inbox(), 0, "bad shape never stashes");
        assert!(!hook_edges_pending());
        // Pure dispatch seam: snapshot closure untouched for bad shape.
        let mut calls = 0;
        assert!(!sink.dispatch_location(
            crate::ffi::WinEvent {
                event: EVENT_OBJECT_LOCATIONCHANGE,
                hwnd: 0,
                id_object: OBJID_WINDOW,
                thread: 11,
                time: 12,
            },
            |_, _| {
                calls += 1;
                DeliverySnapshot::Unknown
            },
        ));
        assert_eq!(calls, 0);
        // Valid edges signal once (coalesced) and stash one entry per
        // HWND no matter how often the window moves before promotion.
        for _ in 0..3 {
            sink.on_win_event(crate::ffi::WinEvent {
                event: EVENT_OBJECT_LOCATIONCHANGE,
                hwnd: 42,
                id_object: OBJID_WINDOW,
                thread: 11,
                time: 12,
            });
        }
        assert!(
            crate::ffi::event_signaled(&wake),
            "valid edge must signal the coalesced wake"
        );
        assert!(
            !crate::ffi::event_signaled(&wake),
            "auto-reset wake coalesces repeats to one pending wake"
        );
        assert_eq!(sink.promote_inbox(), 1, "same-HWND moves coalesce");
        clear_queue();
    }

    #[test]
    fn location_stash_coalesces_per_hwnd_and_caps_distinct() {
        fn edge(hwnd: isize, queued: u64) -> WakeEdge {
            let mut edge = WakeEdge::test_with_event(
                hwnd,
                EVENT_OBJECT_LOCATIONCHANGE,
                DeliverySnapshot::Unknown,
            );
            edge.queued_mono_ms = queued;
            edge
        }
        let mut stash = LocationStash::new();
        stash.push(edge(42, 1));
        stash.push(edge(42, 2));
        stash.push(edge(43, 3));
        let taken = stash.take();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].hwnd, 42);
        assert_eq!(taken[0].queued_mono_ms, 2, "latest delivery facts win");
        assert_eq!(taken[1].hwnd, 43);
        assert!(stash.is_empty());
        // Cap: distinct HWNDs beyond the bound drop, but replacing an
        // already-stashed HWND still coalesces even at the cap.
        let mut full = LocationStash::new();
        for i in 0..MAX_STASHED_LOCATION_EDGES {
            full.push(edge(1000 + i as isize, i as u64));
        }
        full.push(edge(999_999, 1));
        full.push(edge(1000, 77));
        let taken_full = full.take();
        assert_eq!(taken_full.len(), MAX_STASHED_LOCATION_EDGES);
        assert_eq!(
            taken_full[0].queued_mono_ms, 77,
            "at the cap a repeat still coalesces in place"
        );
    }

    #[test]
    fn foreground_delivery_guard_clears_dedup_on_create_and_drop() {
        assert!(note_foreground_delivery(0xFFC4));
        assert!(!note_foreground_delivery(0xFFC4));
        let guard = ForegroundDeliveryGuard::new();
        assert!(
            note_foreground_delivery(0xFFC4),
            "guard creation must clear a stale dedup"
        );
        assert!(!note_foreground_delivery(0xFFC4));
        drop(guard);
        assert!(
            note_foreground_delivery(0xFFC4),
            "guard drop must clear the dedup"
        );
    }

    #[test]
    fn location_sinks_isolate_suspended_flag_across_threads() {
        clear_queue();
        let make_sink = || {
            std::sync::Arc::new(LocationEventSink::new(
                std::sync::Arc::new(
                    crate::ffi::create_auto_reset_event().expect("wake event created"),
                ),
                true,
            ))
        };
        let captured = DeliverySnapshot::DeliveryRead {
            pid: Some(400),
            tag: Some("tag-f".to_string()),
        };
        let suspended_sink = make_sink();
        suspended_sink.set_snapshot_suspended(true);
        let live_sink = make_sink();
        for (sink, expect_capture, hwnd) in
            [(&suspended_sink, false, 42_u64), (&live_sink, true, 43_u64)]
        {
            let pump_sink = std::sync::Arc::clone(sink);
            let snapshot = captured.clone();
            let pump = std::thread::spawn(move || {
                assert!(pump_sink.dispatch_location(
                    crate::ffi::WinEvent {
                        event: EVENT_OBJECT_LOCATIONCHANGE,
                        hwnd,
                        id_object: OBJID_WINDOW,
                        thread: 11,
                        time: 12,
                    },
                    |_, _| snapshot,
                ));
            });
            pump.join().expect("pump thread dispatch");
            assert_eq!(sink.promote_inbox(), 1, "suspended edges still stash");
            let HookEvent::Wake(edge) = hook_queue().lock().unwrap().pop().unwrap() else {
                panic!("location must remain a product wake");
            };
            assert_eq!(edge.hwnd, hwnd as isize);
            assert_eq!(
                edge.delivery,
                if expect_capture {
                    captured.clone()
                } else {
                    DeliverySnapshot::Unknown
                },
                "only this sink's own flag gates its snapshot"
            );
        }
        clear_queue();
    }

    #[test]
    fn duplicate_foreground_delivery_does_not_republish() {
        // Semantic dedup: only a changed HWND publishes an epoch advance;
        // a repeat of the same delivery must not (it would falsely reset
        // the raw-input wake latch).
        assert!(note_foreground_delivery(0xFFC1));
        assert!(!note_foreground_delivery(0xFFC1));
        assert!(note_foreground_delivery(0xFFC2));
        assert!(note_foreground_delivery(0xFFC1));
    }

    #[test]
    fn destroy_and_unreadable_stay_unknown_and_foreground_preserved() {
        // Destroy short-circuits without reading; an unreadable live edge
        // (no pid, no tag) is also unknown. Foreground keeps its cause.
        // The join runs the production validator: unknown delivery never
        // joins even when the HWND is currently managed.
        let members = [MemberJoinView {
            hwnd: 42,
            pid: 400,
            token: "w9",
            stored_tag: Some("tag-f"),
        }];
        let join = |hwnd: u64, snapshot: &DeliverySnapshot| {
            let (token, reason) = join_delivery_token(hwnd, snapshot, &members);
            (true, token, reason)
        };
        assert_eq!(
            snapshot_delivery(EVENT_OBJECT_DESTROY, 41),
            DeliverySnapshot::Unknown
        );
        assert_eq!(wake_cause(EVENT_SYSTEM_FOREGROUND), HookCause::Foreground);
        assert_eq!(edge_kind_str(EVENT_SYSTEM_FOREGROUND), "foreground");
        clear_queue();
        push_hook(HookEvent::Wake(WakeEdge::test_with_event(
            42,
            EVENT_SYSTEM_FOREGROUND,
            DeliverySnapshot::Unknown,
        )));
        let (rows, _) = pending_edge_rows(join, |_| None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["kind"], serde_json::json!("foreground"));
        assert_eq!(rows[0]["cause"], serde_json::json!("foreground"));
        assert_eq!(rows[0]["delivery"], serde_json::json!("unknown"));
        assert_eq!(rows[0]["token"], serde_json::Value::Null);
        assert_eq!(rows[0]["join"], serde_json::json!("unknown-delivery"));
        assert_eq!(hook_cause_summary(), vec![("foreground", 1)]);
        assert!(hook_edges_pending(), "diag peek must not drain");
        clear_queue();
    }
}

#[cfg(test)]
mod switch_tests {
    use super::*;
    use crate::ffi::WinEventSink;

    #[test]
    fn desktop_switch_event_is_a_recovery_landmark() {
        // The Win32 constant, the pure decode, and the recovery flag
        // agree: a desktop switch latches full recovery, and no other
        // system event in this sink decodes as a landmark.
        assert_eq!(
            EVENT_SYSTEM_DESKTOPSWITCH,
            crate::tray::DESKTOP_SWITCH_EVENT
        );
        let kind = crate::tray::landmark_kind_for_event(EVENT_SYSTEM_DESKTOPSWITCH)
            .expect("desktop switch decodes");
        assert_eq!(kind, crate::tray::LandmarkKind::DesktopSwitch);
        assert!(kind.needs_recovery());
        assert!(crate::tray::landmark_kind_for_event(EVENT_SYSTEM_FOREGROUND).is_none());
        assert!(crate::tray::landmark_kind_for_event(EVENT_SYSTEM_MOVESIZESTART).is_none());
    }

    fn clear_switch() {
        if let Ok(mut queue) = switch_queue().lock() {
            queue.clear();
        }
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        set_switch_diag_enabled(false);
        publish_journey_snapshot(0, 0);
        assert_eq!(take_journey_dropped(), 0);
    }

    #[test]
    fn switch_filter_hook_range_and_kinds() {
        assert!(is_switch_event(EVENT_SYSTEM_SWITCHSTART));
        assert!(is_switch_event(EVENT_SYSTEM_SWITCHEND));
        assert!(!is_switch_event(EVENT_SYSTEM_FOREGROUND));
        assert!(!is_switch_event(EVENT_SYSTEM_MOVESIZESTART));
        assert!(!is_switch_event(EVENT_OBJECT_LOCATIONCHANGE));
        assert_eq!(switch_hook_range(false), None);
        assert_eq!(
            switch_hook_range(true),
            Some((EVENT_SYSTEM_SWITCHSTART, EVENT_SYSTEM_SWITCHEND))
        );
        assert_eq!(switch_kind_str(EVENT_SYSTEM_SWITCHSTART), "switchstart");
        assert_eq!(switch_kind_str(EVENT_SYSTEM_SWITCHEND), "switchend");
        assert_eq!(switch_kind_str(EVENT_SYSTEM_FOREGROUND), "foreground");
        assert_eq!(switch_kind_str(EVENT_OBJECT_LOCATIONCHANGE), "unknown");
        assert!(!window_edge_wakes(EVENT_SYSTEM_SWITCHSTART, OBJID_WINDOW));
        assert!(!window_edge_wakes(EVENT_SYSTEM_SWITCHEND, OBJID_WINDOW));
        assert_eq!(wake_cause(EVENT_SYSTEM_SWITCHSTART), HookCause::Unknown);
    }

    #[test]
    fn disabled_collects_nothing_and_never_wakes() {
        clear_switch();
        let sink = LoopEventSink;
        for event in [
            EVENT_SYSTEM_SWITCHSTART,
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_SWITCHEND,
        ] {
            sink.on_win_event(crate::ffi::WinEvent {
                event,
                hwnd: 11,
                id_object: OBJID_WINDOW,
                thread: 3,
                time: 9,
            });
        }
        assert!(take_switch_edges().is_empty());
        assert!(hook_edges_pending());
        assert_eq!(hook_cause_summary(), vec![("foreground", 1)]);
        clear_switch();
    }

    #[test]
    fn enabled_preserves_callback_order_with_foreground() {
        clear_switch();
        set_switch_diag_enabled(true);
        publish_journey_snapshot(7, 70);
        let sink = JourneyEventSink;
        for (event, hwnd, time) in [
            (EVENT_SYSTEM_SWITCHSTART, 21, 31),
            (EVENT_SYSTEM_FOREGROUND, 21, 32),
            (EVENT_SYSTEM_SWITCHEND, 22, 33),
        ] {
            sink.on_win_event(crate::ffi::WinEvent {
                event,
                hwnd,
                id_object: OBJID_WINDOW,
                thread: 5,
                time,
            });
        }
        // Product path unchanged: the foreground still wakes via the hook queue.
        assert!(hook_edges_pending());
        assert_eq!(hook_cause_summary(), vec![("foreground", 1)]);
        // Diagnostic feed keeps full callback order: START, foreground, END.
        let edges = take_switch_edges();
        assert_eq!(edges.len(), 3);
        assert_eq!(
            edges
                .iter()
                .map(|edge| (edge.event, edge.hwnd, edge.time))
                .collect::<Vec<_>>(),
            vec![
                (EVENT_SYSTEM_SWITCHSTART, 21, 31),
                (EVENT_SYSTEM_FOREGROUND, 21, 32),
                (EVENT_SYSTEM_SWITCHEND, 22, 33),
            ]
        );
        for edge in &edges {
            assert_eq!(
                (
                    edge.thread,
                    edge.observed_command_seq_at_delivery,
                    edge.observed_core_revision_at_delivery
                ),
                (5, 7, 70)
            );
        }
        assert!(take_switch_edges().is_empty());
        clear_switch();
    }

    #[test]
    fn startless_end_records_without_pairing() {
        clear_switch();
        set_switch_diag_enabled(true);
        publish_journey_snapshot(9, 90);
        let sink = JourneyEventSink;
        sink.on_win_event(crate::ffi::WinEvent {
            event: EVENT_SYSTEM_SWITCHEND,
            hwnd: 22,
            id_object: OBJID_WINDOW,
            thread: 5,
            time: 33,
        });
        assert!(!hook_edges_pending());
        let edges = take_switch_edges();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].event, EVENT_SYSTEM_SWITCHEND);
        assert_eq!(edges[0].observed_command_seq_at_delivery, 9);
        assert_eq!(edges[0].observed_core_revision_at_delivery, 90);
        clear_switch();
    }

    #[test]
    fn queue_bound_counts_dropped() {
        clear_switch();
        for hwnd in 0..(MAX_JOURNEY_QUEUE as u64 + 5) {
            push_switch(SwitchEdge {
                hwnd,
                event: EVENT_SYSTEM_SWITCHSTART,
                source_pid: 0,
                source_tid: 0,
                thread: 0,
                time: 0,
                queued_mono_ms: 0,
                observed_foreground_at_delivery: 0,
                observed_command_seq_at_delivery: 0,
                observed_core_revision_at_delivery: 0,
            });
        }
        assert_eq!(take_switch_edges().len(), MAX_JOURNEY_QUEUE);
        assert_eq!(take_journey_dropped(), 5);
        clear_switch();
    }
}

#[cfg(test)]
mod observed_process_tests {
    use super::*;

    const MEDIUM: u32 = 0x2000;
    const HIGH: u32 = 0x3000;

    fn me() -> crate::model::ProcessIdentity {
        crate::model::ProcessIdentity {
            pid: 900,
            process_creation: "creation-owner".to_owned(),
            user_sid: "S-1-test".to_owned(),
            session_id: 1,
            exe_path: "C:\\owner.exe".to_owned(),
        }
    }

    fn app(pid: u32, creation: &str) -> crate::model::ProcessIdentity {
        crate::model::ProcessIdentity {
            pid,
            process_creation: creation.to_owned(),
            user_sid: "S-1-test".to_owned(),
            session_id: 1,
            exe_path: "C:\\app.exe".to_owned(),
        }
    }

    fn identity(hwnd: u64) -> Option<ObservedTarget> {
        window_identity(hwnd as HWND, hwnd, &me())
    }

    #[test]
    fn cache_reuses_one_pin_until_liveness_or_creation_says_otherwise() {
        clear_observed_process_cache();
        inject_observed_window_pid(0x10, 4242);
        let first = inject_observed_process(4242, app(4242, "creation-a"), true, Ok(MEDIUM));
        let observed = identity(0x10).expect("first observation");
        assert_eq!(observed.process_creation, "creation-a");
        let repeated = identity(0x10).expect("cached observation");
        assert_eq!(repeated.process_creation, "creation-a");
        assert_eq!(
            observed_process_open_count(),
            1,
            "a live pinned process must not reopen on the next observation"
        );

        // The pinned object died: the cache drops it and the next open sees
        // the recycled PID as a new creation, never the old facts.
        first.kill();
        let recycled = inject_observed_process(4242, app(4242, "creation-b"), true, Ok(MEDIUM));
        let after = identity(0x10).expect("reopened legacy pid");
        assert_eq!(after.process_creation, "creation-b");
        assert_eq!(
            observed_process_open_count(),
            2,
            "a dead pin must be reopened, never trusted"
        );

        // Integrity is a live read on every reuse: the same pin moving above
        // medium refuses immediately without another open.
        recycled.set_integrity(Ok(HIGH));
        assert!(identity(0x10).is_none(), "elevated must refuse");
        assert_eq!(
            observed_process_open_count(),
            2,
            "integrity re-read must reuse the pinned handle"
        );
        clear_observed_process_cache();
    }

    #[test]
    fn denied_integrity_is_never_cached_as_authorized() {
        clear_observed_process_cache();
        inject_observed_window_pid(0x20, 5150);
        let _denied = inject_observed_process(5150, app(5150, "denied"), true, Err(()));
        assert!(identity(0x20).is_none(), "denied read must fail closed");
        assert_eq!(observed_process_open_count(), 1);
        // The next observation retries the open instead of reusing a denied
        // entry; only a fresh successful read admits the process.
        let _ok = inject_observed_process(5150, app(5150, "denied"), true, Ok(MEDIUM));
        assert!(identity(0x20).is_some());
        assert_eq!(observed_process_open_count(), 2);
        clear_observed_process_cache();
    }

    #[test]
    fn sweep_evicts_exited_pins_before_they_accumulate() {
        clear_observed_process_cache();
        inject_observed_window_pid(0x30, 7001);
        inject_observed_window_pid(0x31, 7002);
        let exited = inject_observed_process(7001, app(7001, "old"), true, Ok(MEDIUM));
        let _live = inject_observed_process(7002, app(7002, "live"), true, Ok(MEDIUM));
        assert!(identity(0x30).is_some());
        assert!(identity(0x31).is_some());
        assert_eq!(cached_observed_pids(), vec![7001, 7002]);

        exited.kill();
        sweep_observed_processes();
        assert_eq!(
            cached_observed_pids(),
            vec![7002],
            "the exited process must not keep its query handle pinned"
        );
        // A later observation of that PID reopens and sees its new creation.
        let _recycled = inject_observed_process(7001, app(7001, "new"), true, Ok(MEDIUM));
        let after = identity(0x30).expect("reopened after sweep");
        assert_eq!(after.process_creation, "new");
        clear_observed_process_cache();
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;

    fn clear_all() {
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
    }

    fn vis_event(event: u32, hwnd: u64) -> crate::ffi::WinEvent {
        crate::ffi::WinEvent {
            event,
            hwnd,
            id_object: OBJID_WINDOW,
            thread: 11,
            time: 12,
        }
    }

    #[test]
    fn owner_sink_drops_show_hide_without_queue_or_generation() {
        // Separation proof, owner side: the owner feed must never
        // dispatch SHOW/HIDE. Snapshot closure untouched, nothing
        // queued, generation unmoved, for both directions and for
        // the trace feed too.
        clear_all();
        let mut calls = 0;
        for ev in [
            vis_event(EVENT_OBJECT_SHOW, 88),
            vis_event(EVENT_OBJECT_HIDE, 88),
        ] {
            LoopEventSink::dispatch(ev, true, |_, _| {
                calls += 1;
                DeliverySnapshot::Unknown
            });
            LoopEventSink::dispatch(ev, false, |_, _| {
                calls += 1;
                DeliverySnapshot::Unknown
            });
        }
        assert_eq!(calls, 0, "owner sink must not snapshot visibility");
        assert!(!hook_edges_pending(), "owner feed enqueues no visibility");
        // No sink was dispatched to here: no sink generation moved.
        // (The per-sink generation assertions live in
        // `visibility_dispatch_stashes_bumps_and_signals_by_direction`.)
        // Foreground still flows through the owner feed (control):
        // queued, counted.
        LoopEventSink::dispatch(vis_event(EVENT_SYSTEM_FOREGROUND, 88), false, |_, _| {
            DeliverySnapshot::Unknown
        });
        assert!(hook_edges_pending(), "foreground still wakes on owner");
        assert_eq!(hook_cause_summary(), vec![("foreground", 1)]);
        clear_all();
    }

    #[test]
    fn visibility_dispatch_stashes_bumps_and_signals_by_direction() {
        // Sink dispatch: valid edges bump once per delivery (repeat
        // same-direction deliveries included), stash privately
        // (invisible to the queue guard), and signal the coalesced
        // wake. Snapshot gating mirrors location: trace captures,
        // non-trace stays Unknown. Bad shape bumps nothing, captures
        // nothing, signals nothing.
        use crate::ffi::WinEventSink as _;
        clear_all();
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = VisibilityEventSink::new(std::sync::Arc::clone(&wake), true);
        let captured = DeliverySnapshot::DeliveryRead {
            pid: Some(400),
            tag: Some("tag-v".to_string()),
        };
        let mut calls = 0;
        for event in [EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE] {
            assert!(
                sink.dispatch_visibility(vis_event(event, 42), |kind, hwnd| {
                    assert_eq!(hwnd, 42);
                    assert!(kind == EVENT_OBJECT_SHOW || kind == EVENT_OBJECT_HIDE);
                    calls += 1;
                    captured.clone()
                })
            );
        }
        assert_eq!(calls, 2);
        assert_eq!(sink.generation(), 2, "one bump per valid delivery");
        assert!(!hook_edges_pending(), "stash stays invisible pre-promotion");
        // The pure dispatch seam itself never signals (mirrors the
        // location seam): signalling lives in `on_win_event`, one
        // coalesced pending wake per burst.
        assert!(
            !crate::ffi::event_signaled(&wake),
            "dispatch seam must not signal; on_win_event owns it"
        );
        sink.on_win_event(vis_event(EVENT_OBJECT_SHOW, 43));
        assert!(
            crate::ffi::event_signaled(&wake),
            "valid edge signals wake via on_win_event"
        );
        assert!(!crate::ffi::event_signaled(&wake));
        assert_eq!(sink.generation(), 3, "on_win_event delivery bumps too");
        assert_eq!(
            sink.promote_inbox(),
            3,
            "show+hide+signal-probe show retained"
        );
        assert!(hook_edges_pending(), "promoted edges now pending");
        let edges: Vec<WakeEdge> = hook_queue()
            .lock()
            .unwrap()
            .drain(..)
            .filter_map(|event| match event {
                HookEvent::Wake(edge) => Some(edge),
                _ => None,
            })
            .collect();
        assert_eq!(edges.len(), 3);
        assert_eq!(edges[0].event, EVENT_OBJECT_SHOW);
        assert_eq!(edges[1].event, EVENT_OBJECT_HIDE);
        assert_eq!(edges[2].event, EVENT_OBJECT_SHOW);
        assert_eq!(edges[2].hwnd, 43);
        for edge in &edges[..2] {
            assert_eq!(edge.cause, HookCause::Visibility);
            assert_eq!(
                edge.kind_str(),
                if edge.event == EVENT_OBJECT_SHOW {
                    "show"
                } else {
                    "hide"
                }
            );
            assert_eq!(edge.delivery, captured);
        }
        // The signal-probe edge rode the production callback: the
        // snapshot read ran for real (fabricated HWND 43 reads
        // unknown), never the scripted capture.
        assert_eq!(edges[2].cause, HookCause::Visibility);
        assert_eq!(edges[2].delivery, DeliverySnapshot::Unknown);
        // Repeat same-direction delivery: bumps again (generation
        // counts deliveries, stash coalesces per direction).
        clear_all();
        let base = sink.generation();
        sink.on_win_event(vis_event(EVENT_OBJECT_SHOW, 42));
        sink.on_win_event(vis_event(EVENT_OBJECT_SHOW, 42));
        assert_eq!(sink.generation(), base + 2);
        assert_eq!(sink.promote_inbox(), 1, "repeat show coalesces in place");
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        // Bad shape: no bump, no stash, no signal, no snapshot.
        clear_all();
        let quiet_wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let quiet = VisibilityEventSink::new(std::sync::Arc::clone(&quiet_wake), true);
        let mut bad_calls = 0;
        for (event, hwnd, id_object) in [
            (EVENT_OBJECT_SHOW, 0, OBJID_WINDOW),
            (EVENT_OBJECT_HIDE, 42, OBJID_WINDOW + 1),
            (EVENT_OBJECT_SHOW, 42, -3),
            (EVENT_OBJECT_CREATE, 42, OBJID_WINDOW),
            (EVENT_OBJECT_LOCATIONCHANGE, 42, OBJID_WINDOW),
        ] {
            assert!(!quiet.dispatch_visibility(
                crate::ffi::WinEvent {
                    event,
                    hwnd,
                    id_object,
                    thread: 11,
                    time: 12,
                },
                |_, _| {
                    bad_calls += 1;
                    DeliverySnapshot::Unknown
                },
            ));
        }
        assert_eq!(bad_calls, 0);
        assert_eq!(quiet.generation(), 0);
        assert!(!crate::ffi::event_signaled(&quiet_wake));
        assert_eq!(quiet.promote_inbox(), 0);
        assert!(!hook_edges_pending());
        clear_all();
    }

    #[test]
    fn visibility_stash_coalesces_per_direction_and_caps() {
        fn edge(hwnd: isize, event: u32, queued: u64) -> WakeEdge {
            let mut edge = WakeEdge::test_with_event(hwnd, event, DeliverySnapshot::Unknown);
            edge.queued_mono_ms = queued;
            edge
        }
        let mut stash = VisibilityStash::new();
        stash.push(edge(42, EVENT_OBJECT_SHOW, 1));
        stash.push(edge(42, EVENT_OBJECT_SHOW, 2));
        stash.push(edge(42, EVENT_OBJECT_HIDE, 3));
        stash.push(edge(43, EVENT_OBJECT_SHOW, 4));
        let taken = stash.take();
        assert_eq!(taken.len(), 3, "show, hide, other-hwnd show");
        assert_eq!(taken[0].event, EVENT_OBJECT_SHOW);
        assert_eq!(
            taken[0].queued_mono_ms, 2,
            "latest delivery facts win in place"
        );
        assert_eq!(taken[1].event, EVENT_OBJECT_HIDE);
        assert_eq!(taken[2].hwnd, 43);
        assert!(stash.is_empty());
        // Cap: distinct entries beyond the bound drop, but a repeat
        // of an already-stashed (HWND, direction) still coalesces.
        let mut full = VisibilityStash::new();
        for i in 0..MAX_STASHED_VISIBILITY_EDGES {
            full.push(edge(1000 + i as isize, EVENT_OBJECT_SHOW, i as u64));
        }
        full.push(edge(999_999, EVENT_OBJECT_SHOW, 1));
        full.push(edge(1000, EVENT_OBJECT_SHOW, 77));
        let taken_full = full.take();
        assert_eq!(taken_full.len(), MAX_STASHED_VISIBILITY_EDGES);
        assert_eq!(taken_full[0].queued_mono_ms, 77);
    }

    #[test]
    fn visibility_generation_and_wait_seams() {
        // Generation seams: snapshot, moved fast path (no wake
        // consumed), wake signal return, real timeout, and the
        // pending-edge check. Waits never pump or promote.
        use crate::ffi::WinEventSink as _;
        clear_all();
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = VisibilityEventSink::new(std::sync::Arc::clone(&wake), false);
        let from = sink.generation();
        assert_eq!(from, 0);
        assert!(!sink.wait_for_generation(from, 5));
        assert_eq!(sink.generation(), from);
        assert!(!hook_edges_pending());
        assert!(!sink.has_pending_edges(), "nothing stashed yet");
        sink.on_win_event(vis_event(EVENT_OBJECT_HIDE, 55));
        assert!(sink.wait_for_generation(from, 5_000));
        assert_eq!(sink.generation(), from + 1);
        assert!(sink.has_pending_edges(), "stashed hide waits for promotion");
        // Consumed-wake race: another consumer consumed the shared
        // auto-reset wake after this turn's (empty) promotion; the
        // private inbox still holds the edge, so the pending check -
        // not the wake - must force the immediate collect.
        assert!(
            crate::ffi::event_signaled(&wake),
            "wait consumed the signalled wake once"
        );
        assert!(
            !crate::ffi::event_signaled(&wake),
            "second probe: the wake is already consumed"
        );
        assert!(
            sink.has_pending_edges(),
            "pending inbox survives a consumed wake"
        );
        assert!(
            !hook_edges_pending(),
            "pending check never promotes; promotion stays at the drain boundary"
        );
        // Already-moved fast path consumes no wake: signal again,
        // then a stale-from wait returns true without touching the
        // pending signal, which the probe below still observes.
        sink.on_win_event(vis_event(EVENT_OBJECT_SHOW, 55));
        let moved = sink.generation();
        assert!(sink.wait_for_generation(moved - 1, 0));
        assert!(
            crate::ffi::event_signaled(&wake),
            "fast path must not consume the pending wake"
        );
        assert!(!sink.wait_for_generation(moved, 5));
        // Wait never promotes: the stashed edges stay invisible
        // until the explicit boundary.
        assert!(!hook_edges_pending());
        assert_eq!(sink.promote_inbox(), 2);
        assert!(hook_edges_pending());
        assert!(
            !sink.has_pending_edges(),
            "promotion cleared the pending marker"
        );
        clear_all();
    }

    #[test]
    fn visibility_trampoline_route_reaches_sink() {
        // Real applicable seam: the production trampoline through
        // the thread-local sink slot (installed by the test seam,
        // cleared after). Valid SHOW/HIDE forward in order; bad
        // shape never reaches the sink. No hook, no foreign window.
        clear_all();
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = std::sync::Arc::new(VisibilityEventSink::new(
            std::sync::Arc::clone(&wake),
            false,
        ));
        set_visibility_sink_for_test(Some(sink.clone()));
        crate::ffi::hooks::drive_visibility_event(EVENT_OBJECT_SHOW, 66, 0, 11, 21);
        crate::ffi::hooks::drive_visibility_event(EVENT_OBJECT_SHOW, 0, 0, 11, 21);
        crate::ffi::hooks::drive_visibility_event(EVENT_OBJECT_HIDE, 66, 0, 11, 22);
        crate::ffi::hooks::drive_visibility_event(EVENT_OBJECT_HIDE, 66, -4, 11, 22);
        set_visibility_sink_for_test(None);
        assert_eq!(sink.generation(), 2);
        assert!(!hook_edges_pending());
        assert_eq!(sink.promote_inbox(), 2);
        clear_all();
    }

    #[test]
    fn visibility_wait_for_generation_never_pumps_owner_messages() {
        // No-owner-pump regression: an unrelated harmless thread
        // message is queued on an isolated worker first, then the
        // production generation wait runs a real timed wait on the
        // queue (no generation fast path). If the wait ever pumped
        // or dispatched owner messages, the marker would be gone;
        // it must still be queued exactly afterward. The worker
        // removes and discards it (PM_REMOVE only, never dispatched),
        // so no window or hook effect can result.
        const MARKER_MESSAGE: u32 = 0x0401; // WM_USER + 1
        const MARKER_WPARAM: usize = 0x5eed_1701;
        const MARKER_LPARAM: isize = -0x5eed_1701;
        const WAIT_TIMEOUT_MS: u32 = 250;
        let worker = std::thread::spawn(move || {
            let wake = std::sync::Arc::new(
                crate::ffi::create_auto_reset_event().expect("wake event created"),
            );
            let sink = VisibilityEventSink::new(wake, false);
            crate::ffi::prime_thread_queue();
            assert!(
                crate::ffi::post_test_thread_marker(MARKER_MESSAGE, MARKER_WPARAM, MARKER_LPARAM),
                "marker message posted"
            );
            let from = sink.generation();
            let signaled = sink.wait_for_generation(from, WAIT_TIMEOUT_MS);
            assert!(!signaled, "no visibility signal during the timed wait");
            assert_eq!(sink.generation(), from, "timed wait bumps nothing");
            let taken =
                crate::ffi::take_test_thread_marker(MARKER_MESSAGE, MARKER_WPARAM, MARKER_LPARAM);
            let queue_empty =
                crate::ffi::take_test_thread_marker(MARKER_MESSAGE, MARKER_WPARAM, MARKER_LPARAM)
                    .is_none();
            (taken, queue_empty)
        });
        let (taken, queue_empty) = worker.join().expect("wait worker");
        assert_eq!(
            taken,
            Some((MARKER_MESSAGE, MARKER_WPARAM, MARKER_LPARAM)),
            "exact unrelated message survived the production wait"
        );
        assert!(
            queue_empty,
            "the single marker was the whole queued message"
        );
    }
}
