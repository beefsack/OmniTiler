// Deferred-show settle waits for workspace visibility transitions.
//
// Mutter queues its calc-showing pass behind the synchronous
// notifications that precede it: meta_workspace_activate_with_focus
// flips the active workspace and emits "active-workspace-changed"
// BEFORE queueing META_LATER_CALC_SHOWING laters (workspace.c,
// 48.0 and 51.1), and the same queue-before-notify ordering holds
// for window membership changes (change_workspace /
// move_to_monitor) and unminimise. Raw is_hidden() therefore
// stays stale in captures taken synchronously after those
// notifications - native fences and the core member-only
// continuation alike - until the queued pass runs.
//
// Two gates park capture over that window, both released by one
// BEFORE_REDRAW later (MetaLaterType order puts it after
// CALC_SHOWING in the same before-update pass; see compat.ts
// scheduleBeforeRedraw):
//
//   1. The activation gate (noteShowSettleActivated), armed
//      synchronously from "active-workspace-changed" before the
//      structural fence. Capture entry and the pre-observe loop
//      guard are pending-only checks against it. It covers
//      windows whose facts are unreadable too, so it stays even
//      where gate 2 proves the same transition.
//   2. The fact-based candidate gate (parkFreshCandidates),
//      fed by captureObservation itself: facts already read for
//      the snapshot (raw hidden, minimized, native workspace,
//      switching/static placement, showing predicate read only
//      for matching rows) collect deferred-show candidates with
//      no extra roster enumeration. A window on the active
//      switching workspace or a static secondary (primary-only,
//      effective on-all-workspaces) with raw hidden true,
//      minimized false and showing_on_its_workspace() true is a
//      deferred show, not a genuine hide. The capture lane
//      gates after enumeration but before any publication or
//      draining: the snapshot is discarded, one settle pass
//      runs, and the released capture re-observes. A window
//      still raw-hidden afterwards reports truthfully and never
//      re-parks at the same placement (see
//      RuntimeState.showSettleParked).
//
// If the laters chain is unbound or throws, the wait falls back
// to a single GLib idle (PRIORITY_DEFAULT) turn - one bounded
// asynchronous release, logged once per enable, cancelled by
// teardown like the laters wait. That fallback carries no
// calc-showing order guarantee: the turn may run before Mutter's
// queued pass, so a still-deferred flag then reports truthfully
// in that capture and the next genuine transition re-parks.
// The waits are generation-independent: authority retirement
// (sleep/rebind) retains them; only extension teardown cancels.

import GLib from "gi://GLib";
import type { DisplayLike, WindowLike } from "gi://Meta";
import { scheduleBeforeRedraw } from "./compat";
import { captureObservation, stableSequenceId, type ObserveSnapshot } from "./observe";
import { constNumber, type RuntimeState } from "./runtime-state";
import { shellHost } from "./shell-host";

declare const global: { display: DisplayLike };

export type ShowSettleRelease = (state: RuntimeState) => void;

function warnFallbackOnce(state: RuntimeState): void {
    if (!state.showSettleFallbackWarned) {
        state.showSettleFallbackWarned = true;
        state.log.warn("event=workspace-show-settle-fallback no-calc-showing-order-guarantee");
    }
}

// One GLib idle turn as the bounded fallback arm. Null when the
// idle source itself refuses, so the caller can still release
// asynchronously rather than park forever.
function scheduleIdleFallback(
    state: RuntimeState,
    onSettle: () => boolean,
): (() => void) | null {
    try {
        const id = GLib.idle_add(constNumber(GLib.PRIORITY_DEFAULT, 0), (): boolean => {
            onSettle();
            return false;
        });
        if (typeof id === "number" && Number.isSafeInteger(id) && id !== 0) {
            warnFallbackOnce(state);
            let cancelled = false;
            return (): void => {
                if (cancelled) {
                    return;
                }
                cancelled = true;
                try {
                    GLib.source_remove(id);
                } catch (error) {
                    void error;
                }
            };
        }
    } catch (error) {
        void error;
    }
    return null;
}

// Arm the settle wait for the current epoch. The callback is a
// one-shot source that already removed itself, so it only clears
// the pending slot, re-arms when a newer epoch landed first, and
// otherwise releases the capture gate. The identity check makes
// a superseded or teardown-cancelled source inert.
export function armShowSettleWait(state: RuntimeState, release: ShowSettleRelease): void {
    const epoch = state.showSettleEpoch;
    let cancel: (() => void) | null = null;
    const onSettle = (): boolean => {
        if (state.disposed || state.pendingShowSettleCancel !== cancel) {
            return false;
        }
        state.pendingShowSettleCancel = null;
        if (state.showSettleEpoch !== epoch) {
            armShowSettleWait(state, release);
            return false;
        }
        release(state);
        return false;
    };
    cancel = scheduleBeforeRedraw(global.display, onSettle);
    if (cancel === null) {
        cancel = scheduleIdleFallback(state, onSettle);
    }
    if (cancel === null) {
        // Even the idle fallback refused: one microtask turn is
        // still a single bounded asynchronous release, and the
        // identity/disposed guards above keep teardown safe.
        warnFallbackOnce(state);
        cancel = (): void => undefined;
        state.pendingShowSettleCancel = cancel;
        void Promise.resolve().then((): void => {
            onSettle();
        });
        return;
    }
    state.pendingShowSettleCancel = cancel;
}

// Activation note, entered synchronously from the manager's
// "active-workspace-changed" signal (native and core-driven
// activations both emit it). Arming here - before the structural
// fence schedules any capture - gates observation until the
// queued calc-showing pass settles. The presentation hide and
// structural counter stay in that synchronous fence, unchanged.
export function noteShowSettleActivated(state: RuntimeState, release: ShowSettleRelease): void {
    if (state.disposed) {
        return;
    }
    state.showSettleEpoch += 1;
    if (state.pendingShowSettleCancel === null) {
        armShowSettleWait(state, release);
    }
}

// Proven-transition reset for one window: workspace-changed,
// notify::minimized and monitor entered/left events prove a
// genuine visibility transition for that window, so its
// consumed park is forgotten even when the transition lands
// back on the exact candidate placement it parked at (a
// minimise/unminimise or an away-and-back move between
// captures, with no intervening non-candidate round). Generic
// capture events (geometry, focus and kin) never call this, so
// they cannot re-acquire the same window repeatedly.
export function noteShowSettleTransition(state: RuntimeState, win: WindowLike): void {
    if (state.disposed) {
        return;
    }
    try {
        const id = stableSequenceId(win);
        if (id !== null) {
            state.showSettleParked.delete(id);
        }
    } catch (error) {
        void error;
    }
}

// Post-enumeration candidate gate, called by the capture loop
// right after captureObservation and before publication or
// draining. Consumes the collector's fresh flag: arms one
// settle wait (unless one is already armed) and reports parked
// so the caller discards the snapshot and re-observes after
// the pass. Consumed placements recorded by the collector
// never re-park; entries leave the map only via proven
// transition resets above and closed-window cleanup in the
// capture loop, so an unreadable round cannot re-arm them.
function parkFreshCandidates(state: RuntimeState, release: ShowSettleRelease): boolean {
    const fresh = state.showSettleFresh;
    state.showSettleFresh = false;
    if (state.pendingShowSettleCancel !== null) {
        return true;
    }
    if (fresh) {
        state.showSettleEpoch += 1;
        armShowSettleWait(state, release);
    }
    return fresh;
}

// Both capture entry and its continuation hold the wake ticket
// while an armed wait owns the next observation. Authority
// retirement preserves that wait so a rebound generation still
// observes only after calc-showing settles.
export function holdCaptureForShowSettle(state: RuntimeState): boolean {
    if (state.pendingShowSettleCancel === null) {
        return false;
    }
    state.capturePending = true;
    return true;
}

export function captureSettledObservation(state: RuntimeState, release: ShowSettleRelease, windows: readonly WindowLike[]): ObserveSnapshot | null {
    state.showSettleFresh = false;
    const snapshot = captureObservation(shellHost(state), state.scope, state.displayConfig, windows);
    if (snapshot === null) {
        state.log.debug("event=observe-unreadable");
        return null;
    }
    if (parkFreshCandidates(state, release)) {
        state.capturePending = true;
        return null;
    }
    return snapshot;
}

export function pruneClosedShowSettleWindows(state: RuntimeState): void {
    for (const id of state.showSettleParked.keys()) {
        if (state.unmanagedIds.has(id) || !state.liveRosterIds.has(id)) {
            state.showSettleParked.delete(id);
        }
    }
}
