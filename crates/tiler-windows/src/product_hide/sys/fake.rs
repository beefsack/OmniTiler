#![forbid(unsafe_code)]

use super::ProductSnapshot;
use crate::model::ProcessIdentity;
use std::cell::RefCell;
use std::collections::HashMap;

/// One scripted native window. `process` is trusted test input (no
/// SID/session/integrity re-proof: the fake stands in for the OS reads,
/// not for the gates that consume them).
pub(crate) struct FakeWindow {
    pub pid: u32,
    pub process: ProcessIdentity,
    pub nonce: Option<String>,
    pub member_tag: Option<String>,
    pub visible: bool,
    pub iconic: bool,
    pub maximized: bool,
    pub alive: bool,
    /// Scripted `ShowWindowAsync` verdict: `false` simulates a refused
    /// native post with no visibility change.
    pub post_ok: bool,
    /// When true, posts report success but the host never applies the
    /// effect (visibility flips only through explicit test flips):
    /// proves the joint wait, not the post, confirms.
    pub defer: bool,
}

thread_local! {
    static WINDOWS: RefCell<HashMap<u64, FakeWindow>> = RefCell::new(HashMap::new());
    /// Posted effects in call order: `(hwnd, hide)`.
    static POST_LOG: RefCell<Vec<(u64, bool)>> = const { RefCell::new(Vec::new()) };
    /// Post dispatch in call order: `(hwnd, hide, pumped)`.
    static POST_MODE_LOG: RefCell<Vec<(u64, bool, bool)>> = const { RefCell::new(Vec::new()) };
    /// Visibility snapshot reads in call order (confirmations only).
    static SNAPSHOT_LOG: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// Combined post/snapshot order: `('p' | 's', hwnd)`.
    static OP_LOG: RefCell<Vec<(char, u64)>> = const { RefCell::new(Vec::new()) };
    /// Scripted float-intent marker slots by HWND: present entry is a
    /// present property value, absent entry is no property. Stands in
    /// for the window property table for registered HWNDs only, so
    /// marker install/peek roundtrips run offline; unregistered HWNDs
    /// fall through to the OS exactly as before.
    static FLOAT_MARKS: RefCell<HashMap<u64, u64>> = RefCell::new(HashMap::new());
    /// Scripted sticky-float marker slots by HWND (same shape as
    /// [`FLOAT_MARKS`]): the sticky property stores the prior-float
    /// value the durable intent record carries.
    static STICKY_MARKS: RefCell<HashMap<u64, u64>> = RefCell::new(HashMap::new());
    /// Scripted tile-override marker slots by HWND (same shape as
    /// [`FLOAT_MARKS`]); presence means the explicit tile win owns the
    /// window.
    static TILE_MARKS: RefCell<HashMap<u64, u64>> = RefCell::new(HashMap::new());
    /// HWNDs with scripted marker slots only: the rest of the native
    /// surface stays with the caller's primitives. Lets fixtures that
    /// script everything else through their own tables still exercise
    /// the marker install/read-back lane offline.
    static MARK_ONLY: RefCell<std::collections::HashSet<u64>> =
        RefCell::new(std::collections::HashSet::new());
    /// Deferred posts that reported success without applying (`defer`
    /// windows only): `(hwnd, hide)` for the actual queued operation a
    /// test may land explicitly. Instant posts never queue here.
    static QUEUED_POSTS: RefCell<HashMap<u64, bool>> = RefCell::new(HashMap::new());
    /// Remaining visibility reads before a queued post lands on its
    /// own, by HWND. Lets a poll observe a late landing after a
    /// deterministic number of reads without a second thread (the
    /// fake registry is thread-local).
    static LAND_AFTER_READS: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
    /// Recovery-snapshot reads against scripted windows, in call order.
    /// Lets offline fixtures prove a live claim was never sampled (zero
    /// entries) rather than merely never posted.
    static SNAPSHOT_READ_LOG: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn any_registered() -> bool {
    WINDOWS.with(|map| !map.borrow().is_empty())
}

/// Test-only registration of one scripted native window behind the
/// shared hide/reveal/admit paths. The phase state machine, the ledger,
/// and the outcome vocabulary stay real; only the leaf OS reads/writes
/// consult the script. No production caller registers.
pub(crate) fn register(hwnd: u64, window: FakeWindow) {
    WINDOWS.with(|map| map.borrow_mut().insert(hwnd, window));
}

/// Test-only teardown for [`register`]: drops every scripted window so
/// later tests on this thread observe the bare OS again.
pub(crate) fn unregister_all() {
    WINDOWS.with(|map| map.borrow_mut().clear());
    SNAPSHOT_READ_LOG.with(|log| log.borrow_mut().clear());
    FLOAT_MARKS.with(|map| map.borrow_mut().clear());
    STICKY_MARKS.with(|map| map.borrow_mut().clear());
    TILE_MARKS.with(|map| map.borrow_mut().clear());
    MARK_ONLY.with(|set| set.borrow_mut().clear());
    POST_LOG.with(|log| log.borrow_mut().clear());
    POST_MODE_LOG.with(|log| log.borrow_mut().clear());
    SNAPSHOT_LOG.with(|log| log.borrow_mut().clear());
    OP_LOG.with(|log| log.borrow_mut().clear());
    QUEUED_POSTS.with(|map| map.borrow_mut().clear());
    LAND_AFTER_READS.with(|map| map.borrow_mut().clear());
}

pub(crate) fn active(hwnd: u64) -> bool {
    WINDOWS.with(|map| map.borrow().contains_key(&hwnd))
}

/// Test-only marker-only registration: the HWND owns scripted marker
/// slots without standing in for any other OS read. Fixtures script
/// the rest of the native surface through their own tables.
pub(crate) fn register_marks(hwnd: u64) {
    MARK_ONLY.with(|set| {
        set.borrow_mut().insert(hwnd);
    });
}

pub(crate) fn clear_marks() {
    MARK_ONLY.with(|set| set.borrow_mut().clear());
}

/// Scripted marker slots exist for full fakes and marker-only
/// registrations alike.
pub(crate) fn marker_active(hwnd: u64) -> bool {
    active(hwnd) || MARK_ONLY.with(|set| set.borrow().contains(&hwnd))
}

pub(crate) fn with<R>(hwnd: u64, f: impl FnOnce(&FakeWindow) -> R) -> Option<R> {
    WINDOWS.with(|map| map.borrow().get(&hwnd).map(f))
}

pub(crate) fn with_mut<R>(hwnd: u64, f: impl FnOnce(&mut FakeWindow) -> R) -> Option<R> {
    WINDOWS.with(|map| map.borrow_mut().get_mut(&hwnd).map(f))
}

/// Scripted float-intent marker read: `None` falls through to the OS
/// (unregistered HWND); `Some` mirrors the property table (`Some`
/// value present, `None` absent, including destroyed fakes whose
/// markers die with the window).
pub(crate) fn peek_float_mark(hwnd: u64) -> Option<Option<u64>> {
    if !marker_active(hwnd) {
        return None;
    }
    Some(FLOAT_MARKS.with(|map| map.borrow().get(&hwnd).copied()))
}

/// Scripted float-intent marker write: `false` falls through to the
/// OS (unregistered HWND) or mirrors a failed `SetProp` (destroyed
/// fake); `true` stores and reads back through the same table.
pub(crate) fn store_float_mark(hwnd: u64, value: u64) -> bool {
    store_mark(&FLOAT_MARKS, hwnd, value)
}

/// Scripted sticky-float marker read: same contract as
/// [`Self::peek_float_mark`].
pub(crate) fn peek_sticky_mark(hwnd: u64) -> Option<Option<u64>> {
    if !marker_active(hwnd) {
        return None;
    }
    Some(STICKY_MARKS.with(|map| map.borrow().get(&hwnd).copied()))
}

/// Scripted sticky-float marker write: same contract as
/// [`Self::store_float_mark`].
pub(crate) fn store_sticky_mark(hwnd: u64, value: u64) -> bool {
    store_mark(&STICKY_MARKS, hwnd, value)
}

/// Scripted tile-override marker read: same contract as
/// [`Self::peek_float_mark`].
pub(crate) fn peek_tile_mark(hwnd: u64) -> Option<Option<u64>> {
    if !marker_active(hwnd) {
        return None;
    }
    Some(TILE_MARKS.with(|map| map.borrow().get(&hwnd).copied()))
}

/// Scripted tile-override marker write: same contract as
/// [`Self::store_float_mark`].
pub(crate) fn store_tile_mark(hwnd: u64, value: u64) -> bool {
    store_mark(&TILE_MARKS, hwnd, value)
}

/// Scripted marker removal: `true` when verifiably absent afterwards
/// (removed or already absent), `false` for an unregistered HWND so
/// the caller falls through to the OS.
pub(crate) fn remove_sticky_mark(hwnd: u64) -> bool {
    remove_mark(&STICKY_MARKS, hwnd)
}

pub(crate) fn remove_tile_mark(hwnd: u64) -> bool {
    remove_mark(&TILE_MARKS, hwnd)
}

pub(crate) fn remove_float_mark(hwnd: u64) -> bool {
    remove_mark(&FLOAT_MARKS, hwnd)
}

fn store_mark(
    table: &'static std::thread::LocalKey<RefCell<HashMap<u64, u64>>>,
    hwnd: u64,
    value: u64,
) -> bool {
    if !marker_active(hwnd) {
        return false;
    }
    let alive = if active(hwnd) {
        with(hwnd, |w| w.alive).unwrap_or(false)
    } else {
        // Marker-only registrations are test-trusted live slots.
        true
    };
    if alive {
        table.with(|map| map.borrow_mut().insert(hwnd, value));
        true
    } else {
        false
    }
}

fn remove_mark(
    table: &'static std::thread::LocalKey<RefCell<HashMap<u64, u64>>>,
    hwnd: u64,
) -> bool {
    if !marker_active(hwnd) {
        return false;
    }
    table.with(|map| map.borrow_mut().remove(&hwnd));
    true
}

pub(crate) fn record_post(hwnd: u64, hide: bool, pumped: bool) {
    POST_LOG.with(|log| log.borrow_mut().push((hwnd, hide)));
    POST_MODE_LOG.with(|log| log.borrow_mut().push((hwnd, hide, pumped)));
    OP_LOG.with(|log| log.borrow_mut().push(('p', hwnd)));
}

pub(crate) fn post_modes() -> Vec<(u64, bool, bool)> {
    POST_MODE_LOG.with(|log| log.borrow().clone())
}

/// Combined post/snapshot order (`'p'` posts, `'s'` visibility
/// snapshots): batch tests assert every post precedes the first
/// settlement snapshot.
pub(crate) fn op_log() -> Vec<(char, u64)> {
    OP_LOG.with(|log| log.borrow().clone())
}

/// Record a successful post on a `defer` window as the queued
/// operation still to land; a refused or instant post queues nothing.
pub(crate) fn queue_deferred_post(hwnd: u64, hide: bool) {
    let deferred = with(hwnd, |w| w.defer && w.post_ok && w.alive).unwrap_or(false);
    if deferred {
        QUEUED_POSTS.with(|map| map.borrow_mut().insert(hwnd, hide));
    }
}

/// Explicitly land the actual queued deferred post for `hwnd`:
/// applies its recorded direction to visibility and drops the queue
/// entry. `false` when nothing is queued (no post ran, the post was
/// instant or refused, or it already landed).
pub(crate) fn land_queued_post(hwnd: u64) -> bool {
    let queued = QUEUED_POSTS.with(|map| map.borrow_mut().remove(&hwnd));
    let Some(hide) = queued else {
        return false;
    };
    with_mut(hwnd, |w| {
        if !w.alive {
            return false;
        }
        w.visible = !hide;
        true
    })
    .unwrap_or(false)
}

/// Schedule the queued post to land when the `reads`-th next
/// visibility read (`batch_is_visible`) runs, so a poll in progress on
/// this thread observes the late landing deterministically.
pub(crate) fn schedule_queued_land_after_visibility_reads(hwnd: u64, reads: u32) {
    assert!(reads > 0, "landing must be scheduled on a future read");
    LAND_AFTER_READS.with(|map| map.borrow_mut().insert(hwnd, reads));
}

/// One visibility read against a scheduled landing: counts down and
/// lands the queued post when the countdown reaches this read.
pub(crate) fn on_visibility_read(hwnd: u64) {
    let due = LAND_AFTER_READS.with(|map| {
        let mut map = map.borrow_mut();
        match map.get_mut(&hwnd) {
            Some(remaining) => {
                *remaining = remaining.saturating_sub(1);
                *remaining == 0
            }
            None => false,
        }
    });
    if due {
        LAND_AFTER_READS.with(|map| map.borrow_mut().remove(&hwnd));
        let _ = land_queued_post(hwnd);
    }
}

pub(crate) fn record_snapshot(hwnd: u64) {
    SNAPSHOT_LOG.with(|log| log.borrow_mut().push(hwnd));
    OP_LOG.with(|log| log.borrow_mut().push(('s', hwnd)));
}

pub(crate) fn snapshot(hwnd: u64) -> Option<ProductSnapshot> {
    SNAPSHOT_READ_LOG.with(|log| log.borrow_mut().push(hwnd));
    with(hwnd, |w| ProductSnapshot {
        hwnd,
        pid: w.pid,
        process: w.process.clone(),
        nonce: w.nonce.clone(),
        visible: w.visible,
        iconic: w.iconic,
        maximized: w.maximized,
        class: String::new(),
    })
    .filter(|_| with(hwnd, |w| w.alive).unwrap_or(false))
}

/// Recovery-snapshot reads against scripted windows, in call order.
pub(crate) fn snapshot_reads() -> Vec<u64> {
    SNAPSHOT_READ_LOG.with(|log| log.borrow().clone())
}

/// Test-only target hold: validates pid/process binding against the fake
/// and returns a self-process handle as the liveness guard stand-in
/// (its `is_alive` reads true; death is simulated through the fake
/// `alive` flag plus `pid_current`, which the shared finish checks
/// first). Production never takes this path.
pub(crate) fn hold_verified(
    pid: u32,
    expected: &ProcessIdentity,
) -> Option<super::Result<super::HeldProcess>> {
    if !any_registered() {
        return None;
    }
    let owned: Vec<(u64, u32, ProcessIdentity, bool)> = WINDOWS.with(|map| {
        map.borrow()
            .iter()
            .map(|(h, w)| (*h, w.pid, w.process.clone(), w.alive))
            .collect()
    });
    let Some((_, _, live, alive)) = owned.iter().find(|(_, p, _, _)| *p == pid) else {
        return Some(Err(super::err("absent: target pid absent")));
    };
    if !alive || live != expected {
        return Some(Err(super::err(
            "absent: target identity changed (recycled)",
        )));
    }
    let current = crate::ffi::current_process_id();
    match super::HeldProcess::open(current) {
        Ok(held) => Some(Ok(held)),
        Err(e) => Some(Err(super::err(format!("error: target held {e}")))),
    }
}
