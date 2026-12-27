// Display, workspace-manager, monitor, overview, and settings
// signal wiring for one enable: every handler here only re-proves
// live facts and enters the fences in capture-loop.ts (structural
// hide, invalid watermark) or the grab state machine in input.ts.
// Subscription ownership stays in RuntimeState.signalIds, torn
// down in reverse order by extension.ts teardown.

import Clutter from "gi://Clutter";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import type { GnomeInputTracker } from "./input";
import {
    applyCapturePauseLane,
    connectSafe,
    noteInvalid,
    noteSettingsChanged,
    pauseOwnedHotplug,
    raiseInvalidFloor,
    releaseShowSettleCapture,
    requestBind,
    retireAuthority,
    runCapture,
    structuralInvalid,
    wireWindow,
    type SignalTarget,
} from "./capture-loop";
import { APPEARANCE_EXTENSION_KEYS } from "./appearance";
import { EXTENSION_SETTINGS_KEYS, cancelShowSettleWait, clearRetained, noteLiveFocusTransition, readExtensionBool, readWorkspaceGates, refreshStateAppearance, updateFullscreenSuspension, type RuntimeState } from "./runtime-state";
import { beginRecoveryDisplayConfig } from "./display-config";
import { backendMonitorManager } from "./shell-host";
import { noteShowSettleActivated, noteShowSettleTransition } from "./show-settle";

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

// Activation note, entered synchronously from the manager's
// "active-workspace-changed" signal (native and core-driven
// activations both emit it); see show-settle.ts for the gate
// design. Arming here stays before the structural fence.
export function noteWorkspaceActivated(state: RuntimeState): void {
    noteShowSettleActivated(state, releaseShowSettleCapture);
}

export function wireSignals(state: RuntimeState): void {
    const bag = state.signalIds;
    // Focus/view/eligibility/membership changes hide retained
    // presentation synchronously, then schedule fresh capture.
    const onStructural = (): void => structuralInvalid(state);
    const display = global.display as SignalTarget;
    const wireFromSignal = (win: unknown, transition: boolean): void => {
        if (state.disposed) {
            return;
        }
        if (win !== null && typeof win === "object") {
            const window = win as WindowLike;
            if (transition) {
                noteShowSettleTransition(state, window);
            }
            wireWindow(state, window);
        }
        onStructural();
    };
    // GJS puts the emitter first. In Mutter 48.0 and 51.1,
    // monitor signals pass an index before the window; creation doesn't.
    connectSafe(display, "window-created", (_display, win): void => {
        // New-window hold first (section 5): inhibit the
        // newcomer synchronously in this dispatch, before the
        // structural capture it schedules can observe it.
        // Inert outside armed owned mode.
        if (!state.disposed && win !== null && win !== undefined && typeof win === "object") {
            try {
                state.visibility?.holdNewWindow(win as WindowLike);
            } catch (error) {
                void error;
            }
        }
        wireFromSignal(win, false);
    }, bag);
    for (const signal of ["window-entered-monitor", "window-left-monitor"]) {
        connectSafe(display, signal, (_display, _monitorIndex, win): void => {
            // Refused-newcomer rejudge on entering a monitor
            // (section 5): never releases relatives by itself.
            if (signal === "window-entered-monitor" && !state.disposed
                && win !== null && win !== undefined && typeof win === "object") {
                try {
                    state.visibility?.rejudgeHeld(win as WindowLike);
                } catch (error) {
                    void error;
                }
            }
            wireFromSignal(win, true);
        }, bag);
    }
    connectSafe(display, "notify::focus-window", (): void => {
        if (!state.disposed) {
            // Section 5 focus rule first: focus landing on a
            // window OmniTiler hid clears synchronously, before
            // any capture can treat it as a live foreground.
            // Empty-ledger (native) states read no focus here.
            try {
                state.visibility?.clearFocusIfLedgerHidden();
            } catch (error) {
                void error;
            }
            // Break (or own-advance-note) the press-stamp epoch
            // synchronously with the transition, before the
            // structural capture it schedules can select a cut.
            noteLiveFocusTransition(state);
            onStructural();
        }
    }, bag);
    connectSafe(display, "workareas-changed", onStructural, bag);
    connectSafe(display, "restacked", (): void => {
        if (state.disposed) {
            return;
        }
        state.presentation?.restack();
        noteInvalid(state);
    }, bag);
    connectSafe(display, "in-fullscreen-changed", (): void => {
        if (state.disposed) {
            return;
        }
        // No monitor argument on this signal: fence in-flight
        // witnesses structurally, hide-only retire the covered
        // output's shapes, then refresh core's suspension
        // verdict. Unaffected outputs keep their paint.
        state.structuralCounter += 1;
        state.presentation?.handleFullscreenChanged();
        noteInvalid(state);
    }, bag);
    connectSafe(display, "grab-op-begin", (...args: unknown[]): void => {
        if (state.disposed) {
            return;
        }
        const win = args[1];
        if (win === undefined || win === null || typeof win !== "object") {
            return;
        }
        wireWindow(state, win as WindowLike);
        const begun = state.inputTracker?.grabBegin(win, Number(args[2])) === true;
        if (begun) {
            state.grabWindow = win as WindowLike;
            state.grabUnmanaging = false;
            // Replies sent before the grab must not write frames
            // to the dragged window: raise the invalidation floor
            // only (no structural bump, no presentation hide, no
            // immediate capture); the scheduled gesture wake sends
            // the single covering capture carrying the started row.
            raiseInvalidFloor(state);
        }
    }, bag);
    connectSafe(display, "grab-op-end", (...args: unknown[]): void => {
        if (state.disposed) {
            return;
        }
        const win = args[1];
        if (win === undefined || win === null || typeof win !== "object") {
            // No window arg while a grab is tracked: fail closed.
            // grabEnd(null, null) cancels the tracker grab (or
            // clears a stale barrier) and re-arms the FFC edge;
            // the structural bump + gesture terminal fence any
            // in-flight reply exactly like a named end.
            if (state.inputTracker?.isGrabActive() === true) {
                state.inputTracker.grabEnd(null, null);
                state.grabWindow = null;
                state.grabUnmanaging = false;
                state.structuralCounter += 1;
                state.presentation?.noteGestureTerminal();
            }
            return;
        }
        // Mutter emits grab-op-end synchronously inside the
        // dispatch that ends the grab, so the currently
        // dispatched event is the terminal witness (null when
        // none is dispatching -> tracker cancels fail-closed).
        let currentEvent: unknown = null;
        try {
            currentEvent = !state.grabUnmanaging && typeof Clutter.get_current_event === "function"
                ? Clutter.get_current_event()
                : null;
        } catch (error) {
            void error;
            currentEvent = null;
        }
        state.inputTracker?.grabEnd(
            win,
            currentEvent as Parameters<GnomeInputTracker["grabEnd"]>[1],
        );
        if (state.grabWindow === (win as WindowLike)) {
            state.grabWindow = null;
            state.grabUnmanaging = false;
        }
        // Fence any capture derived before the grab ended: its
        // late reply must not repaint move-triggered shapes.
        state.structuralCounter += 1;
        state.presentation?.noteGestureTerminal();
    }, bag);
    try {
        const manager = global.display.get_workspace_manager() as SignalTarget;
        // Arm the settle gate BEFORE the structural fence: the
        // fence's capture would otherwise observe in the same
        // synchronous dispatch, before calc-showing clears hide.
        connectSafe(manager, "active-workspace-changed", (): void => {
            noteWorkspaceActivated(state);
            onStructural();
        }, bag);
        for (const signal of ["workspaces-reordered", "workspace-added", "workspace-removed", "notify::n-workspaces"]) {
            connectSafe(manager, signal, onStructural, bag);
        }
    } catch (error) {
        void error;
    }
    const monitorManager = backendMonitorManager();
    if (monitorManager !== null) {
        connectSafe(monitorManager, "monitors-changed", (): void => {
            if (state.disposed) {
                return;
            }
            // Owned mode (section 7, "Display removed or
            // returned"): pause capture locally instead of
            // retiring the session - the session stands, capture
            // waits for a fresh DisplayConfig, and the first
            // successful capture in the pause epoch resumes it.
            if (state.ownedMode === true) {
                pauseOwnedHotplug(state);
                return;
            }
            // Monitor hotplug is a confirmed disruptive edge: the
            // old roster's authority retires synchronously (no
            // capture may apply through it), then a fresh positive
            // DisplayConfig gates the owed fresh handshake.
            // While sleeping the fetch waits for the wake edge;
            // duplicates coalesce through the fetch epoch.
            retireAuthority(state, "monitors-changed", { awaitFreshDisplayConfig: true });
            if (!state.sleeping) {
                beginRecoveryDisplayConfig(state);
            }
        }, bag);
    }
    // Owned only: lock cancels pending activation work. The
    // deferred-turn lock check is the second fence.
    if (state.activation !== null) {
        connectSafe(Main.sessionMode as unknown as SignalTarget, "updated", (): void => {
            if (state.disposed) {
                return;
            }
            let locked = false;
            try {
                locked = Main.sessionMode?.isLocked === true;
            } catch (error) {
                void error;
                locked = true;
            }
            if (locked) {
                state.activation?.cancelPending();
            }
        }, bag);
    }
    connectSafe(Main.overview as SignalTarget, "showing", (): void => {
        state.log.debug("event=overview-showing-writes-deferred");
        // Strict immediate hide + structural fence: a capture
        // derived before the overview must not re-arm shapes
        // when its reply lands during/after it. The pager is a
        // panel surface and keeps its projection. "hidden"
        // re-captures below.
        state.structuralCounter += 1;
        state.presentation?.invalidate();
    }, bag);
    connectSafe(Main.overview as SignalTarget, "hidden", (): void => {
        if (!state.disposed) {
            // The hidden wake is the presentation boundary for
            // writes the overview veto deferred: it must capture
            // now, not ride the show-settle wait the hide's
            // workspace activation armed (that wait releases on a
            // before-redraw later, which a stalled frame clock
            // starves indefinitely). Cancelling the wait risks
            // only stale-hidden reads in this one capture, which
            // core holds fail-safe; the candidate gate inside the
            // capture still parks genuinely deferred shows, and
            // shown wakes re-capture as facts settle.
            cancelShowSettleWait(state);
            void runCapture(state);
        }
    }, bag);
    const settings = state.mutterSettings;
    if (settings !== null) {
        for (const key of ["changed::workspaces-only-on-primary", "changed::dynamic-workspaces"]) {
            connectSafe(settings as SignalTarget, key, (): void => {
                if (state.disposed) {
                    return;
                }
                // Owned mode (design section 3): the handshake
                // shape is constant, so a readable gate change
                // skips the rebind entirely - no generation bump,
                // no session reset, no hidden-window release.
                // noteInvalid only re-proves on the next capture,
                // whose gate check re-tracks the pair so the
                // primary-only sticky projection refreshes. An
                // unreadable read falls through to the fence
                // below (section 7: invalid settings gates
                // release all), exactly as native mode does.
                if (state.ownedMode === true && readWorkspaceGates(state) !== null) {
                    noteInvalid(state);
                    return;
                }
                clearRetained(state);
                state.settingsGeneration += 1;
                // New generation is unaccepted until the rebind
                // lands: keep the binder paused (lease proof is
                // preserved in brokerCapturePaused).
                applyCapturePauseLane(state);
                state.client?.reset("workspace-settings-changed");
                if (readWorkspaceGates(state) === null) {
                    state.log.warn("event=workspace-settings-unreadable-rebind-withheld");
                    return;
                }
                requestBind(state);
            }, bag);
        }
    }
    const extSettings = state.extensionSettings;
    if (extSettings !== null) {
        // Every computational key re-publishes the complete
        // snapshot at the next capture: the handler only sets
        // the dirty ticket (noteSettingsChanged), and the next
        // flight reads fresh once and publishes iff diverged.
        // Focus-follows-cursor additionally refreshes the
        // desired-cache and tracker safety synchronously: the
        // pointer tracking arms only on a core-accepted value, and
        // disabling disarms it before any publication settles.
        for (const key of EXTENSION_SETTINGS_KEYS) {
            connectSafe(extSettings as SignalTarget, `changed::${key}`, (): void => {
                if (state.disposed) {
                    return;
                }
                if (key === "focus-follows-cursor") {
                    const enabled = readExtensionBool(state, "focus-follows-cursor");
                    if (enabled !== state.focusFollowsCursor) {
                        state.focusFollowsCursor = enabled;
                        // Suspension first: enabling FFC under a
                        // fullscreen focus must land suspended, never
                        // briefly arming pointer tracking.
                        updateFullscreenSuspension(state);
                        state.inputTracker?.setFocusFollowsCursor(enabled && state.focusFollowsCursorAccepted === true);
                    }
                }
                noteSettingsChanged(state);
            }, bag);
        }
        // Host-local appearance keys repaint resolved colours in
        // place only: no snapshot, no capture, no bind. The shared
        // handler re-resolves once per signal burst and restyles
        // only when a resolved colour or the preview switch moved.
        const onAppearanceChanged = (): void => {
            if (state.disposed) {
                return;
            }
            if (refreshStateAppearance(state)) {
                state.presentation?.restyleAppearance();
            }
        };
        for (const key of APPEARANCE_EXTENSION_KEYS) {
            connectSafe(extSettings as SignalTarget, `changed::${key}`, onAppearanceChanged, bag);
        }
        // Host-local strip visibility (top-bar-pager /
        // replace-activities-button): apply synchronously to the
        // strip only. These keys are not computational snapshot
        // keys, so no capture, settings publication, or rebind
        // rides this lane; the strip re-reads nothing itself.
        for (const key of ["top-bar-pager", "replace-activities-button"]) {
            connectSafe(extSettings as SignalTarget, `changed::${key}`, (): void => {
                if (state.disposed) {
                    return;
                }
                state.pagerVisibilityRefresh?.();
            }, bag);
        }
    }
    const interfaceSettings = state.interfaceSettings;
    if (interfaceSettings !== null) {
        // Shell repaints St token surfaces on accent changes. The
        // adapter only restyles when token availability changes
        // the resolved appearance.
        connectSafe(interfaceSettings as SignalTarget, "changed::accent-color", (): void => {
            if (state.disposed) {
                return;
            }
            if (refreshStateAppearance(state)) {
                state.presentation?.restyleAppearance();
            }
        }, bag);
    }
}
