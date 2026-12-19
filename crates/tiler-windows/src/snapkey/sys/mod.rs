#![forbid(unsafe_code)]
use super::{
    CallbackDiag, CallbackDiagBuf, CallbackDurationSummary, CallbackReason, CallbackSource,
    ChordBindings, KeyboardConfig, QueuedMask, QueuedSnapEvent, RawRecordedKey, RecordLane,
    RecordLaneDecision, RecordLaneEvent, SnapClassify, SnapOrigin, SnapQueue,
};
use crate::input_handoff::{SharedSnapshot, global_esc_clock, keyboard_fresh_gate};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_MENU, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

struct SnapHookState {
    machine: SnapClassify,
    queue: SnapQueue,
    /// Cached managed origins from the owner's last observation plus the
    /// tiling-active gate. The owner republishes every iteration; the
    /// callback only reads one entry. Owner recheck stays exact.
    origins: HashMap<u64, SnapOrigin>,
    active: bool,
    /// Trace-only callback summary (closed
    /// vocabulary only, see [`super::CallbackDiag`]). Drained trace-only
    /// by the owner; never a synchronous log here.
    cb_diag: CallbackDiagBuf,
    /// Trace-only collection switch for `cb_diag` plus the mask-send
    /// aggregate below. False until the owner enables it right after
    /// install from `--trace`: with no trace the hook skips the timing
    /// read and all callback filter/push work, so a default run pays
    /// one cheap flag read per event.
    cb_diag_enabled: bool,
    /// Trace-only mask-send aggregate: saturating count of `SendInput`
    /// mask pairs plus the max observed send microseconds. Timed with no
    /// SNAP borrow held, outside `duration_us`; drained trace-only by
    /// the owner alongside `cb_diag`.
    mask_sends: u32,
    mask_send_max_us: u32,
    /// Explicit Esc-cancel edge for an open managed gesture: set once on
    /// a physical Esc down edge in the callback (pass-through always,
    /// never consumed). The owner coordinates it by sequence: every
    /// physical Esc down bumps `esc_seq`, and each gesture START snapshots
    /// the current sequence, so only edges with a newer sequence latch.
    /// An edge before START never cancels a later gesture. Hookless
    /// runs never set this, so zero/no-change restore there stays
    /// exactly as before.
    esc_edge: bool,
    /// Monotonic sequence of physical Esc down edges, bumped alongside
    /// `esc_edge`. Never reset by take/clear so START snapshots stay
    /// ordered across pumps.
    esc_seq: u64,
    /// Callback-local break epoch for press-order cut stamps: advances
    /// on focus-switch keys (Alt+Tab, Win+Tab, Alt+Esc) seen by this
    /// callback and on carried-state discard (landmark/recovery/origin
    /// reset). The effective stamp epoch adds the process-global bump
    /// count below, which the owner raises on landmarks from its own
    /// thread. Within one hook installation both counters only
    /// increase, so the sum stays monotonic; a reinstall resets this
    /// callback-local half to zero, so the sum can step backwards
    /// there (presses then simply fail to merge, never the reverse).
    break_epoch: u64,
    /// Recorder lane for the fail-open capture-pause lease: pure
    /// hold/decision state for relayed chords. The lease scalars live
    /// in the process-global [`super::recorder_lease`] (atomics, read
    /// lock-free); this lane only tracks which physical holds were
    /// relayed (and under which generation). Holds are deliberately
    /// NOT cleared when the lease generation changes or the
    /// foreground moves: a consumed hold's paired repeat/up must
    /// close swallowed (never dispatch as tiling later), so only the
    /// matching key-up (or hook teardown) clears a hold.
    record_lane: RecordLane,
}

thread_local! {
    static SNAP: RefCell<Option<SnapHookState>> = const { RefCell::new(None) };
}

/// Process-global break-epoch bumps raised by the owner thread (host
/// landmarks, recovery, origin reset) for the callback stamps: the
/// hook state itself is pump-thread-local, so owner-side advances ride
/// this atomic and the callback adds it to its local epoch per stamp.
static BREAK_EPOCH_BUMPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Raise the break epoch for subsequent press stamps (owner thread).
/// Snapshot-only cuts never merge presses across an epoch advance.
pub fn bump_break_epoch() {
    BREAK_EPOCH_BUMPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// Effective break epoch for one stamp: callback-local advances plus
/// owner-raised global bumps. Monotonic within one hook installation;
/// a reinstall resets the callback-local half to zero, so the sum can
/// step backwards there - presses then simply fail to merge (equality
/// comparison splits), never the reverse.
fn effective_epoch(local: u64) -> u64 {
    local.saturating_add(BREAK_EPOCH_BUMPS.load(std::sync::atomic::Ordering::SeqCst))
}

/// Direct sample of the process-global native Esc clock for WinEvent
/// START/END. Bumped in hook callbacks at Esc-down time; singletons, so
/// pump restarts can never mismatch clocks.
pub fn shared_esc_seq() -> u64 {
    global_esc_clock().load()
}

/// Pump-thread sample of the tracked Win+Shift chord level: `(win, shift)`
/// from the classifier's callback-observed key state on this thread. The
/// input pump samples this between message drains to wake the owner on a
/// bare-chord transition that queues no batch (modifier-only traffic never
/// reaches an outbox). Read-only, never waits, never touches owner state.
/// `(false, false)` when the hook state is absent, so a hookless pump
/// samples a steady level and never signals.
pub fn chord_levels() -> (bool, bool) {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| {
                let (_, _, shift) = st.machine.tracked_modifiers();
                (st.machine.win_held(), shift)
            })
            .unwrap_or((false, false))
    })
}

/// Owner publish: cached origin map for the callback. Cheap clone of the
/// last observation's managed set; exactness stays with the owner's
/// per-intent recheck against fresh observation.
pub fn publish_gate(origins: &HashMap<u64, SnapOrigin>, active: bool) {
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.origins = origins.clone();
            st.active = active;
        }
    });
}

/// Owner-side live config apply for settings changes (takeover/binding
/// updates through the ~100ms pump, never the hook callback): publishes
/// the new takeover policy plus the flat bindings, and drains queued
/// stale actions so nothing dispatches under the new config. In-flight
/// held keys keep their down-time slots: consumed
/// holds ride their stored verdict to the paired key-up (no orphan ups
/// reach the OS) and the Start-menu mask obligation survives the change;
/// repeats ride the stored verdict and only announce while the live
/// combination still matches, so no new stale action dispatches. Returns
/// the drained stale count. Zero when the hook is not installed (hookless
/// runs keep their existing pass-through semantics; the next install uses
/// fresh config).
pub fn apply_live_config(
    config: KeyboardConfig,
    bindings: &std::sync::Arc<ChordBindings>,
) -> usize {
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return 0;
        };
        st.machine.set_enabled(config.takeover);
        st.machine.allow_win_l = config.allow_win_l;
        st.machine.set_bindings(bindings.clone());
        st.queue.drain_stale()
    })
}

/// Owner drain: take up to `limit` queued records, oldest first. The
/// remainder stays queued for the next iteration so an auto-repeat hold
/// cannot starve the tick. `limit` is always at least one.
pub fn drain_up_to(limit: usize) -> Vec<QueuedSnapEvent> {
    SNAP.with(|s| {
        let mut out = Vec::new();
        if let Some(st) = s.borrow_mut().as_mut() {
            let take = limit.max(1);
            while out.len() < take {
                match st.queue.pop_front() {
                    Some(ev) => out.push(ev),
                    None => break,
                }
            }
        }
        out
    })
}

pub fn queue_dropped() -> u32 {
    SNAP.with(|s| s.borrow().as_ref().map(|st| st.queue.dropped).unwrap_or(0))
}

/// Owner drain for the explicit Esc-cancel edge: consume-once, true when
/// a physical Esc down edge arrived since the last take. The owner latches
/// it per open managed gesture whose START sequence predates the edge and
/// treats a latched END as an explicit cancellation. Always false when
/// the hook is not installed, so hookless runs keep their
/// existing zero/no-change semantics. The sequence counter is never
/// reset here; compare with [`esc_seq`] for START/END coordination.
pub fn take_esc_edge() -> bool {
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        match borrow.as_mut() {
            Some(st) => std::mem::replace(&mut st.esc_edge, false),
            None => false,
        }
    })
}

/// Non-consuming peek at this thread's Esc-cancel edge: true when a
/// physical Esc down edge arrived since the last take, without
/// clearing it. The legacy same-thread pre-idle gate promotes a
/// quiet turn on this read alone; the sequence-aware take remains
/// the only consumer.
pub fn peek_esc_edge() -> bool {
    SNAP.with(|s| s.borrow().as_ref().is_some_and(|st| st.esc_edge))
}

/// Drop a stale Esc edge without acting (suspend/teardown path only):
/// an edge that never latched onto a gesture must not leak into the next
/// one. Gesture START never calls this; it snapshots [`esc_seq`] instead
/// so a same-batch edge is ordered rather than discarded.
pub fn clear_esc_edge() {
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.esc_edge = false;
        }
    });
}

/// Apply one whole owner snapshot outside callbacks (input pump only).
/// Whole-payload FIFO order preserved by the caller; never called from a
/// hook callback. Stale queued actions drain only when the classifier
/// policy actually changed (`policy_changed`); origins/gate-only
/// republishes never flush, so held pairs and legitimate queued actions
/// survive map updates. In-flight held keys always keep their down-time
/// verdicts and the mask obligation survives either way. Returns the
/// stale-drained count for the owner ack.
pub fn apply_snapshot(snap: &SharedSnapshot, policy_changed: bool) -> usize {
    // Trampoline keyless timing follows the same trace switch on this
    // (pump) thread; set before the state borrow so a retained snapshot
    // reapplied after install enables sampling on the hook thread.
    crate::ffi::set_keyless_timing_enabled(snap.trace);
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return 0;
        };
        let mut drained = 0;
        if policy_changed {
            st.machine.set_enabled(snap.keyboard.takeover);
            st.machine.allow_win_l = snap.keyboard.allow_win_l;
            st.machine.set_bindings(snap.bindings.clone());
            drained = st.queue.drain_stale();
        }
        st.origins = snap.snap_origins.clone();
        st.active = snap.active;
        st.cb_diag_enabled = snap.trace;
        drained
    })
}

/// Monotonic sequence of physical Esc down edges. The owner snapshots
/// this at each gesture START and latches only edges with a newer
/// sequence, so pre-gesture taps never cancel and fast cancel taps that
/// arrive with the END batch still latch. Zero when the hook is not
/// installed.
pub fn esc_seq() -> u64 {
    SNAP.with(|s| s.borrow().as_ref().map(|st| st.esc_seq).unwrap_or(0))
}

// Test-only fake foreground pid at the native edge, so real-trampoline
// recorder tests never depend on the developer's desktop focus.
// Production reads the OS foreground window below.
#[cfg(test)]
thread_local! {
    static TEST_FOREGROUND_PID: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub fn test_set_foreground_pid(pid: u32) {
    TEST_FOREGROUND_PID.with(|f| f.set(Some(pid)));
}

#[cfg(test)]
fn test_clear_foreground_pid() {
    TEST_FOREGROUND_PID.with(|f| f.set(None));
}

/// Foreground pid for the recorder lane check: one
/// `GetForegroundWindow` + `GetWindowThreadProcessId` in production,
/// the thread-local fake in tests (native edge only — the fake never
/// touches classifier or queue state).
fn foreground_pid() -> u32 {
    #[cfg(test)]
    if let Some(pid) = TEST_FOREGROUND_PID.with(|f| f.get()) {
        return pid;
    }
    crate::ffi::window_pid(crate::ffi::foreground_window())
}

/// Whether capture currently applies to this event: a live lease
/// whose verified client pid owns the foreground window. One snapshot
/// plus one fg read; false means the recorder lane stays out of the
/// event entirely (ordinary classifier behavior untouched).
fn capture_applies(lease_snap: &super::CaptureLeaseSnapshot, now_ms: u64) -> bool {
    lease_snap.live_at(now_ms)
        && lease_snap.client_pid != 0
        && foreground_pid() == lease_snap.client_pid
}

/// Bind the chord-time origin and press stamp in one foreground read:
/// the managed identity under the foreground window right now, or `None`
/// when inactive or the foreground is not managed, plus the raw
/// foreground HWND stamp (0 when there is none) under the current break
/// epoch. One `GetForegroundWindow` plus one map lookup; no enumeration,
/// no identity probes. The owner rechecks the triple against fresh
/// observation before anything dispatches, and merges snapshot-only
/// cuts only on identical nonzero stamps within one epoch.
fn callback_stamp(st: &SnapHookState) -> (Option<SnapOrigin>, super::PressStamp) {
    let foreground = crate::ffi::foreground_window();
    let origin = if st.active {
        st.origins.get(&foreground).cloned()
    } else {
        None
    };
    (
        origin,
        super::PressStamp {
            hwnd: foreground,
            epoch: effective_epoch(st.break_epoch),
        },
    )
}

/// Elapsed microseconds for one trace-only timing stamp, capped at
/// `u32::MAX`. `None` (trace collection off at policy entry) is zero and
/// callers gate recording on the same-entry trace flag, so a disabled
/// run never pays a clock read.
fn elapsed_us(started: &Option<Instant>) -> u32 {
    started
        .as_ref()
        .map(|t| t.elapsed().as_micros().min(u128::from(u32::MAX)) as u32)
        .unwrap_or(0)
}

/// Minimal callback: classification plus one bounded queue push. No
/// Engine, geometry, or log I/O here. A physical Win-up that closes a
/// hold with a consumed chord sends the E8 mask pair first (with no SNAP
/// borrow held); the Win-up itself always passes through.
///
/// Safe policy behind the ffi trampoline: the event arrives pre-copied
/// with no raw pointer, and the verdict selects consume or pass-through.
/// Injected-event filtering and the no-borrow-across-`SendInput`
/// RefCell ordering are unchanged from the previous inline callback.
fn handle_key_event(ev: crate::ffi::KeyEvent) -> crate::ffi::HookVerdict {
    use crate::ffi::HookVerdict;
    {
        let vk = ev.vk;
        let scan = ev.scan;
        let flags = ev.flags;
        // Trace-only collection switch: one cheap flag read per event.
        // With no trace the hook skips the timing read and all callback
        // filter/push work below.
        let diag_on = SNAP.with(|s| s.borrow().as_ref().is_some_and(|st| st.cb_diag_enabled));
        // Local callback start: `duration_us` below covers our own
        // policy work — classification/reserve — before passing onward,
        // never the downstream hook chain (nor any mask `SendInput`,
        // which runs with no borrow held after the reserve and is timed
        // separately in the mask-send aggregate, nor the trampoline
        // copy that precedes this policy). The keyless all-invocation
        // aggregate is timed separately in the ffi trampoline with its
        // own stamp through `CallNextHookEx`; this policy-local stamp
        // feeds only the per-entry metric, unchanged.
        let started: Option<Instant> = diag_on.then(Instant::now);
        // Trace-only native delivery gap: native event timestamp to
        // callback entry, tick-count domain. No timing work unless
        // tracing.
        if diag_on {
            let gap = crate::ffi::tick_count().saturating_sub(ev.time);
            crate::input_handoff::record_delivery_gap_ms(gap);
        }
        let injected = flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0;
        // Own-injection guard BEFORE any SNAP borrow: the SendInput pair
        // below reenters this callback on the same thread, and
        // re-borrowing the RefCell would panic. Product filters ALL
        // injected events (any `dwExtraInfo`); they pass through
        // untouched and never reach the classifier.
        if injected {
            // Trace-only: record injected traffic for the closed
            // vocabulary (modifiers/Win, E8, catalog chords with
            // Win/armed), bounded with no state change, so live runs can
            // tell hook-chain/OS echoes (including the untagged own E8
            // reentry) apart from classifier state. Ordinary keys skip
            // without a borrow and leave no entry record. The borrow
            // ends before `CallNextHookEx` below. Skipped entirely
            // unless trace collection is enabled. (The keyless
            // all-invocation aggregate lives in the ffi trampoline,
            // not here; per-entry metrics are unchanged.)
            if diag_on && super::is_callback_diag_candidate(vk) {
                SNAP.with(|s| {
                    let mut borrow = s.borrow_mut();
                    let Some(st) = borrow.as_mut() else {
                        return;
                    };
                    if !st.cb_diag_enabled {
                        return;
                    };
                    let win_before = st.machine.win_held();
                    let armed = st.machine.key_is_down(vk);
                    if !super::callback_diag_allows(vk, win_before, armed) {
                        st.cb_diag.note_filtered();
                        return;
                    }
                    let (ctrl, alt, shift) = st.machine.tracked_modifiers();
                    let elapsed = elapsed_us(&started);
                    st.cb_diag.push(CallbackDiag {
                        vk,
                        scan,
                        is_up: flags & LLKHF_UP != 0,
                        source: CallbackSource::InjectedFiltered,
                        reason: CallbackReason::InjectedFiltered,
                        win_before,
                        win_after: win_before,
                        shift,
                        ctrl,
                        alt,
                        guard_disagree: false,
                        win_untracked: super::callback_win_untracked(vk, win_before),
                        consumed: false,
                        duration_us: elapsed,
                    });
                });
            }
            return HookVerdict::Pass;
        }
        let is_up = flags & LLKHF_UP != 0;
        // Explicit Esc-cancel edge for an open managed gesture: physical
        // Esc down only (auto-repeat re-sets an already-set edge and
        // bumps the sequence again, harmlessly), never consumed, never
        // logged, never set from injected input. The
        // owner snapshots the sequence at START and latches only newer
        // edges; hookless paths never set it so their semantics are
        // unchanged.
        if !is_up && vk == super::VK_ESCAPE {
            SNAP.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    st.esc_edge = true;
                    st.esc_seq = st.esc_seq.wrapping_add(1);
                    // Alt+Esc is a focus-switch key: break press-order
                    // cuts so later presses never merge across it.
                    let (_, alt, _) = st.machine.tracked_modifiers();
                    if alt {
                        st.break_epoch = st.break_epoch.wrapping_add(1);
                    }
                }
            });
            // Direct atomic publish in the callback (see the injected
            // path above): no pump-forwarding delay can hide an Esc that
            // lands just before a WinEvent END.
            global_esc_clock().bump();
            crate::input_handoff::global_esc_edge()
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if is_up && super::is_win_vk(vk) {
            let tick = Instant::now();
            let fire = SNAP.with(|s| {
                let mut s = s.borrow_mut();
                let st = s.as_mut()?;
                let installed = st.machine.enabled;
                // Trace-only Win-up summary (closed Win vocabulary, always
                // safe): Win-ups always pass; the mask reserve runs in
                // the same borrow, and the borrow ends before any
                // `SendInput`/`CallNextHookEx`. Duration excludes the mask
                // send (timed separately in the mask-send aggregate) plus
                // the downstream chain.
                let cb_win_before = st.machine.win_held();
                let fire = Some(super::win_up_mask_reserve(
                    &mut st.machine,
                    &mut st.queue,
                    vk,
                    installed,
                    tick,
                ));
                {
                    if st.cb_diag_enabled {
                        let (ctrl, alt, shift) = st.machine.tracked_modifiers();
                        let elapsed = elapsed_us(&started);
                        st.cb_diag.push(CallbackDiag {
                            vk,
                            scan,
                            is_up: true,
                            source: CallbackSource::Physical,
                            reason: CallbackReason::WinUpPass,
                            win_before: cb_win_before,
                            win_after: st.machine.win_held(),
                            shift,
                            ctrl,
                            alt,
                            guard_disagree: false,
                            win_untracked: false,
                            consumed: false,
                            duration_us: elapsed,
                        });
                    }
                }
                fire
            });
            if fire == Some(true) {
                // Mask `SendInput` runs with no borrow held; time it as
                // separate trace evidence (trace-only, bounded
                // aggregate), never inside `duration_us`.
                let send_started: Option<Instant> = diag_on.then(Instant::now);
                let sent = send_mask_pair();
                if send_started.is_some() {
                    let send_us = elapsed_us(&send_started);
                    SNAP.with(|s| {
                        if let Some(st) = s.borrow_mut().as_mut() {
                            st.mask_sends = st.mask_sends.saturating_add(1);
                            st.mask_send_max_us = st.mask_send_max_us.max(send_us);
                        }
                    });
                }
                SNAP.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        super::stamp_mask_result(
                            &mut st.machine,
                            &mut st.queue,
                            sent.inserted,
                            sent.release_sent,
                        );
                    }
                });
            }
            return HookVerdict::Pass;
        }
        // Modifiers may already be held when the hook starts: when the
        // physical async state disagrees on Ctrl/Alt for a FRESH chord
        // down, pass through untouched so preheld unowned modifiers
        // cannot be swallowed. Armed-hold repeats skip the guard
        // (paired-held check first) so a consumed sequence stays
        // swallowed until its matching up. Supported Shift binds from
        // the official async sample instead, so a preheld Shift
        // correctly selects move/sticky/send (fresh downs only; armed
        // holds keep their down-time op via stored origin).
        //
        // Alt+Tab / Win+Tab are focus-switch keys: advance the break
        // epoch before any later press stamps, so presses never merge
        // across the switch. Tab downs only; repeats advancing again
        // only split further, never merge wrongly.
        if !is_up && vk == super::VK_TAB {
            SNAP.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    let (_, alt, _) = st.machine.tracked_modifiers();
                    if alt || st.machine.win_held() {
                        st.break_epoch = st.break_epoch.wrapping_add(1);
                    }
                }
            });
        }
        // The guard and the classification share one borrow.
        // Without a lease the recorder adds just one atomic probe, no
        // clock or foreground lookup. Held pairs still close below.
        let lease = super::recorder_lease();
        let lease_snap = lease.callback_snapshot();
        let now_ms = if lease_snap.lease_id == 0 {
            0
        } else {
            super::recorder_now_ms()
        };
        let capture = capture_applies(&lease_snap, now_ms);
        let refusal = if capture && !is_up {
            SNAP.with(|s| {
                let borrow = s.borrow();
                let st = borrow.as_ref()?;
                if st.record_lane.is_held(vk) {
                    return None;
                }
                let (ctrl, alt, shift) = st.machine.tracked_modifiers();
                RecordLane::refusal_pattern(&RecordLaneEvent {
                    vk,
                    is_up: false,
                    win: st.machine.win_held(),
                    ctrl,
                    alt,
                    shift,
                    classifier_consumed: false,
                    generation: lease_snap.generation,
                })
            })
        } else {
            None
        };
        if let Some(_reason) = refusal {
            // Secure gate / lock chord while capture applies: fail
            // open WITHOUT classification, so the classifier never
            // consumes or masks these chords while capture applies
            // and the OS path stays authoritative. Fresh downs only
            // (held pairs and ups already returned above).
            if diag_on {
                SNAP.with(|s| {
                    let mut borrow = s.borrow_mut();
                    let Some(st) = borrow.as_mut() else { return };
                    if !st.cb_diag_enabled {
                        return;
                    }
                    let win_b = st.machine.win_held();
                    let armed_b = st.machine.key_is_down(vk);
                    if !super::callback_diag_allows(vk, win_b, armed_b) {
                        st.cb_diag.note_filtered();
                        return;
                    }
                    let (ctrl_b, alt_b, shift_b) = st.machine.tracked_modifiers();
                    let reason = match refusal {
                        Some(RecordLaneDecision::SecureGate) => CallbackReason::RecordSecureGate,
                        Some(RecordLaneDecision::LockChord) => CallbackReason::RecordLockChord,
                        _ => CallbackReason::RecordLockChord,
                    };
                    st.cb_diag.push(CallbackDiag {
                        vk,
                        scan,
                        is_up: false,
                        source: CallbackSource::Physical,
                        reason,
                        win_before: win_b,
                        win_after: st.machine.win_held(),
                        shift: shift_b,
                        ctrl: ctrl_b,
                        alt: alt_b,
                        guard_disagree: false,
                        win_untracked: super::callback_win_untracked(vk, win_b),
                        consumed: false,
                        duration_us: elapsed_us(&started),
                    });
                });
            }
            return HookVerdict::Pass;
        }
        let mut relayed = false;
        let mut drop_this_intent = false;
        let consume = SNAP.with(|s| {
            let mut s = s.borrow_mut();
            let st = s.as_mut()?;
            let recorder_candidate =
                capture && (super::is_chord_vk(vk) || st.machine.is_owned_physical(vk));
            if !is_up && (super::is_chord_vk(vk) || recorder_candidate) {
                let (ctrl, alt, shift) = st.machine.tracked_modifiers();
                let async_down = |key: i32| crate::ffi::async_key_down(key as u32);
                let async_ctrl = async_down(VK_CONTROL as i32);
                let async_alt = async_down(VK_MENU as i32);
                let async_shift = async_down(VK_SHIFT as i32);
                let paired_held = st.machine.key_is_down(vk);
                let guard_disagree = ((async_ctrl && !ctrl) || (async_alt && !alt)) && !paired_held;
                if !guard_disagree && !paired_held && async_shift != shift {
                    st.machine.sync_shift_from_async(async_shift);
                }
                if guard_disagree {
                    // Trace-only preheld-guard evidence (chord VKs are
                    // candidates; the privacy gate still applies so a
                    // guard without Win/armed counts filtered).
                    // Skipped unless trace collection is enabled.
                    if st.cb_diag_enabled {
                        let win_g = st.machine.win_held();
                        let armed_g = st.machine.key_is_down(vk);
                        let elapsed = elapsed_us(&started);
                        if super::callback_diag_allows(vk, win_g, armed_g) {
                            st.cb_diag.push(CallbackDiag {
                                vk,
                                scan,
                                is_up: false,
                                source: CallbackSource::Physical,
                                reason: CallbackReason::ModifierGuard,
                                win_before: win_g,
                                win_after: win_g,
                                shift,
                                ctrl,
                                alt,
                                guard_disagree: true,
                                win_untracked: super::callback_win_untracked(vk, win_g),
                                consumed: false,
                                duration_us: elapsed,
                            });
                        } else {
                            st.cb_diag.note_filtered();
                        }
                    }
                    return None;
                }
            }
            let (ctrl_b, alt_b, _) = st.machine.tracked_modifiers();
            let win_b = st.machine.win_held();
            // Armed-hold bit BEFORE `classify_and_queue` below: the
            // classifier clears the hold on chord-up, so reading after
            // would lose a physical chord-up riding an armed hold whose
            // Win-up already ran (diagnostic must still record it).
            let armed_before = st.machine.key_is_down(vk);
            // Shortcut-handling gate (no syscalls beyond the single
            // foreground read inside `callback_origin`): fresh downs
            // consume iff enabled with the gate active; consumed-hold
            // pairs ride the stored down verdict. The publication fence
            // closes the gate further while a newer policy is published
            // but not yet applied, so fresh actions refuse (pass through
            // tracked) instead of consuming under stale policy and
            // getting discarded owner-side. Suspended/fullscreen/
            // gesture/elevated/unmanaged never enter this gate (takeover
            // publication only); the owner rechecks those fresh per
            // intent.
            let gate = keyboard_fresh_gate(st.active);
            let (fg, stamp) = callback_stamp(st);
            let tick = Instant::now();
            // A consumed verdict can leave the queue unchanged (e.g.
            // saturation). The recorder may remove only this event.
            let lane_held_before = st.record_lane.is_held(vk);
            let lane_applies = lane_held_before || capture;
            let queued_before = lane_applies.then(|| st.queue.len());
            let out = super::classify_and_queue_stamped(
                &mut st.machine,
                &mut st.queue,
                vk,
                is_up,
                fg,
                false,
                tick,
                gate,
                stamp,
            );
            // Recorder lane (same borrow, after classification so the
            // classifier's consumed verdict is authoritative, interim
            // D4.1): only a `Some(true)` consumed verdict may relay.
            // Two shapes run here: (a) a held pair this event just
            // classified consumed — paired suppression follows the
            // actual down verdict across lease-generation and
            // foreground changes, so the lane decides on the held
            // event regardless of current liveness/focus; (b) a fresh
            // consumed down while capture applies (live lease +
            // verified foreground). An unconsumed event carrying a
            // held lane is a classifier state surprise (the hold's
            // pin was lost): the lane pair still closes swallowed
            // at its up without dispatching — the queued intent, if
            // any, is dropped by the length-checked pop below and
            // never reaches the owner. A *fresh* unconsumed chord
            // never opens a hold and keeps the classifier verdict
            // untouched (native + manual-entry fallback: nothing is
            // consumed for recording).
            let lane_out = if let Some(queued_before) = queued_before {
                let queued_here = st.queue.len() > queued_before;
                let (lc, la, _) = st.machine.tracked_modifiers();
                let decision = st.record_lane.decide(
                    RecordLaneEvent {
                        vk,
                        is_up,
                        win: win_b,
                        ctrl: lc,
                        alt: la,
                        shift: st.machine.tracked_modifiers().2,
                        classifier_consumed: out == Some(true),
                        generation: lease_snap.generation,
                    },
                    lease_snap.live_at(now_ms),
                    capture,
                );
                match decision {
                    RecordLaneDecision::Relayed => {
                        drop_this_intent = queued_here && st.queue.pop_back_intent();
                        let layout = crate::ffi::foreground_layout();
                        relayed = lease.push_from_callback(
                            RawRecordedKey {
                                scan_code: scan,
                                vk_code: vk,
                                extended: flags & LLKHF_EXTENDED != 0,
                                modifiers_super: win_b,
                                modifiers_ctrl: lc,
                                modifiers_alt: la,
                                modifiers_shift: st.machine.tracked_modifiers().2,
                                layout,
                            },
                            lease_snap.generation,
                        );
                        if relayed {
                            // Only an in-slot down claims the recorded
                            // mask trigger (E8 still fires, D4.1);
                            // occupied-suppressed downs keep the
                            // classifier's own trigger/repeat semantics
                            // and never name a recording.
                            st.machine.claim_recorded_mask(vk);
                        } else {
                            st.record_lane.mark_held_not_in_slot(vk);
                        }
                        Some(decision)
                    }
                    RecordLaneDecision::SwallowedPair => {
                        drop_this_intent = queued_here && st.queue.pop_back_intent();
                        if st.record_lane.held_in_slot(vk) && st.machine.win_held() {
                            // Repeat of an in-slot hold re-affirms the
                            // recorded mask (the classifier's consumed
                            // repeat just overwrote the trigger with
                            // its tiling shape; under capture the
                            // recorded form owns the mask).
                            st.machine.claim_recorded_mask(vk);
                        }
                        Some(decision)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let out = match lane_out {
                Some(RecordLaneDecision::Relayed) => Some(true),
                Some(RecordLaneDecision::SwallowedPair) => Some(true),
                _ => out,
            };
            // Trace-only callback summary for the closed vocabulary.
            // Ordinary keys skip without a record; chord keys without
            // Win/armed count filtered (Win-not-tracked ambiguity volume
            // without content). Same borrow, ends before
            // `CallNextHookEx`. The keyless all-invocation aggregate is
            // timed in the ffi trampoline instead and is unchanged by
            // anything here.
            // Skipped entirely unless trace collection is enabled.
            // `guard_disagree` is always false here (the guard returns
            // early above), so the reason mirrors `classify_and_queue`
            // only. `armed_before`/`win_b` are pre-classification so a
            // chord-up after an early Win-up stays diagnostic.
            if diag_on && st.cb_diag_enabled && super::is_callback_diag_candidate(vk) {
                if !super::callback_diag_allows(vk, win_b, armed_before) {
                    st.cb_diag.note_filtered();
                } else {
                    let (_, _, shift_a) = st.machine.tracked_modifiers();
                    let reason = match lane_out {
                        Some(RecordLaneDecision::Relayed) if !relayed => {
                            CallbackReason::RecordSuppressedOccupied
                        }
                        Some(RecordLaneDecision::Relayed) => CallbackReason::RecordRelayed,
                        Some(RecordLaneDecision::SwallowedPair) => CallbackReason::RecordSwallowed,
                        _ if out.is_none() => CallbackReason::Unclassified,
                        _ if out == Some(true) => CallbackReason::Consumed,
                        _ => CallbackReason::Passed,
                    };
                    let elapsed = elapsed_us(&started);
                    st.cb_diag.push(CallbackDiag {
                        vk,
                        scan,
                        is_up,
                        source: CallbackSource::Physical,
                        reason,
                        win_before: win_b,
                        win_after: st.machine.win_held(),
                        shift: shift_a,
                        ctrl: ctrl_b,
                        alt: alt_b,
                        guard_disagree: false,
                        win_untracked: super::callback_win_untracked(vk, win_b),
                        consumed: out == Some(true),
                        duration_us: elapsed,
                    });
                }
            }
            out
        });
        // Delivery wake rides outside the SNAP borrow (one `SetEvent`,
        // no allocation, no wait): the owner blocks on it instead of
        // polling for the deposited slot key.
        if relayed {
            crate::ffi::signal_recorder_wake();
        }
        if consume == Some(true) {
            return HookVerdict::Consume;
        }
    }
    HookVerdict::Pass
}

/// Sends the E8 down/up pair. Must be called with no SNAP borrow held
/// (see `handle_key_event`). Returns the accepted-event count plus whether
/// the bounded partial-release ran. Accepted exception to the no-native-I/O
/// callback rule: the pair must ride the same Win hold at Win-up time.
fn send_mask_pair() -> crate::ffi::KeyPairSend {
    crate::ffi::send_key_pair(super::VK_MASK as u16)
}

/// Mask evidence line for the owner log: arming chord plus SendInput
/// result. No raw keys, no HWNDs.
pub fn mask_evidence(mask: &QueuedMask) -> serde_json::Value {
    let result = if mask.inserted == 2 && !mask.release_sent {
        "mask-ok"
    } else {
        "mask-failed"
    };
    let mut value = match mask.trigger {
        super::MaskTrigger::Snap { op, direction } => serde_json::json!({
            "trigger_op": op.as_str(),
            "trigger_direction": super::direction_name(direction),
        }),
        super::MaskTrigger::Resize { mode, direction } => serde_json::json!({
            "trigger_op": mode.as_str(),
            "trigger_direction": super::direction_name(direction),
        }),
        super::MaskTrigger::Workspace { op, index } => serde_json::json!({
            "trigger_op": op.as_str(),
            "trigger_index": index,
        }),
        super::MaskTrigger::WorkspaceHistory { op } => serde_json::json!({
            "trigger_op": op.as_str(),
        }),
        super::MaskTrigger::WorkspaceSend { delta, follow } => serde_json::json!({
            "trigger_op": if delta < 0 { "send-prev" } else { "send-next" },
            "trigger_follow": follow,
        }),
        super::MaskTrigger::WorkspaceOutput { direction, follow } => serde_json::json!({
            "trigger_op": "send-output",
            "trigger_direction": super::direction_name(direction),
            "trigger_follow": follow,
        }),
        super::MaskTrigger::WorkspaceMigrate { direction } => serde_json::json!({
            "trigger_op": "migrate-workspace",
            "trigger_direction": super::direction_name(direction),
        }),
        super::MaskTrigger::Maximize => serde_json::json!({
            "trigger_op": "maximize",
        }),
        super::MaskTrigger::Fullscreen => serde_json::json!({
            "trigger_op": "fullscreen",
        }),
        super::MaskTrigger::Float => serde_json::json!({
            "trigger_op": "float",
        }),
        super::MaskTrigger::Sticky => serde_json::json!({
            "trigger_op": "sticky",
        }),
        super::MaskTrigger::Orientation => serde_json::json!({
            "trigger_op": "orientation",
        }),
        super::MaskTrigger::WorkspaceTiling => serde_json::json!({
            "trigger_op": "workspace-tiling",
        }),
        super::MaskTrigger::LaunchBrowser => serde_json::json!({
            "trigger_op": "launch-browser",
        }),
        super::MaskTrigger::LaunchTerminal => serde_json::json!({
            "trigger_op": "launch-terminal",
        }),
        super::MaskTrigger::Recorded { .. } => serde_json::json!({
            // The recorded key's identity never enters the log: the
            // recorder lane is named, its key is not (D4.1 closed
            // vocabulary; key values live only in the lease delivery).
            "trigger_op": "recorded-chord",
        }),
    };
    value["inserted"] = serde_json::Value::from(mask.inserted);
    value["release_sent"] = serde_json::Value::from(mask.release_sent);
    value["result"] = serde_json::Value::from(result);
    value
}

/// Install the low-level hook on the calling thread. The caller must pump
/// messages so the callback runs. Fails closed: install failure is an
/// error, never a silent run without the visible takeover.
pub fn install(config: KeyboardConfig) -> std::result::Result<crate::ffi::SnapKeyHook, String> {
    // Create the recorder wake event here (owner thread) so the hook
    // callback only ever signals it — never allocates.
    crate::ffi::ensure_recorder_wake();
    SNAP.with(|s| {
        *s.borrow_mut() = Some(SnapHookState {
            machine: SnapClassify::new(config),
            queue: SnapQueue::new(),
            origins: HashMap::new(),
            active: false,
            cb_diag: CallbackDiagBuf::new(),
            cb_diag_enabled: false,
            mask_sends: 0,
            mask_send_max_us: 0,
            esc_edge: false,
            esc_seq: 0,
            break_epoch: 0,
            record_lane: RecordLane::new(),
        });
    });
    crate::ffi::reset_keyless_timing();
    crate::ffi::set_snapkey_sink(handle_key_event);
    match crate::ffi::install_snapkey_hook() {
        Some(hook) => Ok(hook),
        None => {
            crate::ffi::clear_snapkey_sink();
            SNAP.with(|s| *s.borrow_mut() = None);
            Err("error: SetWindowsHookExW(WH_KEYBOARD_LL) failed".to_owned())
        }
    }
}

/// Owner drain: take all pending trace-only callback summaries, oldest
/// first. Bounded at [`super::CALLBACK_DIAG_CAP`]; the owner logs these
/// trace-only.
pub fn drain_callback_diag() -> Vec<super::CallbackDiag> {
    SNAP.with(|s| {
        s.borrow_mut()
            .as_mut()
            .map(|st| st.cb_diag.drain())
            .unwrap_or_default()
    })
}

/// Cumulative callback-summary evictions.
pub fn callback_diag_dropped() -> u32 {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.cb_diag.dropped)
            .unwrap_or(0)
    })
}

/// Cumulative privacy-denied chord candidates (never recorded).
pub fn callback_diag_filtered() -> u32 {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.cb_diag.filtered)
            .unwrap_or(0)
    })
}

/// Owner switch for trace-only callback collection (`cb_diag` plus the
/// mask-send aggregate). Applied immediately after install from the
/// owner's `--trace` flag; the hook collects nothing until enabled.
/// Narrow setter (not an install signature change) so the portable
/// product surface is untouched.
pub fn set_callback_diag_enabled(enabled: bool) {
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.cb_diag_enabled = enabled;
        }
    });
    crate::ffi::set_keyless_timing_enabled(enabled);
}

/// Trace-only mask-send aggregate: `(sends, max_send_us)`. Sends counts
/// `SendInput` mask pairs (saturating); `max_send_us` is the max observed
/// send microseconds with no borrow held. Zero unless trace collection
/// is enabled.
pub fn mask_send_stats() -> (u32, u32) {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.mask_sends, st.mask_send_max_us))
            .unwrap_or((0, 0))
    })
}

/// Trace-only keyless callback-duration summary, forwarded from the
/// ffi trampoline aggregate: cumulative count, p99/max ceiling
/// microseconds, and saturation drops over EVERY `WH_KEYBOARD_LL`
/// invocation while trace was on (see `crate::ffi::llhook`). Zero
/// when trace never ran. Read-only; the owner publishes it through
/// the existing diag slot with no wake or deadline of its own.
#[must_use]
pub fn callback_duration_summary() -> CallbackDurationSummary {
    crate::ffi::callback_duration_summary()
}

/// Uninstall and drop hook state. Returns the actual unhook result:
/// process exit releases the hook in any case, but success is never
/// fabricated here. State mutates only on success: a failed unhook
/// retains the full classifier state (including arm/swallow obligations),
/// so a creator-side retry still sees the live gesture and no paired Up
/// can leak through as a passed-through click. The Win-up itself always
/// passed through, so no stuck keys are possible; a partial E8 pair
/// resolves to one bounded release attempt at send time.
pub fn uninstall(hook: &mut crate::ffi::SnapKeyHook) -> bool {
    if !crate::ffi::uninstall_snapkey_hook(hook) {
        return false;
    }
    crate::ffi::clear_snapkey_sink();
    crate::ffi::set_keyless_timing_enabled(false);
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.machine.set_enabled(false);
        }
    });
    SNAP.with(|s| *s.borrow_mut() = None);
    true
}

/// Discard every carried edge across a landmark discontinuity (power
/// suspend/resume, session lock/unlock/connect/disconnect, desktop
/// switch): the classifier forgets all modifier levels, hold slots,
/// pins, and the mask obligation; cached origins clear; the pump Esc
/// edge drops (with `esc_seq` kept monotonic so START snapshots stay
/// ordered); and the queued snap batch drains stale. Configuration,
/// bindings, counters, and the keyless histogram survive — a following
/// rebind republishes the retained snapshot over this same state, and
/// no `reset_keyless_timing` runs here. Returns the drained stale
/// count. Zero when no hook state lives on this thread (hookless runs
/// nothing to discard).
pub fn discard_carried_state() -> usize {
    // The policy sink stays registered: a plain discard (suspend/lock/
    // disconnect) keeps the live hook classifying from the clean slate,
    // and a rebind re-registers it after the fresh install below.
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return 0;
        };
        st.machine.discard_carried();
        st.record_lane.clear();
        // Origin reset / landmark recovery: break press-order cuts so
        // presses stamped before the discard never merge with later ones.
        st.break_epoch = st.break_epoch.wrapping_add(1);
        st.origins.clear();
        st.active = false;
        st.esc_edge = false;
        st.queue.drain_stale()
    })
}

/// Landmark recovery rebind on the pump thread: discard carried state,
/// then unhook-plus-install the carried handle through the same
/// trampoline, then restore the policy sink. Deliberately NOT
/// [`uninstall`] plus [`install`]: those reset the classifier, queue,
/// config, counters, and the keyless histogram, which landmark
/// recovery must preserve (only the OS hook handle is stale). The
/// [`crate::ffi::RebindOutcome`] passes through: `Absent` (silent
/// eviction or failed reinstall) drops the handle into the pump's
/// install-retry path; `Retained` (real unhook failure) keeps the
/// possibly-live handle for a rebind retry — never a duplicate
/// install. Returns whether the hook is live again with discarded
/// state.
pub fn rebind_hook(hook: &mut crate::ffi::SnapKeyHook) -> crate::ffi::RebindOutcome {
    discard_carried_state();
    let outcome = crate::ffi::rebind_snapkey_hook(hook);
    if outcome == crate::ffi::RebindOutcome::Live {
        crate::ffi::set_snapkey_sink(handle_key_event);
    }
    outcome
}

/// Test-only mask-obligation probe (no hooks, no native calls): true
/// while a consumed chord still owes the Win-up E8
/// pair. Driven directly in callback tests that must not perform a real
/// `SendInput`.
#[cfg(test)]
pub fn test_mask_pending() -> bool {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|st| st.machine.mask_pending)
    })
}

/// Test-only applied-origin snapshot (no hooks, no native calls): the
/// currently applied chord-origin map for FIFO-order assertions.
#[cfg(test)]
pub fn test_keyboard_origins() -> HashMap<u64, SnapOrigin> {
    SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.origins.clone())
            .unwrap_or_default()
    })
}

/// Pump-thread drain of this thread's hook-state Esc-cancel edge (no
/// hooks: `false`). The input pump calls this between message
/// drains to wake the owner once per edge; the product owner latches
/// through the process-global edge, so consuming here steals nothing.
/// Legacy same-thread owners never share this thread's state.
pub fn take_pump_esc_edge() -> bool {
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return false;
        };
        std::mem::replace(&mut st.esc_edge, false)
    })
}
/// Owner take for relayed recording keys: claims the single
/// outstanding raw key under its deposit-time lease generation.
/// While the returned claim is alive the slot stays occupied, so a
/// blocked pipe write can never accumulate a second pending chord
/// behind it (further deposits refuse to manual entry). The owner
/// translates off-hook, validates with [`delivery_still_valid`]
/// and again immediately before the send, then retires the claim
/// via [`finish_recorded_claim`] (dropping it discards the key the
/// same way). `None` when the slot is empty, mid-deposit, already
/// claimed, or retiring. No allocation. The lease slot is
/// process-global, so the take works from any thread regardless of
/// which thread installed the hook. Connection Arc identity stays
/// the glue's responsibility.
pub fn take_recorded_key() -> Option<super::CaptureClaim<'static>> {
    super::recorder_lease().take_for_delivery()
}

/// Retire a delivery claim without waiting: frees the claimed slot
/// for the next chord and signals the recorder wake event so any
/// thread blocked in [`wait_for_recorded_key`] re-peeks promptly
/// (an empty slot simply re-waits on its remaining budget). The
/// delivery glue calls this after the pipe send (or discard),
/// instead of merely dropping the claim.
pub fn finish_recorded_claim(claim: super::CaptureClaim<'_>) {
    drop(claim);
    crate::ffi::signal_recorder_wake();
}

/// Whether a key taken under `generation` may still be sent on the
/// wire right now: the generation is still current (no
/// release/re-arm raced the take), its lease is still live, and the
/// foreground window still belongs to that lease's verified client
/// pid. The owner calls this after off-hook layout translation and
/// again immediately before the pipe send — a focus switch or lease
/// end in between fails the check and the key is discarded, never
/// sent. One snapshot plus one foreground read; no allocation.
pub fn delivery_still_valid(generation: u64) -> bool {
    let snap = super::recorder_lease().snapshot();
    snap.generation == generation
        && snap.live_at(super::recorder_now_ms())
        && foreground_pid() == snap.client_pid
}

/// Block for the next deposited recording key up to `timeout_ms`
/// (wake-event wait, no polling): returns the taken key with its
/// generation when one lands in time, `None` on timeout or when the
/// wake event is unavailable. A take racing the deposit retries the
/// wait (the deposit's signal may have been consumed by the peek);
/// a key already outstanding returns at once. Timeout `0` is a
/// non-blocking probe. The caller still validates the generation
/// with [`delivery_still_valid`] before sending.
pub fn wait_for_recorded_key(timeout_ms: u32) -> Option<super::CaptureClaim<'static>> {
    if let Some(taken) = take_recorded_key() {
        return Some(taken);
    }
    if timeout_ms == 0 {
        return crate::ffi::wait_recorder_wake(0)
            .then(take_recorded_key)
            .flatten();
    }
    let started = std::time::Instant::now();
    loop {
        let elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        let remaining = timeout_ms.saturating_sub(elapsed_ms);
        if remaining == 0 {
            return take_recorded_key();
        }
        if !crate::ffi::wait_recorder_wake(remaining) {
            return take_recorded_key();
        }
        if let Some(taken) = take_recorded_key() {
            return Some(taken);
        }
        // A consumed signal with an empty slot is a stale wake (a
        // racing take already retired it): keep waiting on the
        // remaining budget for the next deposit.
    }
}

/// Stable native handle of the recorder wake event for glue that
/// already owns a wait set (`0` when creation failed). Signaled by
/// the hook callback on each slot deposit; auto-reset.
pub fn record_delivery_wake_handle() -> usize {
    crate::ffi::recorder_wake_handle()
}

/// Owner-side release of the armed recording lease (peer disconnect
/// through `release_any`, hook teardown): clears immediately and
/// retires the outstanding slot key. Lane holds are NOT cleared
/// here: a consumed hold's paired repeat/up must still close
/// swallowed after release, never dispatch as tiling; the matching
/// up clears its hold. Returns whether a lease was armed.
pub fn release_recorder() -> bool {
    super::recorder_lease().release_any()
}

/// Exact-generation release for the delivery/write-loss path: clears
/// the lease only when it is still the lease taken under
/// `generation`, so a failed pipe write can never clear a successor
/// lease armed after this key was taken. Returns whether it
/// released. Connection Arc identity stays with the glue.
pub fn release_recorder_if_current(lease_id: std::num::NonZeroU64, generation: u64) -> bool {
    super::recorder_lease().release_if_current(lease_id, generation)
}

/// Test-only hook-state installer (no `SetWindowsHookExW`, no native
/// effects): mirrors [`install`](Self::install)'s TLS init so step tests
/// drive the production apply/drain logic without hooks. Also registers
/// the production policy with the ffi trampoline so
/// [`test_drive_llproc`] drives the real callback path.
#[cfg(test)]
pub fn test_ensure_state(config: KeyboardConfig) {
    crate::ffi::set_snapkey_sink(handle_key_event);
    SNAP.with(|s| {
        *s.borrow_mut() = Some(SnapHookState {
            machine: SnapClassify::new(config),
            queue: SnapQueue::new(),
            origins: HashMap::new(),
            active: false,
            cb_diag: CallbackDiagBuf::new(),
            cb_diag_enabled: false,
            mask_sends: 0,
            mask_send_max_us: 0,
            esc_edge: false,
            esc_seq: 0,
            break_epoch: 0,
            record_lane: RecordLane::new(),
        });
    });
    crate::ffi::reset_keyless_timing();
}

/// Test-only state teardown (no native calls).
#[cfg(test)]
pub fn test_clear_state() {
    crate::ffi::clear_snapkey_sink();
    crate::ffi::set_keyless_timing_enabled(false);
    SNAP.with(|s| *s.borrow_mut() = None);
}

/// Test-only queue injection (no hooks, no native calls): push one
/// classifier record straight into the hook queue for drain/offer tests.
/// Mirrors saturation accounting.
#[cfg(test)]
pub fn test_push_queued(event: QueuedSnapEvent) -> bool {
    SNAP.with(|s| {
        s.borrow_mut()
            .as_mut()
            .is_some_and(|st| st.queue.push(event))
    })
}

/// Test-only production-callback drive (no hooks, no `SendInput`): feeds
/// one fabricated low-level event through the real trampoline plus the
/// production policy. Safe scalar inputs only: injected-filtered traffic,
/// Esc downs, and ordinary physical keys. Never drive a Win-up that could
/// reserve the mask (that path performs a real `SendInput`). Up/Down
/// outcomes are the production verdicts (`1` = consumed or swallowed,
/// `CallNextHookEx` result = pass-through).
#[cfg(test)]
pub fn test_drive_llproc(
    vk: u32,
    scan: u32,
    flags: u32,
    extra: u64,
) -> windows_sys::Win32::Foundation::LRESULT {
    crate::ffi::drive_snapkey(vk, scan, flags, extra)
}

#[cfg(test)]
mod sys_tests;
