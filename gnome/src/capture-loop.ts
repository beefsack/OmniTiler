// The observe -> capture -> apply loop and its bind lifecycle:
// capture wake scheduling, inline command submission, the
// capture-pause lane, pager/toggle command resolution against the
// accepted bindings, per-capture live-index and window wiring,
// retained/creation lane bookkeeping, bindAndPump recovery, the
// capture round itself, and the invalid/structural fences that
// schedule it. Cut selection/reproof and admission recovery
// live in command-lane.ts; both sinks still enter the same
// bounded inline FIFO this module owns.

import GLib from "gi://GLib";
import { cancelOwnedFocusDeadline, finishOwnedFocusApply, noteOwnedFocusLateReadiness, ownedFocusDeadlineDisposition, ownedFocusMemberWaiting, retireOwnedFocusDeadline } from "./owned-focus-deadline";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import { MAX_INLINE_COMMANDS, cmdToggleActiveWorkspaceTiling, cmdToggleWorkspaceTiling, compareU64, type WorldCommand, type WorldCreationAttempt, type WorldInlineCommandEntry, type WorldReply } from "../../ts/world-client/src/index";
import { resolveSettingsAppInfo } from "../settings-launcher.js";
import type { AppMenuHostState } from "./app-menu";
import { buildReport, primaryOutputId, type BuildReportExtras, type RetainedAttempts } from "./report";
import { appIdFor, effectiveStickyOf, provedMonitorCount, provenExcludedWindow, stableSequenceId, windowLivenessOk, windowMatchesScope, windowTypeFor, workspaceLivenessOk, type ObservedWindowFact, type ObserveSnapshot } from "./observe";
import { applyWorldReply, type ApplyHost, type DeferredCreationAttempt } from "./apply";
import type { ApplyOutcome } from "./apply-lane-types";
import { applyHost, liveStaticProof, shellHost } from "./shell-host";
import { logInlineCommandFailures } from "./log";
import { GNOME_SHORTCUT_TOKENS } from "./shortcuts";
import { boundLogicalWorkspaceId, isProvedStaticSecondaryRow, publishWorkspaceBindings, workspaceBindingKey } from "./workspace-bindings";
import { compatChangeWindowWorkspace, compatFindRootAncestor, compatForeachTransient, listWorkspaces, scheduleBeforeRedraw } from "./compat";
import {
    MAX_BIND_ATTEMPTS,
    MAX_CAPTURE_ROUNDS,
    MAX_RETAINED_PER_LANE,
    advanceCounter,
    advanceFocusBreak,
    clearRetained,
    constNumber,
    gnomeCapabilities,
    type OwnedCarryRecord,
    gnomeIdentity,
    ownedIntentReady,
    readLiveFocusStamp,
    readGnomeSettingsSnapshot,
    readWorkspaceDefaultTiled,
    readWorkspaceGates,
    updateFullscreenSuspension,
    type GnomeSettingsSnapshot,
    type RuntimeState,
} from "./runtime-state";
import {
    classifyCommandOutcome,
    dropCommandCut,
    isImplicitSubjectCommand,
    markDrainCommitted,
    markDrainOwed,
    prepareCommandRound,
    scheduleDefinitiveRetry,
    settleCommandCut,
} from "./command-lane";
import { captureSettledObservation, holdCaptureForShowSettle, noteShowSettlePending, noteShowSettleTransition, pruneClosedShowSettleWindows, type ShowSettleRelease } from "./show-settle";
import { beginRecoveryDisplayConfig, displayConfigTopologySignature } from "./display-config";
import type { GnomeCaptureClientOutcome, GnomeWorldClient } from "./world-client";
import type { PendingGestureIngress } from "./input";
import type { PagerWorkspaceSelectionEntry } from "./pager";

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

// The single capture-wake path shared by tracker wakes (gesture
// rows, FFC crossings) and explicit command submission: one
// coalesced GLib idle (priority DEFAULT, one-shot, return false).
// No timeout source exists anywhere in this lane, so idle hosts
// perform zero stage motion and zero writes.
export function scheduleCaptureWake(state: RuntimeState): void {
    if (state.disposed || state.sleeping || state.captureWakeId !== null) {
        return;
    }
    try {
        const priority = constNumber(GLib.PRIORITY_DEFAULT, 0);
        const id = GLib.idle_add(priority, (): boolean => {
            state.captureWakeId = null;
            if (!state.disposed) {
                void runCapture(state);
            }
            return false;
        });
        if (typeof id === "number" && Number.isSafeInteger(id)) {
            state.captureWakeId = id;
            return;
        }
    } catch (error) {
        void error;
    }
    void runCapture(state);
}

function removeGlueSource(id: number | null): void {
    if (id === null) {
        return;
    }
    try {
        GLib.source_remove(id);
    } catch (error) {
        void error;
    }
}

export function cancelCaptureWake(state: RuntimeState): void {
    const wakeId = state.captureWakeId;
    state.captureWakeId = null;
    removeGlueSource(wakeId);
    // The delayed wait rearm rides the same cancellation: it is a
    // same-generation chain only, so disposal, sleep, and every
    // authority retirement (all of which cancel the capture wake)
    // drop it before it can fire into a dead generation.
    const rearmId = state.waitRearmId;
    state.waitRearmId = null;
    removeGlueSource(rearmId);
    // The held-resize wake is a same-generation chain too: disposal,
    // sleep, and every authority retirement drop it before it can
    // fire into a dead generation. The owed flag is cleared by
    // clearRetained (and here, so a bare cancel never strands it).
    const heldWakeId = state.waylandWakeId;
    state.waylandWakeId = null;
    state.waylandWakeOwed = false;
    removeGlueSource(heldWakeId);
}

// True while any live window is fullscreen, read fresh from the
// live index (KDE anyFullscreenLive precedent): no wake is armed
// or dispatched while fullscreen play owns the desktop. An
// unreadable read never proves fullscreen, so it cannot suppress
// the wake forever; the frame fence in apply still vetoes writes.
function anyWindowFullscreen(state: RuntimeState): boolean {
    try {
        for (const win of state.liveIndex.values()) {
            let live: boolean | null = null;
            try {
                const value: unknown = win.is_fullscreen();
                live = value === true ? true : value === false ? false : null;
            } catch (error) {
                void error;
                live = null;
            }
            if (live === true) {
                return true;
            }
        }
    } catch (error) {
        void error;
    }
    return false;
}

function hasUnspentHeldEntry(state: RuntimeState): boolean {
    for (const entry of state.pendingWaylandResizes.values()) {
        if (entry.wakeSpent !== true) {
            return true;
        }
    }
    return false;
}

// One delayed rearm after a failed WaitWorldWake on the same bound
// generation (KDE world-wait-wake host-deadline precedent): a
// single GLib timeout, never desktop idle polling and never a hot
// loop. The delay only has to outlive a transient transport hiccup
// so a CLI wake still lands shortly on an otherwise idle shell;
// the callback re-checks the bound generation before parking, and
// successful lease/wake waits never arm it (they re-park
// immediately on the normal wait path).
const WAIT_REARM_DELAY_MS = 1000;

function scheduleWaitRearm(state: RuntimeState): void {
    if (state.waitRearmId !== null || state.waitParked || state.disposed || state.sleeping
        || recoveryDisplayBlocked(state)) {
        return;
    }
    const generation = state.settingsGeneration;
    try {
        const priority = constNumber(GLib.PRIORITY_DEFAULT, 0);
        const id = GLib.timeout_add(priority, WAIT_REARM_DELAY_MS, (): boolean => {
            if (state.waitRearmId !== null) {
                state.waitRearmId = null;
            }
            if (state.disposed || state.sleeping || recoveryDisplayBlocked(state)
                || generation !== state.settingsGeneration) {
                return false;
            }
            const client = state.client;
            if (client === null || !client.bound || resumeProofUnsettled(state)
                || state.settingsAcceptedGeneration !== state.settingsGeneration) {
                return false;
            }
            void parkWaitWake(state);
            return false;
        });
        if (typeof id === "number" && Number.isSafeInteger(id)) {
            state.waitRearmId = id;
        }
    } catch (error) {
        void error;
    }
}

// One bounded wake after the 500 ms unchanged-size hold (KDE
// armFenceRetry precedent, 620 ms): Mutter emits no signal when a
// Wayland client keeps its old size - "size-changed" fires only on
// an actual geometry change (META_MOVE_RESIZE_RESULT_RESIZED in
// meta_window_move_resize_internal) - so on an idle desktop nothing
// would ever re-drive the held entry and the refusal is never
// learned. At most one wake fires per held entry (wakeSpent), an
// idle desktop with no held entry arms and dispatches nothing, and
// no wake is armed or dispatched while any window is fullscreen.
// A wake whose dispatch meets an in-flight capture is owed and
// re-driven post-apply, never lost. Settled entries retire the
// wake: the callback re-checks the map before dispatching.
const WAYLAND_WAKE_DELAY_MS = 620;

export function armWaylandWake(state: RuntimeState): void {
    if (state.pendingWaylandResizes.size === 0) {
        state.waylandWakeOwed = false;
        return;
    }
    if (state.waylandWakeOwed && !anyWindowFullscreen(state)) {
        state.waylandWakeOwed = false;
        // The in-flight flight has committed by the time apply or
        // the runCapture finally lane re-enters here, so the idle
        // wake starts a fresh run. While fullscreen live the owed
        // flag is kept, never dispatched.
        scheduleCaptureWake(state);
        return;
    }
    if (state.waylandWakeId !== null || !hasUnspentHeldEntry(state) || anyWindowFullscreen(state)
        || state.disposed || state.sleeping || recoveryDisplayBlocked(state)) {
        return;
    }
    const generation = state.settingsGeneration;
    // The shared timer spends only the entry objects present when
    // it was armed. An entry added later (younger, still inside
    // its 500 ms grace when this timer fires) keeps its own wake:
    // the callback re-arms for it instead of spending it early.
    // Keyed by identity, not window id: a same-window replacement
    // entry (republished at a new target, the old pruned) is a
    // different object still inside its own grace.
    const armedEntries = new Set<object>();
    for (const entry of state.pendingWaylandResizes.values()) {
        if (entry.wakeSpent !== true) {
            armedEntries.add(entry);
        }
    }
    try {
        const priority = constNumber(GLib.PRIORITY_DEFAULT, 0);
        const id = GLib.timeout_add(priority, WAYLAND_WAKE_DELAY_MS, (): boolean => {
            if (state.waylandWakeId !== null) {
                state.waylandWakeId = null;
            }
            if (state.disposed || state.sleeping || recoveryDisplayBlocked(state)
                || generation !== state.settingsGeneration
                || state.pendingWaylandResizes.size === 0 || anyWindowFullscreen(state)
                || !hasUnspentHeldEntry(state)) {
                // Dropped unspent: a later apply re-arms once no
                // fullscreen window is live.
                return false;
            }
            // Spend only the entries this timer was armed for. A
            // younger entry added after arming stays unspent and
            // gets its own wake below - spending it here would
            // use up its one wake while it is still held, so it
            // would never be learned.
            let spentAny = false;
            for (const entry of state.pendingWaylandResizes.values()) {
                if (entry.wakeSpent !== true && armedEntries.has(entry)) {
                    entry.wakeSpent = true;
                    spentAny = true;
                }
            }
            if (!spentAny) {
                // Every unspent entry is still inside its grace:
                // re-arm for the youngest instead of losing it.
                armWaylandWake(state);
                return false;
            }
            if (state.captureInFlight) {
                state.waylandWakeOwed = true;
                return false;
            }
            scheduleCaptureWake(state);
            return false;
        });
        if (typeof id === "number" && Number.isSafeInteger(id)) {
            state.waylandWakeId = id;
        }
    } catch (error) {
        void error;
    }
}

// Explicit shortcut submission: FIFO into the bounded inline
// queue, woken onto the next capture in press order. Refusal
// (disposed, queue at the shared inline cap) is reported to the
// binder, which fails the press closed through onFailed. The
// callback-entry stamp (binder presses only) rides beside the
// command, never on the wire.
// Shared inline-intake admission: "saturated" means every
// other gate passes and only the queue cap refuses (section 6
// activation arms its no-answer fallback for that case only).
export type InlineAdmission = "admitted" | "saturated" | "refused";

export function inlineAdmission(state: RuntimeState): InlineAdmission {
    // Unverified until the GN5 proof commits: a press landing
    // while awaiting proof fails closed here and never queues
    // into the proof (or a later) capture. Sleeping and
    // DisplayConfig-pending recovery fence commands the same way:
    // nothing queues into a dead generation or across a wake.
    if (state.disposed || state.sleeping || recoveryDisplayBlocked(state) || hotplugGateBlocked(state)
        || resumeProofUnsettled(state)) {
        return "refused";
    }
    return state.commandQueue.length >= MAX_INLINE_COMMANDS ? "saturated" : "admitted";
}

// The only action names an admission line may ever print: the
// binder's trusted shortcut catalog plus the closed non-shortcut
// submission names. Anything else - including id-bearing
// submission tokens - reduces to "unknown", never echoed.
const KNOWN_INLINE_ACTIONS: ReadonlySet<string> = new Set([
    ...GNOME_SHORTCUT_TOKENS,
    "pager",
    "app-menu",
    "hidden-activation",
]);

function closedInlineAction(token: string): string {
    // Fixed producer tokens name a source, not an action: print
    // the logical action they submit instead.
    if (token.startsWith("hidden-activation:")) {
        return "hidden-activation-focus";
    }
    switch (token) {
        case "pager":
            return "select-workspace";
        case "app-menu":
            return "toggle-workspace-tiling";
        default:
            return KNOWN_INLINE_ACTIONS.has(token) ? token : "unknown";
    }
}

export function submitInlineCommand(
    state: RuntimeState,
    command: WorldInlineCommandEntry,
    token: string,
    stamp?: { readonly focusId: string | null; readonly known: boolean; readonly epoch: number } | null,
): boolean {
    if (inlineAdmission(state) !== "admitted") {
        try {
            state.log.warn(`event=shortcut-submission-refused action=${closedInlineAction(token)}`);
        } catch (error) {
            void error;
        }
        return false;
    }
    state.commandQueue.push({
        command,
        stamp: stamp ?? null,
        implicit: isImplicitSubjectCommand(command),
        token,
    });
    // Wake first, then the observational line: local queueing is
    // dispatch, never broker/core acceptance or completion, and a
    // throwing logger must not skip the wake.
    scheduleCaptureWake(state);
    try {
        state.log.info(`event=command-queued action=${closedInlineAction(token)}`);
    } catch (error) {
        void error;
    }
    return true;
}




// The client can learn the proof's broker outcome before the capture
// fence discards its reply. Keep local authority held until a current
// capture settles the producer's roster latch.
function resumeProofUnsettled(state: RuntimeState): boolean {
    return state.client?.awaitingProof === true || state.resumeRoster !== null;
}

// Effective binder pause combines the broker-proved lease with the
// local binding, proof and recovery gates. Recompute on lease delivery
// and binding changes without losing the last known lease proof.
export function applyCapturePauseLane(state: RuntimeState): void {
    // Awaiting the GN5 first-capture proof pauses the lane too:
    // shortcuts stay dead from resume adoption until the proof
    // capture commits, whatever the lease proof says.
    const paused = state.brokerCapturePaused || state.settingsAcceptedGeneration !== state.settingsGeneration
        || resumeProofUnsettled(state) || state.sleeping || recoveryDisplayBlocked(state) || hotplugGateBlocked(state);
    // The lane gates shortcut capture only; it does not drop world
    // authority. In particular a broker-only pause/unpause retains
    // the last accepted workspace mapping: unpause schedules no
    // capture, so clearing here would leave the tiling toggle dead
    // until an unrelated desktop event. Session loss clears the
    // mapping in clearRetained, and the resolver's generation
    // stamp/settings checks still fail closed across generations.
    try {
        state.shortcutBinder?.setCapturePaused(paused);
    } catch (error) {
        void error;
    }
    // Status and current-tiling rows read this lane directly: a
    // lease transition (or the pause that accompanies a
    // generation change) re-renders the menu in place. The pager
    // no-ops when the recomputed fingerprint is unchanged.
    try {
        state.menuRefresh?.();
    } catch (error) {
        void error;
    }
}

export function setCapturePausedLane(state: RuntimeState, brokerPaused: boolean): void {
    state.brokerCapturePaused = brokerPaused;
    applyCapturePauseLane(state);
}

// True while a disruptive-edge recovery still owes a positive
// current DisplayConfig: pending or failed results must never
// bind, capture, wait or carry commands via the old roster.
export function recoveryDisplayBlocked(state: RuntimeState): boolean {
    return state.awaitingRecoveryDisplayConfig && state.displayConfig.kind !== "ready";
}

// A held DisplayConfig is fresh enough to act on for a hotplug
// gate only when it positively proves the current monitor roster.
// Rows are physical connectors while the proved count is
// logical monitors, so the comparison is over distinct live
// monitor indexes: ready, a proved count above zero, and the
// distinct non-null row indexes covering exactly that count.
// Mirrored connectors collapse onto one index, disabled
// connectors carry no index and never count, and anything
// less (pending, unavailable, zero displays, an unmatched or
// short roster) withholds.
export function displayConfigFresh(state: RuntimeState): boolean {
    if (state.displayConfig.kind !== "ready") {
        return false;
    }
    const proved = provedMonitorCount(global.display);
    if (proved === null || proved <= 0) {
        return false;
    }
    const distinct = new Set<number>();
    for (const row of state.displayConfig.rows) {
        if (row.monitorIndex !== null) {
            distinct.add(row.monitorIndex);
        }
    }
    return distinct.size === proved;
}

// Before expiry, only a fresh DisplayConfig lets capture run under
// the gate. A successful fresh capture clears both deadlines.
// After expiry, noteInvalid ends the gate on a ready DisplayConfig.
export function hotplugGateBlocked(state: RuntimeState): boolean {
    return state.hotplugPaused && !displayConfigFresh(state);
}

// A gate edge also fences the flight after the pause has lifted.
function hotplugFenced(state: RuntimeState, hotplugEpoch: number): boolean {
    return hotplugGateBlocked(state) || state.hotplugEpoch !== hotplugEpoch;
}

// One-shot grace period for proving the roster: the same 5 s
// as the independent visibility release deadline, comfortably
// past the 2 s DisplayConfig D-Bus timeout.
const HOTPLUG_GATE_TIMEOUT_MS = 5000;

// A running gate owns its timer even across unrelated retirements.
export function clearHotplugGate(state: RuntimeState): void {
    state.hotplugPaused = false;
    const id = state.hotplugGateTimerId;
    state.hotplugGateTimerId = null;
    removeGlueSource(id);
}

// Returns false only when an arm was attempted and failed: the
// caller then spends the grace period immediately.
function armHotplugGateTimer(state: RuntimeState): boolean {
    if (state.hotplugGateTimerId !== null) {
        return true;
    }
    try {
        const priority = constNumber(GLib.PRIORITY_DEFAULT, 0);
        const id = GLib.timeout_add(priority, HOTPLUG_GATE_TIMEOUT_MS, (): boolean => {
            state.hotplugGateTimerId = null;
            expireHotplugGate(state);
            return false;
        });
        if (typeof id === "number" && Number.isSafeInteger(id) && id !== 0) {
            state.hotplugGateTimerId = id;
            return true;
        }
    } catch (error) {
        void error;
    }
    return false;
}

// Fence in-flight replies at expiry, even when the config is fresh.
// A spent gate with no ready config stays closed without another timer.
function expireHotplugGate(state: RuntimeState): void {
    if (state.disposed || state.sleeping || !state.hotplugPaused) {
        return;
    }
    state.hotplugEpoch += 1;
    noteInvalid(state);
}

// Shared monitors-changed gate (both modes; section 7 for owned):
// fence in-flight and queued work, hide stale presentation, and
// wait for a fresh DisplayConfig instead of retiring the session
// at once. The session, retained attempts, bindings and intent
// all stand; capture resumes in place when a capture succeeds
// in the new epoch. Every signal bumps the epoch (fencing any
// capture begun before it, in flight included) and re-fetches
// the config; the visibility deadline and the gate timer arm on
// the first signal only and are never re-armed by a repeat, so
// a flapping display cannot hold windows past one deadline
// from the first signal.
export function pauseHotplug(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    if (state.sleeping) {
        // Latched, not dropped: the wake replays this through
        // the gate below (native mode) once awake, so a roster
        // change during sleep fences queued/in-flight work
        // exactly like an awake signal instead of vanishing
        // into the sleeping guard.
        state.monitorsChangedWhileAsleep = true;
        return;
    }
    state.hotplugEpoch += 1;
    const alreadyPaused = state.hotplugPaused;
    state.hotplugPaused = true;
    beginRecoveryDisplayConfig(state);
    let gateArmFailed = false;
    if (!alreadyPaused) {
        // Never extend a deadline an earlier fence already
        // armed: the 5 s bound runs from the first fence that
        // hid the windows, whoever started it.
        if (state.visibility?.hasPendingReleaseDeadline() !== true) {
            try {
                state.visibility?.armReleaseDeadline();
            } catch (error) {
                void error;
            }
        }
        gateArmFailed = !armHotplugGateTimer(state);
        try {
            state.presentation?.invalidate();
        } catch (error) {
            void error;
        }
    }
    cancelOwnedPhase2(state);
    cancelOwnedFocusDeadline(state);
    advanceFocusBreak(state);
    cancelCaptureWake(state);
    const watermark = advanceCounter(state, "invalid");
    try {
        state.client?.noteNativeInvalid(watermark);
    } catch (error) {
        void error;
    }
    if (state.commandCut !== null) {
        try {
            dropCommandCut(state, state.commandCut.entries, "monitors-changed");
        } catch (error) {
            void error;
        }
    }
    if (state.commandQueue.length > 0) {
        state.log.warn(`event=inline-batch-dropped count=${state.commandQueue.length} reason=monitors-changed`);
    }
    state.commandQueue = [];
    state.capturePending = false;
    applyCapturePauseLane(state);
    // Treat an arm failure as expiry, with no new deadline.
    if (gateArmFailed) {
        expireHotplugGate(state);
    }
}

// The synchronous local fence for a lost/dead generation: parked
// waits stand down, retained lanes and queued commands are
// discarded, overlays strict-hide via clearRetained, the owned
// shortcut lane is released through the fail-closed pause, and
// lease proof is dropped. Shared by session loss (extension
// onSessionLost) and every disruptive-edge retirement below.
// Section 7 reason classes at the fence. Everything arriving
// through onSessionLost releases immediately at the fence:
// session/broker loss, invalid-settings gates, generation
// mismatches, and failed resume proofs. Only rebinds the
// extension starts itself (retireAuthority edges below and the
// binder's own rebind reset) stay hidden while rebinding, under
// the visibility module's 5 s release deadline. Unknown reasons
// release immediately: showing now is the safe side.
const VISIBILITY_REBIND_DEADLINE_REASONS: Record<string, true> = {
    "rebind": true,
    "resume-proof-retired": true,
    "inline-admission-ambiguous": true,
    "monitors-changed": true,
};

export function fenceLocalAuthority(state: RuntimeState, reason = "session-lost"): void {
    // The hotplug pause is NOT cleared here: it lifts only on a
    // successful fresh capture in its epoch (the cancel point),
    // sleep, teardown, or a ready config at or after expiry, so a
    // rebind-class fence landing under the pause (settings
    // mismatch, proof retirement) drops neither pause nor timer.
    // While the config is pending/unavailable the recovery gate
    // blocks capture regardless; once fresh, the rebind's first
    // ok capture clears the pause through the cancel point.
    state.waitEpoch += 1;
    state.waitParked = false;
    // The delayed wait rearm belongs to the dead generation:
    // remove it synchronously so no stale callback can fire into
    // the replacement (the generation re-check is the second fence).
    const rearmId = state.waitRearmId;
    state.waitRearmId = null;
    removeGlueSource(rearmId);
    const heldWakeId = state.waylandWakeId;
    state.waylandWakeId = null;
    removeGlueSource(heldWakeId);
    // A lost bound owner invalidates the granted resume roster
    // with everything else lifetime-bound.
    state.resumeRoster = null;
    clearRetained(state);
    state.focusFollowsCursorAccepted = null;
    try {
        state.inputTracker?.setFocusFollowsCursor(false);
    } catch (error) {
        void error;
    }
    setCapturePausedLane(state, true);
    // Visibility release rides the same fence (section 7):
    // session-lane reasons show the ledger now; extension-started
    // rebind reasons arm the bounded deadline instead. Disarmed
    // with an empty ledger both return before any window is
    // listed, so native mode is untouched.
    try {
        if (VISIBILITY_REBIND_DEADLINE_REASONS[reason] === true) {
            // Never extend a pending deadline: a second fence
            // (e.g. a rebind under an owned hotplug pause)
            // keeps the first fence's 5 s bound.
            if (state.visibility?.hasPendingReleaseDeadline() !== true) {
                state.visibility?.armReleaseDeadline();
            }
        } else {
            state.visibility?.releaseAll(reason);
        }
    } catch (error) {
        void error;
    }
}

// Synchronous retirement of old-generation authority on a
// confirmed disruptive edge (owned-mode sleep, a dead resume
// proof, or short-roster hotplug expiry): the capture wake and any
// pending round are cancelled, the client session is reset
// (which cancels in-flight captures/waits/settings/handshakes
// and fences their replies by epoch, and fires the shared
// session-lost local fence), local old-generation facts are
// discarded, and the settings generation advances so no stale
// acceptance can publish. With `awaitFreshDisplayConfig` the
// held DisplayConfig is also discarded (in-flight fetch
// cancelled, kind back to pending): recovery may only proceed
// on a fresh positive fetch. The next successful bind is owed
// as an explicit fresh handshake, never a resume replay.
// Never requests a bind itself: while sleeping nothing may
// bind, and the DisplayConfig finish (or wake) re-arms through
// noteInvalid with the existing bounded retry budget.
export function retireAuthority(
    state: RuntimeState,
    reason: string,
    opts?: { readonly awaitFreshDisplayConfig?: boolean },
): void {
    // The pause and timer survive generic retirement so the gate
    // keeps its original deadline. Sleep, accepted capture,
    // ready config at or after expiry, and teardown clear it.
    cancelCaptureWake(state);
    state.capturePending = false;
    advanceFocusBreak(state);
    state.structuralCounter += 1;
    state.resumeRoster = null;
    state.sleepTopologySignature = null;
    state.freshHandshakeRequired = true;
    if (opts?.awaitFreshDisplayConfig === true) {
        state.displayConfigEpoch += 1;
        try {
            state.displayConfigCancellable?.cancel();
        } catch (error) {
            void error;
        }
        state.displayConfigCancellable = null;
        state.displayConfig = { kind: "pending" };
        state.awaitingRecoveryDisplayConfig = true;
    }
    try {
        state.client?.reset(reason);
    } catch (error) {
        void error;
    }
    // reset() fires the session-lost fence only when a session
    // was bound; an unbound retirement still owes the same local
    // discard, synchronously.
    fenceLocalAuthority(state, reason);
    state.settingsGeneration += 1;
    applyCapturePauseLane(state);
}

// Synchronous sleep fence for NATIVE mode: the binding (client
// session, settings generation, accepted bindings and retained
// attempts) stands across the sleep edge, so the wake captures
// the same generation once a fresh DisplayConfig proves the
// roster. What retires here is only motion: the sleep epoch
// bumps (every in-flight bind/settings/capture holding the old
// value drops its answer), parked waits stand down, queued
// commands and any command cut are dropped, the gesture inbox
// resets, the native-invalid watermark advances past every
// pre-sleep flight, and the shortcut lane pauses. Nothing
// binds, captures, waits or writes while sleeping (the
// sleeping guards), and the wake re-derives all of it from the
// fresh capture. Owned mode never takes this path: its sleep
// edges retire authority through retireAuthority as before.
export function fenceForSleep(
    state: RuntimeState,
    opts?: { readonly preserveTopologyBaseline?: boolean },
): void {
    state.sleepEpoch += 1;
    // Latch the topology baseline at the first fence of the
    // episode: the wake fetch must echo it or the monitors gate
    // replays, signal or no signal. Held ready rows win;
    // pending rows (a pre-sleep recovery fetch already discarded
    // them) fall back to the last ready signature. Every
    // non-preserve fence re-latches (a prior episode's
    // unconsumed baseline never leaks forward); the wake
    // re-fence passes preserveTopologyBaseline so the latched
    // start baseline survives verbatim to the comparison.
    if (opts?.preserveTopologyBaseline !== true) {
        state.sleepTopologySignature = state.displayConfig.kind === "ready"
            ? displayConfigTopologySignature(state.displayConfig.rows)
            : state.lastReadyTopologySignature;
    }
    cancelCaptureWake(state);
    state.capturePending = false;
    advanceFocusBreak(state);
    state.structuralCounter += 1;
    state.waitEpoch += 1;
    state.waitParked = false;
    const rearmId = state.waitRearmId;
    state.waitRearmId = null;
    removeGlueSource(rearmId);
    const heldWakeId = state.waylandWakeId;
    state.waylandWakeId = null;
    removeGlueSource(heldWakeId);
    if (state.commandCut !== null) {
        try {
            dropCommandCut(state, state.commandCut.entries, "prepare-for-sleep");
        } catch (error) {
            void error;
        }
    }
    if (state.commandQueue.length > 0) {
        state.log.warn(`event=inline-batch-dropped count=${state.commandQueue.length} reason=prepare-for-sleep`);
    }
    state.commandQueue = [];
    try {
        state.inputTracker?.reset();
    } catch (error) {
        void error;
    }
    state.gestureOverflowLogged = false;
    const watermark = advanceCounter(state, "invalid");
    try {
        state.client?.noteNativeInvalid(watermark);
    } catch (error) {
        void error;
    }
    try {
        state.presentation?.invalidate();
    } catch (error) {
        void error;
    }
    applyCapturePauseLane(state);
}

// Pager activation sink: re-prove the captured proof (never
// retarget it), then enter the same bounded FIFO shortcuts use.
// Dead generation, unaccepted settings, an unbound capture lane,
// or a binding that no longer proves the exact captured (out,
// logical id) refuses fail-closed with nothing queued. The
// capture-pause lease gates shortcut capture only, so it does
// not gate pager clicks on the already-mounted panel surface.
export function submitPagerWorkspaceSelection(state: RuntimeState, entry: PagerWorkspaceSelectionEntry): boolean {
    try {
        if (state.disposed
            || state.client === null || !state.client.bound || resumeProofUnsettled(state)
            || state.workspaceBindingsGeneration !== state.settingsGeneration
            || state.settingsAcceptedGeneration !== state.settingsGeneration) {
            return false;
        }
        // The typed entry already carries exactly a
        // select-workspace command with a workspace-target proof;
        // the remaining runtime checks are authority, not shape:
        // the proof must name the command's own target, and the
        // accepted bindings must still prove that exact identity.
        const target = entry.rendererInput.target;
        if (target.out !== entry.out || target.ws !== entry.ws) {
            return false;
        }
        if (boundLogicalWorkspaceId(state, entry.out, entry.ws) !== entry.ws
            && !isProvedStaticSecondaryRow(state, entry.out, entry.ws, liveStaticProof(state))) {
            return false;
        }
        return submitInlineCommand(state, entry, "pager", null);
    } catch (error) {
        void error;
        return false;
    }
}

// The app menu uses bound, accepted settings and bindings even during
// a broker-only shortcut pause.
function toggleWorkspaceTilingGatesOk(state: RuntimeState, forMenu: boolean): boolean {
    return !(state.disposed
        || state.workspaceBindingsGeneration !== state.settingsGeneration
        || state.settingsAcceptedGeneration !== state.settingsGeneration
        || state.client === null || !state.client.bound
        || (!forMenu && state.shortcutBinder?.isPaused === true));
}

// Explicit target: the focused window's live membership, or the proved
// primary view for the app menu when nothing is focused. Join the native
// read to the accepted core binding, or use that output's accepted logical
// view in owned mode. The unfocused shortcut instead lets core resolve it.
export function resolveToggleWorkspaceTilingTarget(
    state: RuntimeState,
    opts?: { readonly forMenu?: boolean },
): { readonly out: string; readonly scope: string } | null {
    try {
        if (!toggleWorkspaceTilingGatesOk(state, opts?.forMenu === true)) {
            return null;
        }
        const logicalOf = (out: string, native: string): string | null => {
            const logical = state.workspaceBindings.get(workspaceBindingKey(out, native));
            return logical === undefined || logical === "" ? null : logical;
        };
        const logicalViewOf = (out: string): string | null => {
            const view = state.workspaceViews.get(out);
            if (view === undefined || view === "") {
                return null;
            }
            return state.workspaceRowIdentities.has(workspaceBindingKey(out, view)) ? view : null;
        };
        const host = applyHost(state);
        const focus = global.display.get_focus_window();
        if (focus !== null && focus !== undefined) {
            if (!windowLivenessOk(focus)) {
                return null;
            }
            if (state.scope.length > 0 && !windowMatchesScope(focus, state.scope)) {
                return null;
            }
            const membership = host.readLiveMembership(focus);
            if (membership === null) {
                return null;
            }
            if (state.ownedMode === true) {
                const scope = logicalViewOf(membership.out);
                return scope === null ? null : { out: membership.out, scope };
            }
            const scope = logicalOf(membership.out, membership.ws);
            return scope === null ? null : { out: membership.out, scope };
        }
        const view = host.readLiveView();
        if (view === null) {
            return null;
        }
        if (state.ownedMode === true) {
            // Only the proved primary output rides from the native
            // read; its native workspace never implies the logical
            // view changed, so the scope is the retained accepted
            // view for that output.
            const scope = logicalViewOf(view.out);
            return scope === null ? null : { out: view.out, scope };
        }
        const scope = logicalOf(view.out, view.ws);
        return scope === null ? null : { out: view.out, scope };
    } catch (error) {
        void error;
        return null;
    }
}

// Shortcut press-time command for toggle-workspace-tiling. A focused
// press stays explicit through the target resolver above. Only a
// positively readable no-window press (the focus read returned null
// without throwing, and the live display view still reads) rides the
// implicit arm: neither leg is named, and the core resolves the
// active output and its genuinely shown workspace at execution. The
// readiness/pause gates are the resolver's own, unchanged; a menu
// press never uses this lane (submitMenuToggleWorkspaceTiling stays
// explicit).
export function resolveToggleWorkspaceTilingShortcutCommand(state: RuntimeState): WorldCommand | null {
    try {
        if (!toggleWorkspaceTilingGatesOk(state, false)) {
            return null;
        }
        const focus = global.display.get_focus_window();
        if (focus !== null && focus !== undefined) {
            const target = resolveToggleWorkspaceTilingTarget(state);
            return target === null ? null : cmdToggleWorkspaceTiling(target.out, target.scope);
        }
        if (focus !== null) {
            return null;
        }
        if (applyHost(state).readLiveView() === null) {
            return null;
        }
        return cmdToggleActiveWorkspaceTiling();
    } catch (error) {
        void error;
        return null;
    }
}

// Like the shortcut, this uses the workspace proven current at press time.
export function submitMenuToggleWorkspaceTiling(state: RuntimeState): boolean {
    try {
        const target = resolveToggleWorkspaceTilingTarget(state, { forMenu: true });
        if (target === null) {
            state.log.warn("event=app-menu-toggle-refused");
            return false;
        }
        return submitInlineCommand(state, cmdToggleWorkspaceTiling(target.out, target.scope), "app-menu");
    } catch (error) {
        void error;
        return false;
    }
}

const APP_MENU_CONFLICT_LABEL = "Conflicting GNOME settings...";
const APP_MENU_STATUS_RUNNING = "Status: Running";
const APP_MENU_STATUS_PAUSED = "Status: Paused";

// Host facts behind the shared app-menu rows, read fresh at every
// pager render (and every menu refresh). Nothing here is
// invented: the conflict row appears only when the binder records
// a conflicting or duplicate chord. A generic registration failure
// does not prove a conflict. The status line follows the bound client,
// accepted settings generation and binder pause lane. The current toggle
// follows the press-time resolver joined through the accepted
// reply modes, and the default follows the writable-gated
// GSettings tri-state. Unknowns stay null so their controls
// disable. GNOME never supports Quit (the desktop owns the
// extension lifecycle), so the row is omitted.
export function readGnomeAppMenuState(state: RuntimeState): AppMenuHostState {
    const unknown: AppMenuHostState = {
        conflictLabel: null,
        statusLabel: null,
        currentTiled: null,
        defaultTiled: null,
        settingsAvailable: false,
        quitSupported: false,
    };
    try {
        if (state.disposed) {
            return unknown;
        }
        let settingsAvailable = false;
        try {
            settingsAvailable = resolveSettingsAppInfo() !== null;
        } catch (error) {
            void error;
            settingsAvailable = false;
        }
        let conflictLabel: string | null = null;
        const binder = state.shortcutBinder;
        if (binder !== null) {
            try {
                const conflicted = binder.snapshotReport().entries.some((entry) =>
                    entry.status === "refused-conflict" || entry.status === "refused-duplicate");
                conflictLabel = conflicted ? APP_MENU_CONFLICT_LABEL : null;
            } catch (error) {
                void error;
                conflictLabel = null;
            }
        }
        const client = state.client;
        const captureReady = client !== null
            && client.bound === true
            && !resumeProofUnsettled(state)
            && state.settingsAcceptedGeneration === state.settingsGeneration;
        const statusLabel = !captureReady
            ? null
            : binder?.isPaused === true
                ? APP_MENU_STATUS_PAUSED
                : APP_MENU_STATUS_RUNNING;
        let currentTiled: boolean | null = null;
        if (captureReady && state.workspaceBindingsGeneration === state.settingsGeneration) {
            const target = resolveToggleWorkspaceTilingTarget(state, { forMenu: true });
            if (target !== null) {
                const mode = state.workspaceModes.get(workspaceBindingKey(target.out, target.scope));
                currentTiled = mode === "tiled" ? true : mode === "floating" ? false : null;
            }
        }
        return {
            conflictLabel,
            statusLabel,
            currentTiled,
            defaultTiled: readWorkspaceDefaultTiled(state),
            settingsAvailable,
            quitSupported: false,
        };
    } catch (error) {
        void error;
        return unknown;
    }
}

// One fresh indexed roster per capture: enumerate once, prove
// liveness, index by canonical id. Apply resolution is O(1) against
// this snapshot -- no retained object is ever touched before this
// proof, and no per-window roster rescans happen.
export function buildLiveIndex(state: RuntimeState): readonly WindowLike[] | null {
    state.liveIndex = new Map<string, WindowLike>();
    state.liveSet = new Set<WindowLike>();
    state.liveRosterIds = new Set<string>();
    let windows: WindowLike[];
    try {
        windows = global.display.list_all_windows();
    } catch (error) {
        void error;
        return null;
    }
    if (!Array.isArray(windows)) {
        return null;
    }
    for (const win of windows) {
        const id = stableSequenceId(win);
        if (id === null) {
            continue;
        }
        // Raw roster membership (before the actor-liveness filter) is
        // the absence witness: a roster-present window whose actor is
        // temporarily unreadable is retained, never positively closed.
        state.liveRosterIds.add(id);
        // Wire before the actor filter (raw roster only): a
        // roster-present window whose actor is unreadable can
        // never enter the index below, but its later close must
        // still be recorded for owners captured in this fresh
        // runtime. Wiring is not admission: index/set membership
        // stays behind windowLivenessOk, and the handlers only
        // fence/schedule (coalesced; a covering capture rebuilds
        // this index and still refuses admission, and observation
        // plus every write lane draw from the index, never the
        // wired-but-unindexed window), so its signals can neither
        // admit it nor self-perpetuate a capture.
        wireWindow(state, win);
        if (!windowLivenessOk(win)) {
            continue;
        }
        state.liveIndex.set(id, win);
        state.liveSet.add(win);
        // Refused-newcomer rejudge on the next capture
        // (section 5): a no-op map read for every window that
        // is not a refused held newcomer.
        try {
            state.visibility?.rejudgeHeld(win);
        } catch (error) { void error; }
    }
    return windows;
}

export type SignalTarget = {
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
};

export function connectSafe(
    target: SignalTarget | null,
    signal: string,
    callback: (...args: unknown[]) => void,
    bag: Array<() => void>,
): void {
    if (target === null || typeof target.connect !== "function") {
        return;
    }
    try {
        const id = target.connect(signal, callback as (...args: never[]) => void);
        if (typeof id !== "number" || !Number.isSafeInteger(id)) {
            return;
        }
        bag.push((): void => {
            try {
                target.disconnect(id);
            } catch (error) {
                void error;
            }
        });
    } catch (error) {
        void error;
    }
}

// Window signals that change focus/view/eligibility/scope under
// retained presentation: hide synchronously. Position/size are
// ordinary geometry (live anchor follows; no structural fence).
const STRUCTURAL_WINDOW_SIGNALS: Record<string, true> = {
    "workspace-changed": true,
    "notify::minimized": true,
    "notify::fullscreen": true,
    "notify::maximized-horizontally": true,
    "notify::maximized-vertically": true,
    "notify::above": true,
    "notify::window-type": true,
    "notify::wm-class": true,
};

// No consumer needs title invalidation; omitting notify::title protects the G3 idle wake budget (<= 2.0/s).
// "shown" is wired but gated in its handler: it fires for every
// window on a workspace switch, so only a window parked as a
// deferred-show candidate may spend the structural wake.
const WINDOW_SIGNALS: ReadonlyArray<string> = [
    "unmanaging",
    "unmanaged",
    "shown",
    "position-changed",
    "size-changed",
    "workspace-changed",
    "notify::minimized",
    "notify::fullscreen",
    "notify::maximized-horizontally",
    "notify::maximized-vertically",
    "notify::above",
    "notify::window-type",
    "notify::wm-class",
    // Section 6 activation (owned mode only; see wireWindow).
    "notify::user-time",
];

export function unwireWindow(state: RuntimeState, win: WindowLike): void {
    const disconnects = state.windowWiring.get(win);
    if (disconnects === undefined) {
        return;
    }
    state.windowWiring.delete(win);
    state.ownedWindowWiring.delete(win);
    for (const disconnect of [...disconnects].reverse()) {
        disconnect();
    }
}

export function wireWindow(state: RuntimeState, win: WindowLike): void {
    if (state.disposed) {
        return;
    }
    const owned = state.ownedMode === true;
    if (state.windowWiring.has(win)) {
        // A mode flip changes the subscription set (owned mode
        // adds notify::user-time): rewire a stale entry in place
        // instead of skipping it, so pre-existing windows gain
        // and lose the pick lane with the mode, never twice.
        if (state.ownedWindowWiring.has(win) === owned) {
            return;
        }
        unwireWindow(state, win);
    }
    const disconnects: Array<() => void> = [];
    state.windowWiring.set(win, disconnects);
    if (owned) {
        state.ownedWindowWiring.add(win);
    }
    for (const signal of WINDOW_SIGNALS) {
        // Native mode never subscribes activation user-time.
        if (signal === "notify::user-time" && !owned) {
            continue;
        }
        connectSafe(win, signal, (): void => {
            if (state.disposed) {
                return;
            }
            if (signal === "unmanaging") {
                // Mark-only and no capture here: the tracker still
                // owns the in-flight grab row built from this
                // signal, and grabbing the pending capture before
                // grab-op-end would ride the wrong row. Presentation
                // hides and fences structurally; joins refuse the
                // marked window from this instant. The terminal
                // grab-op-end / focus wake carries the capture.
                state.unmanagedWindows.add(win);
                // A held newcomer dying now: cancel its timer
                // and signals here so the 2 s deadline can
                // never uninhibit it; the ledger entry drops
                // on unmanaged via forgetWindow below.
                try {
                    state.visibility?.forgetHeld(win);
                } catch (error) { void error; }
                state.activation?.forgetWindow(win);
                if (state.grabWindow === win) {
                    state.grabUnmanaging = true;
                }
                try {
                    state.presentation?.invalidate();
                } catch (error) {
                    void error;
                }
                state.structuralCounter += 1;
                return;
            }
            if (signal === "unmanaged") {
                state.unmanagedWindows.add(win);
                const goneId = stableSequenceId(win);
                if (goneId !== null) {
                    state.unmanagedIds.add(goneId);
                    state.pendingWaylandResizes.delete(goneId);
                }
                // Section 7 window-closed row: drop the ledger
                // entry; nothing remains to release on a corpse.
                try {
                    state.visibility?.forgetWindow(win);
                } catch (error) {
                    void error;
                }
                state.activation?.forgetWindow(win);
                unwireWindow(state, win);
                structuralInvalid(state);
                return;
            }
            if (signal === "notify::user-time") {
                // Judge/defer only: no fence, no capture in
                // this turn (facts are pre-unminimise stale).
                state.activation?.noteUserTime(win);
                return;
            }
            if (signal === "position-changed" || signal === "size-changed") {
                // Grab evidence only: the tracker itself fences to
                // the grabbed window and coalesces the row. When
                // the row lane took it, its own wake carries the
                // capture; advancing the floor here too would stale
                // every covering flight a motion tick lands in.
                if (state.inputTracker?.noteWindowMoved(win) === true) {
                    return;
                }
            }
            if (signal === "shown") {
                // Release for a postponed first showing: the
                // window was captured raw-hidden as a deferred-
                // show candidate and parked, so nothing else
                // reliably wakes a capture when Mutter finally
                // shows it. A member blocking owned selection
                // focus can also wake; all other shows spend nothing.
                const shownId = stableSequenceId(win);
                const focusMember = shownId !== null && ownedFocusMemberWaiting(state, shownId);
                if (shownId !== null) {
                    noteOwnedFocusLateReadiness(state, shownId);
                    if (state.showSettleParked.has(shownId) || focusMember) {
                        structuralInvalid(state);
                    }
                }
                return;
            }
            if (signal === "workspace-changed" || signal === "notify::minimized") {
                noteShowSettleTransition(state, win);
            }
            if (signal === "notify::minimized") {
                try {
                    if (win.minimized === true && global.display.get_focus_window() === win) {
                        noteShowSettlePending(state, releaseShowSettleCapture);
                    }
                } catch (error) { void error; }
            }
            if (signal in STRUCTURAL_WINDOW_SIGNALS) {
                structuralInvalid(state);
                return;
            }
            noteInvalid(state);
        }, disconnects);
    }
}

function snapshotRetained(state: RuntimeState): RetainedAttempts {
    return {
        frames: [...state.retained.frames],
        members: [...state.retained.members],
        views: [...state.retained.views],
        states: [...state.retained.states],
        creations: [...state.retained.creations],
        focus: [...state.retained.focus],
    };
}

// Structural creation-lane state (RuntimeState satisfies it):
// exported so lane eviction (L2) is directly testable offline.
export interface CreationLaneState {
    retained: { creations: WorldCreationAttempt[] };
    creationSpent: Set<string>;
}

export function mergeCreationAttempt(state: CreationLaneState, row: WorldCreationAttempt): void {
    state.retained.creations = state.retained.creations.filter((r) => r.op !== row.op);
    state.retained.creations.push(row);
    state.creationSpent.add(row.op);
    while (state.retained.creations.length > MAX_RETAINED_PER_LANE) {
        // L2: the receipt lane stays bounded, but eviction never
        // retires the spent-op fence: the core never consumed the
        // evicted attempt, so it republishes the same desire op and
        // a retired fence would execute a second native creation.
        // The fence wedges until a proven end (the delivery
        // retirement gate below or generation rotation), never a retry.
        state.retained.creations.shift();
    }
}

// Complete creations whose same-turn post-call roster readback was
// unavailable against this capture's full roster (the primary row
// under primary-only, any row under the shared roster). Causality
// is lost across the turn, so the delta stays uncorrelated unless
// exactly one fresh id appears. L3: a fresh id claimed by more
// than one pending op attributes to none of them (fail closed, no
// fabricated causality); a single pending op keeps its receipt.
export interface PendingCreationState extends CreationLaneState {
    pendingCreations: DeferredCreationAttempt[];
}

export function completePendingCreations(state: PendingCreationState, snapshot: ObserveSnapshot, primaryIndex: unknown): void {
    if (state.pendingCreations.length === 0) {
        return;
    }
    const primaryOut = primaryOutputId(snapshot.outputs, primaryIndex);
    const row = snapshot.primaryOnly
        ? (primaryOut === undefined ? undefined : snapshot.native.find((n) => n.out === primaryOut))
        : snapshot.native[0];
    if (row === undefined) {
        return;
    }
    const after = [...row.order];
    const pending = state.pendingCreations;
    state.pendingCreations = [];
    const freshByOp = pending.map((deferred) => after.filter((id) => !deferred.before.includes(id)));
    const claims = new Map<string, number>();
    for (const fresh of freshByOp) {
        for (const id of fresh) {
            claims.set(id, (claims.get(id) ?? 0) + 1);
        }
    }
    for (let index = 0; index < pending.length; index += 1) {
        const deferred = pending[index] as DeferredCreationAttempt;
        const fresh = freshByOp[index] as string[];
        mergeCreationAttempt(state, {
            op: deferred.op,
            ws: deferred.ws,
            out: deferred.out,
            setter: deferred.setter,
            before: deferred.before,
            after,
            created: fresh.length === 1 && claims.get(fresh[0] as string) === 1 ? (fresh[0] as string) : null,
            attemptMs: deferred.attemptMs,
        });
    }
}

// A bound ready reply proves the broker incorporated the delivered
// attempt rows, so exactly those rows retire; rows appended during the
// flight (keyed replacements included) survive for redelivery. Stale
// replies also retire -- the source was admitted and consumed -- they
// are only barred from applying targets.

export function retireDelivered(state: RuntimeState, delivered: RetainedAttempts, reply: WorldReply, accepted: boolean): void {
    state.retained.frames = state.retained.frames.filter((row) => !delivered.frames.includes(row));
    state.retained.members = state.retained.members.filter((row) => !delivered.members.includes(row));
    state.retained.views = state.retained.views.filter((row) => !delivered.views.includes(row));
    state.retained.states = state.retained.states.filter((row) => !delivered.states.includes(row));
    state.retained.creations = state.retained.creations.filter((row) => !delivered.creations.includes(row));
    // Refused view attempts die on incorporation: the broker
    // settles a refused flight permanently, even when the attempt
    // was incorporated under a hidden scope (conformance-pinned);
    // a bound reply proves incorporation whether fresh or stale.
    // Clearing unproven alone can never re-enable a write: the
    // fence still retires only when every evidencing lane is
    // absent, and every dispatch lane draws from those lanes.
    // Threw outcome is unknown and stays retained core-side, so
    // threw spends get no death proof - only live arrival or
    // generation rotation ends them.
    for (const row of delivered.views) {
        if (row.disposition.kind === "called" && row.disposition.setter === "refused") {
            state.viewUnproven.delete(row.op);
        }
    }
    // Creation spends retire on proven ends only (KDE 51eb42db
    // parity): incorporation alone is not an end - the spend stays
    // while this reply still publishes the desire, a replacement
    // receipt still rides the retained lane, or a deferred receipt
    // is still pending, and a still-published desire can never
    // re-execute under this apply. Reply authority gates every
    // retirement: a held output row may hide its creations (the
    // style-held output's desires are filtered publish-side) or
    // suppress scopes (incomplete inventory), so absence in a
    // reply carrying any held output proves no desire end.
    // One scan, only when it can retire something: a clean
    // authoritative reply and a nonempty spent set. Accepted
    // replies retire every spend the lanes no longer evidence (a
    // spend delivered while its desire was still published has no
    // later row to retire it when the desire ends); stale replies
    // retire only spends whose rows this delivery incorporated,
    // exactly as the delivered-row lane retirement above.
    if (state.creationSpent.size > 0 && reply.outputs.length > 0 && reply.outputs.every((row) => row.hold === "")) {
        const desiredOps = new Set(reply.nativeCreations.map((desire) => desire.op));
        const pendingOps = new Set(state.pendingCreations.map((deferred) => deferred.op));
        const retainedOps = new Set(state.retained.creations.map((row) => row.op));
        const deliveredOps = accepted ? null : new Set(delivered.creations.map((row) => row.op));
        for (const op of state.creationSpent) {
            if (deliveredOps !== null && !deliveredOps.has(op)) {
                continue;
            }
            if (!desiredOps.has(op) && !pendingOps.has(op) && !retainedOps.has(op)) {
                state.creationSpent.delete(op);
            }
        }
    }
    state.retained.focus = state.retained.focus.filter((row) => !delivered.focus.includes(row));
}

function mergeRetained(state: RuntimeState, outcome: ReturnType<typeof applyWorldReply>): void {
    for (const row of outcome.frames) {
        state.retained.frames = state.retained.frames.filter((r) => r.win !== row.win);
        state.retained.frames.push(row);
    }
    for (const row of outcome.members) {
        state.retained.members = state.retained.members.filter((r) => !(r.op === row.op && r.win === row.win));
        state.retained.members.push(row);
    }
    for (const row of outcome.views) {
        state.retained.views = state.retained.views.filter((r) => !(r.op === row.op && r.out === row.out));
        state.retained.views.push(row);
    }
    for (const row of outcome.states) {
        state.retained.states = state.retained.states.filter((r) => !(r.win === row.win && r.property === row.property && r.target === row.target && r.rev === row.rev));
        state.retained.states.push(row);
    }
    if (outcome.focusFeedback !== null) {
        const feedback = outcome.focusFeedback;
        state.retained.focus = state.retained.focus.filter((r) => r.id !== feedback.id);
        state.retained.focus.push(feedback);
    }
    for (const row of outcome.creations) {
        mergeCreationAttempt(state, row);
    }
    for (const deferred of outcome.deferredCreations) {
        state.pendingCreations = state.pendingCreations.filter((r) => r.op !== deferred.op);
        state.pendingCreations.push(deferred);
        state.creationSpent.add(deferred.op);
    }
    const lanes: Array<Array<unknown>> = [state.retained.frames, state.retained.members, state.retained.views, state.retained.states, state.retained.focus];
    for (const lane of lanes) {
        while (lane.length > MAX_RETAINED_PER_LANE) {
            lane.shift();
        }
    }
}

async function parkWaitWake(state: RuntimeState): Promise<void> {
    const client = state.client;
    // Awaiting the GN5 proof parks nothing: churn before the
    // epoch increment would burn a wait epoch on a wait the
    // client must refuse while proof-pending and strand the
    // parked flag, so the post-proof wait could never arm. The
    // proof commit re-arms explicitly (see runCapture).
    if (client === null || !client.bound || resumeProofUnsettled(state) || state.waitParked || state.disposed || state.sleeping
        || recoveryDisplayBlocked(state)
        || state.settingsAcceptedGeneration !== state.settingsGeneration) {
        return;
    }
    // Parking supersedes any armed delayed rearm for this
    // generation: at most one wait chain may own the lane.
    const rearmId = state.waitRearmId;
    state.waitRearmId = null;
    removeGlueSource(rearmId);
    // Only the current wait task may clear or rearm the parked flag:
    // a superseded wait (newer epoch claimed, or disposed) stands down
    // without touching state a newer wait owns.
    const epoch = ++state.waitEpoch;
    const isCurrent = (): boolean => epoch === state.waitEpoch && !state.disposed;
    const generation = state.settingsGeneration;
    // A verified wait generation-mismatch resets the client, whose
    // session-lost fence bumps waitEpoch once: tolerate exactly
    // that fence bump (settings generation unchanged, client now
    // unbound) so the explicit binder below can dispatch. Any
    // other supersession still stands down here.
    const isMismatchCurrent = (): boolean => (isCurrent() || epoch + 1 === state.waitEpoch)
        && !state.disposed;
    state.waitParked = true;
    try {
        const outcome = await client.waitWake();
        if (!isMismatchCurrent()) {
            return;
        }
        if (!isCurrent()) {
            // Only the verified mismatch path may proceed past the
            // fence bump its own reset caused.
            if (!(outcome.status === "rejected" && outcome.kind === "generation-mismatch"
                && generation === state.settingsGeneration && !client.bound)) {
                return;
            }
        }
        state.waitParked = false;
        if (outcome.status === "ok" && outcome.value.outcome === "wake") {
            await runCapture(state);
            if (isCurrent()) {
                void parkWaitWake(state);
            }
        } else if (outcome.status === "ok" && (outcome.value.outcome === "lease" || outcome.value.outcome === "superseded")) {
            void parkWaitWake(state);
        } else if (outcome.status === "rejected" && outcome.kind === "generation-mismatch"
            && generation === state.settingsGeneration && !client.bound) {
            // NF4: the client already reset on the verified mismatch
            // (failSessionLost -> fenceLocalAuthority only; no binder
            // was dispatched and planner appearance is a separate
            // owner event). Dispatch the explicit fresh binder here
            // under the same owner, without weakening the wait
            // epoch/authority fences above.
            state.log.warn("event=wait-generation-mismatch-rebind");
            requestBind(state);
        } else {
            // One delayed rearm on the same bound generation: a
            // failed wait no longer strands an idle shell until the
            // next native event, and never hot-loops. A wall of
            // failures re-arms once per delay at most.
            scheduleWaitRearm(state);
        }
    } catch (error) {
        void error;
        if (isCurrent()) {
            state.waitParked = false;
            scheduleWaitRearm(state);
        }
    }
}

// "mismatch" is the causal verified generation-mismatch loss (the
// client already reset on it): only that outcome licenses the
// explicit binder at capture sites. Every other "lost" cause
// (disposal, generation replacement, supersession) stands down.
type SettingsPublishOutcome = "accepted" | "refused" | "lost" | "mismatch";

// The only two snapshot reads in the extension: a fresh full read
// (bind/resume flights, and captures after a changed signal set
// the dirty ticket) that caches its result and clears the ticket,
// and the cache read ordinary captures take - zero extension
// GSettings getters and no canonicalisation work when unchanged.
// Signals landing during a flight simply re-set the ticket, so
// the next capture re-reads once and publishes the latest values
// (never a spin: refusal retries ride the cache on the next
// event until a signal dirties it again).
function freshSettingsSnapshot(state: RuntimeState): GnomeSettingsSnapshot {
    const snapshot = readGnomeSettingsSnapshot(state);
    state.settingsSnapshot = snapshot;
    state.settingsDirty = false;
    return snapshot;
}

function currentSettingsSnapshot(state: RuntimeState): GnomeSettingsSnapshot {
    if (state.settingsSnapshot === null || state.settingsDirty) {
        return freshSettingsSnapshot(state);
    }
    return state.settingsSnapshot;
}

// The one serialized complete-settings flight: a single wire
// message carrying the whole computational snapshot read at send
// time (see readGnomeSettingsSnapshot). Every caller already runs
// inside the serialized bind flight or the capture lane, so no
// second settings flight can overlap it. Core latches ready only
// after a first accepted publication for the generation
// (pre-settings reports answer pre-ready and authorize nothing);
// per-key diagnostics on an accepted snapshot never fail the
// bind - the core keeps last-good/default for those fields while
// valid siblings apply. A whole-message refusal (transport,
// rejection, non-accepted status) reports "refused" with the
// tracker disarmed; callers at bind fail the bind on it, callers
// at capture proceed under the last accepted settings and retry
// on the next event (no timer). A lost generation/bound state
// mid-flight reports "lost" instead, and callers must not
// capture under it.
// Focus-follows-cursor safety rides inside the same flight: the
// tracker arms only on the sent FFC value the core accepted
// without an FFC diagnostic, and only while that value is still
// the desired cache - an omitted/unreadable key, a diagnostic, or
// a refusal disarms it (no subscription, no cursor facts) while normal
// tiling proceeds on the accepted siblings.
async function publishSettingsSnapshot(
    state: RuntimeState, client: GnomeWorldClient, generation: number,
    snapshot: GnomeSettingsSnapshot, sleepEpoch: number,
): Promise<SettingsPublishOutcome> {
    const outcome = await client.settings(snapshot.values);
    if (state.disposed || generation !== state.settingsGeneration || sleepEpoch !== state.sleepEpoch || !client.bound) {
        // The verified mismatch resets the client (bound=false)
        // under the SAME settings generation: that causal loss is
        // distinguishable from disposal/replacement/supersession,
        // whose generation or disposed checks above already fired.
        // A sleep-epoch mismatch is fenced here too (never
        // "mismatch"): the retained binding survives the edge,
        // so the wake re-derives the publication, not a rebind.
        if (!state.disposed && generation === state.settingsGeneration && sleepEpoch === state.sleepEpoch
            && outcome.status === "rejected" && outcome.kind === "generation-mismatch") {
            return "mismatch";
        }
        return "lost";
    }
    if (outcome.status !== "ok" || outcome.value.status !== "accepted") {
        state.log.warn("event=settings-refused");
        state.inputTracker?.setFocusFollowsCursor(false);
        return "refused";
    }
    state.settingsSnapshotKey = snapshot.key;
    const ffc = snapshot.focusFollowsCursor;
    if (ffc !== null && !outcome.value.diagnostics.some(({ key }) => key === "focusFollowsCursor")) {
        state.focusFollowsCursorAccepted = ffc;
        state.inputTracker?.setFocusFollowsCursor(ffc && state.focusFollowsCursor);
    } else {
        if (ffc !== null) {
            state.log.warn("event=focus-follows-cursor-settings-refused");
        }
        state.inputTracker?.setFocusFollowsCursor(false);
    }
    return "accepted";
}

// Live GSettings changed entry (signal-wiring): set the dirty
// ticket and enter the existing invalid lane - no GSettings read
// here, so a burst of signals coalesces into the one fresh read
// the next capture/bind flight performs. That flight publishes
// only when the read snapshot diverges from the accepted key (or
// the cached focus-follows-cursor value is still unaccepted), so
// an unchanged effective snapshot costs no flight. While
// unbound/unaccepted noteInvalid re-arms the binder (fresh read
// at bind); while sleeping or display-blocked it stands down
// with the ticket set, and the wake/DisplayConfig rebind reads
// fresh.
export function noteSettingsChanged(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    state.settingsDirty = true;
    noteInvalid(state);
}

// GN5 first-capture proof: the surface the proof capture may
// ride. Genuinely ungoverned Desktop/Dock surfaces are hard
// excluded (core never homes them, so their facts would read as
// births); every other row rides verbatim, including windows
// currently ineligible for tiling (minimised, fullscreen,
// dialog and kin) whose retained homes the proof must verify.
// Occupancy counts recount over the filtered rows so the report
// stays internally exact; normal captures never take this path.
function proofSnapshotOf(snapshot: ObserveSnapshot): ObserveSnapshot {
    const windows = snapshot.windows.filter((row) => row.windowType !== "desktop" && row.windowType !== "dock");
    if (windows.length === snapshot.windows.length) {
        return snapshot;
    }
    const counts = new Map<string, number>();
    for (const w of windows) {
        if (w.nativeWs !== null) {
            const key = `${w.out} ${w.nativeWs}`;
            counts.set(key, (counts.get(key) ?? 0) + 1);
        }
    }
    const native = snapshot.native.map((row) => ({
        ...row,
        occupancy: row.occupancy.map((cell) => cell.count === null
            ? cell
            : { native: cell.native, count: counts.get(`${row.out} ${cell.native}`) ?? 0 }),
    }));
    const focusKept = snapshot.focusedGlobal === ""
        || windows.some((w) => w.win === snapshot.focusedGlobal);
    return {
        ...snapshot,
        windows,
        native,
        focusedGlobal: focusKept ? snapshot.focusedGlobal : "",
        foregroundKnown: focusKept ? snapshot.foregroundKnown : false,
    };
}

// The counted-once physical roster of one snapshot: the primary
// output's order under primary-only, the shared order under
// all-outputs. Contradictory per-output orders prove nothing, and
// a missing designated primary under primary-only proves nothing
// either: never guess the lone row as the primary's.
function proofPhysicalRoster(
    snapshot: ObserveSnapshot,
    primary: string | undefined,
): readonly string[] | null {
    if (snapshot.native.length === 0) {
        return null;
    }
    if (snapshot.primaryOnly) {
        if (primary === undefined) {
            return null;
        }
        const row = snapshot.native.find((n) => n.out === primary);
        return row?.order ?? null;
    }
    const first = snapshot.native[0]?.order ?? null;
    if (first === null || snapshot.native.some((n) => n.order.length !== first.length
        || n.order.some((id, index) => id !== first[index]))) {
        return null;
    }
    return first;
}

// Local proof admissibility, checked before anything is sent:
// a refusal here never consumes the proof slot and never omits
// a held row by guessing - it retires the resumed binding and
// rebinds by explicit fresh handshake (the caller path). Only
// unreadable or ambiguous inventory facts refuse locally (no
// settled DisplayConfig, incomplete inventory, a roster that does
// not echo the grant, duplicate ids, a row naming no native
// workspace). Home, pin and window-kind verification itself stays
// core's: a complete, exact-roster, unambiguous inventory always
// rides as the proof. Core verifies it there (a pin gained or
// lost while locked still refuses and seals); a retained
// lifetime absent from that complete inventory - a lock-time
// departure with empty `closed` - is proof-verified absence,
// closed through core's ordinary close lane at adoption, not a
// seal.

export function proofRefusalReason(
    state: RuntimeState,
    snapshot: ObserveSnapshot,
    primaryIndex: unknown,
): string | null {
    if (snapshot.displayConfig.kind !== "ready") {
        return "displayconfig-unavailable";
    }
    if (!snapshot.complete) {
        return "incomplete-inventory";
    }
    // A ready-but-short DisplayConfig still leaves the uncovered
    // monitors on buildOutputRows' fallback output ids (connector
    // null) while the snapshot reads complete, so completeness
    // alone cannot license a proof. Raw config rows must not be
    // counted here: they are physical connectors, mirrored
    // connectors legitimately share one logical index and
    // disabled connectors carry a null index. An observed output
    // only gains a non-null connector by joining a config row at
    // its proved index, so that is the whole guard. Ordinary
    // captures keep the fallback; only the proof refuses,
    // locally and without consuming the proof slot.
    if (snapshot.outputs.length === 0
        || snapshot.outputs.some((row) => row.connector === null)) {
        return "displayconfig-incomplete";
    }
    const roster = state.resumeRoster;
    if (roster === null) {
        return "no-granted-roster";
    }
    const primary = snapshot.primaryOnly ? primaryOutputId(snapshot.outputs, primaryIndex) : undefined;
    const physical = proofPhysicalRoster(snapshot, primary);
    if (physical === null || physical.length !== roster.length
        || physical.some((id, index) => id !== roster[index])) {
        return "roster-mismatch";
    }
    // Coherence beyond the roster echo: one native row per
    // output, every governed row naming a real stable id on an
    // output the inventory itself carries. Anything less refuses
    // locally (no slot consumed) rather than letting core guess
    // which of two contradictory projections to believe. Rows on
    // static secondaries keep their own output row here; only
    // the physical roster above is primary-shaped.
    const outputs = new Set<string>();
    for (const row of snapshot.native) {
        if (outputs.has(row.out)) {
            return "duplicate-output-row";
        }
        outputs.add(row.out);
    }
    const seen = new Set<string>();
    for (const row of snapshot.windows) {
        if (row.windowType === "desktop" || row.windowType === "dock") {
            continue;
        }
        if (row.win === "" || seen.has(row.win)) {
            return "duplicate-window-id";
        }
        seen.add(row.win);
        if (!outputs.has(row.out)) {
            return "window-on-unknown-output";
        }
        if (row.nativeWs === null) {
            return "homeless-window";
        }
    }
    return null;
}

// Proof retirement, shared by the local admissibility refusal
// (nothing sent) and every non-ok outcome of a SENT proof: the
// resumed binding is retired through the common disruptive-edge
// fence and rebound by explicit fresh handshake, so a sent
// proof can never leave the client awaiting proof indefinitely
// (transport loss, malformed or uncorrelated replies, and bound
// refusals alike). The DisplayConfig-pending hold is not a sent
// proof and never reaches here: it stays event-driven.
function retireProofForFreshHandshake(state: RuntimeState, _client: GnomeWorldClient, reason: string): void {
    state.log.warn(`event=resume-proof-retired reason=${reason}`);
    retireAuthority(state, "resume-proof-retired");
    requestBind(state);
}

async function bindClient(state: RuntimeState, client: GnomeWorldClient, generation: number, sleepEpoch: number): Promise<boolean> {
    // A resumed session whose settings leg failed mid-flight is
    // still bound awaiting proof: retry the settings legs only.
    // Handshaking here would abandon the proof slot, and the
    // client refuses it while the proof is pending.
    if (client.bound && client.awaitingProof) {
        state.settingsAttemptedAtBind = true;
        if ((await publishSettingsSnapshot(state, client, generation, freshSettingsSnapshot(state), sleepEpoch)) !== "accepted") {
            return false;
        }
        state.log.info(`event=resumed gen=${client.generation} proof=awaiting`);
        return true;
    }
    // Stateless resume first, once per enable (the client latch
    // arms only when a resume is actually sent), except after a
    // disruptive-edge retirement (owned wake, failed proof or
    // short-roster hotplug expiry), which binds by fresh handshake
    // under the current owner. Every sent refusal or lost
    // grant falls through to the explicit fresh handshake in
    // this same flight; a nothing-sent refusal (no owner yet)
    // handshakes into the same local fence. Owned mode never
    // resumes (GN5 refuses hostOwned:false; deferred): it always
    // binds by explicit fresh handshake and restores homes from
    // the intent store instead.
    if (!client.resumeAttempted && !state.freshHandshakeRequired && state.ownedMode !== true) {
        let workspaceCount = 0;
        try {
            const live = shellHost(state).currentWorkspaces();
            workspaceCount = live === null ? 0 : live.length;
        } catch (error) {
            void error;
            workspaceCount = 0;
        }
        if (workspaceCount >= 1 && workspaceCount <= 256) {
            const resumed = await client.resume(workspaceCount);
            if (state.disposed || generation !== state.settingsGeneration) {
                return false;
            }
            if (resumed.status === "ok") {
                const grant = resumed.value;
                // Seed the fresh per-enable workspace handles by
                // ordinal from the live roster, then recheck the
                // count: a roster that moved under the grant
                // abandons the slot locally for a fresh handshake
                // in this flight, never a fabricated mapping.
                let seeded = true;
                try {
                    const live = shellHost(state).currentWorkspaces();
                    seeded = live !== null && live.length === grant.nativeRoster.length;
                    for (let index = 0; seeded && live !== null && index < live.length; index += 1) {
                        const ws = live[index];
                        const want = grant.nativeRoster[index];
                        seeded = ws !== undefined && want !== undefined
                            && state.workspaceIds.seed(ws, want) === want;
                    }
                } catch (error) {
                    void error;
                    seeded = false;
                }
                if (seeded) {
                    state.resumeRoster = [...grant.nativeRoster];
                    state.settingsAttemptedAtBind = true;
                    if (sleepEpoch !== state.sleepEpoch) {
                        // The sleep fence landed while the grant
                        // was in flight: the grant and its seeded
                        // roster are adopted whole (never half),
                        // but the settings leg is re-derived by
                        // the awaiting-proof branch once awake,
                        // so the normal lock proof still runs.
                        return false;
                    }
                    if ((await publishSettingsSnapshot(state, client, generation, freshSettingsSnapshot(state), sleepEpoch)) !== "accepted") {
                        return false;
                    }
                    state.log.info(`event=resumed gen=${grant.gen} proof=awaiting`);
                    return true;
                }
                state.log.warn("event=resume-grant-roster-mismatch");
                state.resumeRoster = null;
                client.reset("resume-roster-mismatch");
            }
        }
    }
    const hs = await client.handshake();
    if (state.disposed || generation !== state.settingsGeneration || sleepEpoch !== state.sleepEpoch) {
        return false;
    }
    if (hs.status !== "ok" || hs.value.gen === null) {
        state.log.warn(`event=handshake-refused kind=${hs.status === "rejected" ? hs.kind.replace(/[^A-Za-z0-9._-]/gu, "-").slice(0, 64) : "transport"}`);
        return false;
    }
    // The complete snapshot accepted: readiness is latched for
    // this generation (per-key diagnostics included; the core
    // keeps last-good/default for refused fields). A refusal or a
    // lost generation mid-publication fails the bind (never
    // capture under it); the tracker stays disarmed until an FFC
    // value accepts without a diagnostic.
    state.settingsAttemptedAtBind = true;
    if ((await publishSettingsSnapshot(state, client, generation, freshSettingsSnapshot(state), sleepEpoch)) !== "accepted") {
        return false;
    }
    state.log.info(`event=bound gen=${hs.value.gen}`);
    return true;
}

// Entry-owned recovery: one serialized handshake+settings binder per
// state. requestBind is the only entry: concurrent callers (boot,
// planner appearance, capability change, native-event re-arm) queue
// exactly one follow-up instead of racing parallel handshakes. The
// queued follow-up drains only when the finished flight left the
// settings generation unaccepted or the client unbound.
export function requestBind(state: RuntimeState): void {
    // Owned mode without a constructed intent store/gate fails
    // closed: no handshake, no settings, no capture at all. A
    // fail-closed enable arms one construction retry (set by the
    // extension entry); it runs here, on this existing bind
    // event, and nowhere on a timer.
    if (!ownedIntentReady(state)) {
        if (state.ownedMode === true && !state.disposed && state.intentRetry !== null) {
            try {
                state.intentRetry();
            } catch (error) {
                void error;
            }
        }
        if (!ownedIntentReady(state)) {
            return;
        }
    }
    // No bind while sleeping, and none while a disruptive-edge
    // recovery still owes a positive current DisplayConfig: the
    // wake/DisplayConfig finish re-arms through noteInvalid.
    if (state.disposed || state.client === null || state.sleeping || recoveryDisplayBlocked(state)) {
        return;
    }
    if (state.bindInFlight) {
        state.bindQueued = true;
        return;
    }
    state.bindInFlight = true;
    void bindAndPump(state).then(() => {
        state.bindInFlight = false;
        if (state.bindQueued && !state.disposed && state.client !== null) {
            state.bindQueued = false;
            if (state.settingsAcceptedGeneration !== state.settingsGeneration || !state.client.bound) {
                requestBind(state);
            }
        }
    }, (): void => {
        state.bindInFlight = false;
        state.bindQueued = false;
    });
}

// Bounded immediate same-owner handshake+settings retries, then
// capture+park. No idle timer and no self-retry: after exhaustion the
// next native event (noteInvalid) or a real planner appearance
// re-arms exactly one more bounded sequence through requestBind.
async function bindAndPump(state: RuntimeState): Promise<void> {
    const client = state.client;
    if (client === null) {
        return;
    }
    for (let attempt = 0; attempt < MAX_BIND_ATTEMPTS && !state.disposed && !state.sleeping; attempt += 1) {
        const gates = readWorkspaceGates(state);
        if (gates === null) {
            return;
        }
        const previous = state.workspaceGates;
        if (previous === null || gates[0] !== previous[0] || gates[1] !== previous[1]) {
            // Owned mode declares no gate-derived capabilities:
            // its handshake shape is constant, so a gate change
            // only re-tracks the bound pair (observe projection
            // and homeSeed rules still read the live gates).
            if (state.ownedMode !== true) {
                client.rebindCapabilities(gnomeIdentity(), gnomeCapabilities(gates[0], gates[1], state.pagerReady));
            }
            state.workspaceGates = gates;
        }
        const generation = state.settingsGeneration;
        const sleepEpoch = state.sleepEpoch;
        const boundNow = await bindClient(state, client, generation, sleepEpoch);
        if (sleepEpoch !== state.sleepEpoch) {
            // The sleep fence landed mid-flight: the retained
            // binding stands, the wake's noteInvalid re-derives
            // bind/capture from it. Never clearRetained across
            // the edge.
            return;
        }
        if (boundNow) {
            if (state.disposed) {
                return;
            }
            if (generation !== state.settingsGeneration) {
                // Capability/owner changed mid-flight: this acceptance
                // is stale. The queued wrapper drain rebinds under the
                // current generation.
                return;
            }
            state.settingsAcceptedGeneration = generation;
            // No deadline cancel here: bind success is not a
            // capture. The section 7 5 s release deadline is
            // cancelled only by the first successful fresh
            // capture in runCapture below; a failed capture
            // leaves it running.
            // The owed fresh handshake has landed: ordinary binds
            // may resume-first again (the client's sent-resume
            // latch still applies within this enable).
            state.freshHandshakeRequired = false;
            // Baseline accepted for this generation: unpause from
            // the recorded broker lease proof (if any) before the
            // first capture, without waiting for a fresh unicast.
            applyCapturePauseLane(state);
            await runCapture(state, true);
            void parkWaitWake(state);
            return;
        }
        clearRetained(state);
        if (!state.disposed && generation !== state.settingsGeneration) {
            return;
        }
    }
    if (!state.disposed) {
        // Re-pause on exhaustion while the baseline remains
        // unaccepted; the recorded lease proof is kept, so the
        // next event-driven rebind unpauses on its acceptance.
        if (state.settingsAcceptedGeneration !== state.settingsGeneration) {
            applyCapturePauseLane(state);
        }
        state.log.warn("event=bind-exhausted");
    }
}

// Closure tracking for one capture round. Positive closure needs a
// native witness: absence from this round's raw window roster, or
// the window's own unmanaged signal. Actor liveness alone never
// proves absence. Previously emitted ids still roster-present but
// unreadable this round are retained in `next` so their eventual
// closure stays provable; the caller advances lastEmittedIds to
// `next` only after the broker accepts the report, so a refused or
// failed capture re-offers its closes next round instead of losing
// them.
export function nextEmittedTracking(
    prevIds: readonly string[],
    snapshotIds: readonly string[],
    rosterIds: ReadonlySet<string>,
    unmanagedIds: ReadonlySet<string>,
): { readonly closed: string[]; readonly next: string[] } {
    const closed = prevIds.filter((id) => unmanagedIds.has(id) || !rosterIds.has(id));
    const closedSet = new Set(closed);
    const nextSet = new Set(snapshotIds);
    for (const id of prevIds) {
        if (!closedSet.has(id) && rosterIds.has(id)) {
            nextSet.add(id);
        }
    }
    return { closed, next: [...nextSet] };
}

// Shared settle release (signal-wiring arms with this too).
export const releaseShowSettleCapture: ShowSettleRelease = (state: RuntimeState): void => {
    void runCapture(state);
};

export async function runCapture(state: RuntimeState, binderOwnsCapture = false): Promise<void> {
    // Owned mode fails closed without store+gate (see requestBind):
    // no report may ride unhydrated intent and no reply may reach
    // an ungated apply.
    if (!ownedIntentReady(state)) {
        return;
    }
    const client = state.client;
    // Never capture before the current settings generation was
    // accepted by a completed handshake+settings flight, while
    // sleeping, or while a disruptive-edge recovery still owes
    // a positive current DisplayConfig.
    if (client === null || state.captureInFlight || state.disposed || state.sleeping
        || recoveryDisplayBlocked(state) || hotplugGateBlocked(state) || !client.bound
        || state.settingsAcceptedGeneration !== state.settingsGeneration) {
        if (state.captureInFlight) {
            state.capturePending = true;
        }
        return;
    }
    if (holdCaptureForShowSettle(state)) {
        return;
    }
    state.capturePending = false;
    const generation = state.settingsGeneration;
    // Sleep epoch this run began in: a native sleep fence
    // bumps it, and every later fence in the run (round top,
    // settings flight, in-flight reply, replay) keys on the
    // mismatch - a pre-sleep answer never applies across the
    // edge even though the generation is retained.
    const sleepEpoch = state.sleepEpoch;
    // Hotplug epoch this run began in: a monitors-changed
    // signal or gate expiry bumps it, and every later fence in
    // the run (round top, in-flight reply, deadline cancel)
    // keys on the mismatch.
    const hotplugEpoch = state.hotplugEpoch;
    let memberFollowupSpent = false;
    // A bind flight that just attempted the complete publication
    // counts as this run's one attempt for the snapshot it sent:
    // consume its marker here so the first post-bind capture never
    // retries the same divergence twice. The next native event's
    // run retries once, event-driven, with no timer. A snapshot
    // changed after the bind read keys differently from the bind
    // acceptance and still publishes at this capture.
    const settingsAttemptedAtBind = state.settingsAttemptedAtBind;
    state.settingsAttemptedAtBind = false;
    // Snapshot key already attempted in this run: the same key
    // never retries within the run (a refusal rides to the next
    // event, no spin), but a signal that re-dirties mid-flight
    // changes the key and publishes latest before the next round.
    let settingsAttemptedKey: string | null = null;
    state.captureInFlight = true;
    try {
        for (let round = 0; round < MAX_CAPTURE_ROUNDS && !state.disposed && generation === state.settingsGeneration && sleepEpoch === state.sleepEpoch; round += 1) {
            // A hotplug pause that began (or repeated)
            // after this run started fences every later round:
            // no send rides the pre-signal epoch. The ticket
            // stays queued for the recovery capture.
            if (hotplugFenced(state, hotplugEpoch)) {
                state.capturePending = true;
                break;
            }
            // Fresh tri-state gate validation before any projection
            // or settings flight: the selector mode captured below
            // must be the proved bound mode, and a snapshot reads
            // its effective mode from these same gates. An
            // unreadable or changed gate withholds this capture
            // (no guessed report, no mode-less flight) and rebinds -
            // an unreadable gate binds nothing until a later
            // readable event, a changed gate redeclares
            // capabilities first. Owned mode is the exception
            // (design section 3): its capabilities are constant,
            // so a proved readable change only re-tracks the
            // bound pair here and this capture proceeds under
            // the fresh gates - no rebind, no release. An
            // unreadable owned gate withholds exactly as native.
            const freshGates = readWorkspaceGates(state);
            const boundGates = state.workspaceGates;
            if (freshGates === null || boundGates === null
                || freshGates[0] !== boundGates[0] || freshGates[1] !== boundGates[1]) {
                if (state.ownedMode === true && freshGates !== null && boundGates !== null) {
                    state.workspaceGates = freshGates;
                } else {
                    if (freshGates === null) {
                        state.log.debug("event=workspace-gates-unreadable-capture-withheld");
                    } else {
                        state.log.warn("event=workspace-gates-changed-capture-withheld");
                        // A proved change invalidates the old settings
                        // acceptance before the rebind flight, mirroring
                        // the workspace-settings change handler: no
                        // capture may ride the stale bound mode while
                        // the new capabilities are still handshaking.
                        state.settingsGeneration += 1;
                        applyCapturePauseLane(state);
                    }
                    requestBind(state);
                    break;
                }
            }
            if (!client.awaitingProof) {
                const snapshot = currentSettingsSnapshot(state);
                const ffcDiverged = snapshot.focusFollowsCursor !== null
                    && snapshot.focusFollowsCursor !== state.focusFollowsCursorAccepted;
                const diverged = snapshot.key !== state.settingsSnapshotKey || ffcDiverged;
                if (diverged && snapshot.key !== settingsAttemptedKey
                    && !(settingsAttemptedAtBind && snapshot.key === state.settingsSnapshotKey)) {
                    settingsAttemptedKey = snapshot.key;
                    const outcome = await publishSettingsSnapshot(state, client, generation, snapshot, sleepEpoch);
                    // A pause that began while the settings flight
                    // was in flight fences everything after it -
                    // the mismatch rebind included: no fence may
                    // clear the pause or re-arm the deadline from
                    // under it. The recovery capture re-derives
                    // the rebind from the reset client then.
                    if (hotplugFenced(state, hotplugEpoch)) {
                        state.capturePending = true;
                        break;
                    }
                    if (outcome === "mismatch") {
                        // Causal verified mismatch: the client reset
                        // and no owner change will rebind us - the
                        // existing binder only, never a generic
                        // owner-loss handshake.
                        state.log.warn("event=settings-generation-mismatch-rebind");
                        requestBind(state);
                        break;
                    }
                    if (sleepEpoch !== state.sleepEpoch) {
                        state.capturePending = true;
                        break;
                    }
                    if (outcome === "lost" || state.disposed || generation !== state.settingsGeneration || !client.bound) {
                        // Never capture under a lost generation.
                        break;
                    }
                    // "refused" proceeds under the last accepted
                    // settings: the tracker is disarmed and the
                    // accepted readiness stands, so ordinary tiling
                    // capture continues and the next event retries.
                }
            }
            // GN5 proof held (not refused) while the initial
            // DisplayConfig discovery is still in flight: sending
            // now would seal a valid resume on initialization
            // churn. The discovery finish event re-arms this
            // capture via noteInvalid; queued commands and the
            // shortcut lane stay parked behind the proof gate.
            if (client.awaitingProof && state.displayConfig.kind === "pending") {
                state.log.debug("event=resume-proof-held-displayconfig-pending");
                break;
            }
            if (holdCaptureForShowSettle(state)) {
                break;
            }
            // Owned mode: the first report of a generation waits
            // for the intent seed round (KWin dispatch gate parity):
            // stored homes must ride the first capture or core
            // would home every window to the current view. The
            // store's onHydrated kick re-enters through the wake.
            if (state.ownedMode === true && state.intentStore !== null && !client.awaitingProof) {
                const gen = client.generation;
                if (!state.intentStore.isHydrated(gen)) {
                    state.intentStore.seed(gen);
                    break;
                }
            }
            // An enumeration error fails closed: the emptied index
            // must never be read as a positive "all closed" claim.
            const windows = buildLiveIndex(state);
            if (windows === null) {
                state.log.debug("event=window-enumeration-unreadable-capture-held");
                break;
            }
            const presentationFence = state.presentation?.beginFence() ?? null;
            const focusStampBefore = readLiveFocusStamp(state);
            const captured = captureSettledObservation(state, releaseShowSettleCapture, windows);
            if (captured === null) {
                break;
            }
            // Focus-epoch provenance for this exact cut: the epoch
            // stamps only when no focus transition landed during
            // the capture itself and the pre-capture stamp names
            // the snapshot's own foreground. Any later transition
            // (including same-window ABA back to the cut's focus)
            // breaks the epoch before apply, so the apply fence
            // can refuse superseded instead of trusting a late
            // equality read alone.
            const focusStampAfter = readLiveFocusStamp(state);
            const snapshot: ObserveSnapshot = {
                ...captured,
                focusEpoch: focusStampBefore.known
                    && focusStampAfter.epoch === focusStampBefore.epoch
                    && (focusStampBefore.focusId ?? "") === captured.focusedGlobal
                    && captured.foregroundKnown
                    ? focusStampBefore.epoch
                    : -1,
            };
            // An observed size change retires the entry even on a no-write capture.
            if (state.pendingWaylandResizes.size > 0) {
                for (const { win, rect } of snapshot.windows) {
                    const prior = state.pendingWaylandResizes.get(win);
                    if (prior !== undefined && (rect.w !== prior.preW || rect.h !== prior.preH)) {
                        state.pendingWaylandResizes.delete(win);
                    }
                }
            }
            state.lastObserved = snapshot;
            state.outputs = [...snapshot.outputs];
            const tracking = nextEmittedTracking(
                state.lastEmittedIds,
                snapshot.windows.map((w) => w.win),
                state.liveRosterIds,
                state.unmanagedIds,
            );
            const closed = tracking.closed;
            const acceptReport = (): void => {
                state.lastEmittedIds = tracking.next;
                pruneClosedShowSettleWindows(state);
                for (const id of closed) {
                    state.pendingWaylandResizes.delete(id);
                }
                const nextSet = new Set(tracking.next);
                for (const id of [...state.unmanagedIds]) {
                    if (!nextSet.has(id)) {
                        state.unmanagedIds.delete(id);
                    }
                }
            };
            let primaryIndex: unknown = null;
            try {
                primaryIndex = global.display.get_primary_monitor();
            } catch (error) {
                void error;
            }
            // GN5 proof capture: locally admissible or an explicit
            // fresh handshake without sending. When admissible it
            // rides commandless below (no retained attempts,
            // gesture, cursor, presentation or inline lanes) over
            // the Desktop/Dock-filtered snapshot; `closed` stays
            // exactly as tracking derives it (empty on a fresh
            // enable - a lock-time close is never fabricated).
            const proofCapture = client.awaitingProof;
            let reportSnapshot = snapshot;
            if (proofCapture) {
                const refusal = proofRefusalReason(state, snapshot, primaryIndex);
                if (refusal !== null) {
                    retireProofForFreshHandshake(state, client, refusal);
                    break;
                }
                reportSnapshot = proofSnapshotOf(snapshot);
            }
            completePendingCreations(state, snapshot, primaryIndex);
            const delivered: RetainedAttempts = proofCapture
                ? { frames: [], members: [], views: [], states: [], creations: [], focus: [] }
                : snapshotRetained(state);
            // Gesture lane: the tracker FIFO head rides this capture
            // and is acked only on a ready reply (below); cursor
            // facts are sampled fresh at capture time, never cached
            // from motion events.
            const tracker = state.inputTracker;
            const pendingGesture: PendingGestureIngress | null = proofCapture ? null : tracker?.pendingIngress() ?? null;
            let gestureExtras: BuildReportExtras | undefined;
            // Facts this single flight sends, recorded at build;
            // spent/marked only at send/commit below.
            let sentNullCursor = false;
            let sentCursorPoint: readonly [number, number] | null = null;
            if (!proofCapture && tracker !== null) {
                if (tracker.pendingOverflow) {
                    if (!state.gestureOverflowLogged) {
                        state.gestureOverflowLogged = true;
                        state.log.warn("event=gesture-ingress-overflow");
                    }
                } else {
                    state.gestureOverflowLogged = false;
                }
                const facts = tracker.captureCursorFacts();
                sentNullCursor = facts.cursor === null;
                sentCursorPoint = facts.cursor;
                gestureExtras = {
                    ...(pendingGesture !== null ? { gestureIngress: pendingGesture.row } : {}),
                    gestureBarrier: pendingGesture?.row.phase === "started"
                        || pendingGesture?.row.phase === "updated"
                        || tracker.isGrabActive(),
                    cursor: facts.cursor === null ? null : { x: facts.cursor[0], y: facts.cursor[1] },
                    cursorHit: facts.cursorHit !== "" ? facts.cursorHit : null,
                };
            }
            const presentationMaterial = !proofCapture && state.presentation !== null && presentationFence !== null
                ? state.presentation.deriveIngress(snapshot, closed, presentationFence)
                : null;
            if (presentationMaterial !== null) {
                gestureExtras = { ...(gestureExtras ?? {}), presentation: presentationMaterial };
            }
            if (state.ownedMode === true) {
                gestureExtras = {
                    ...(gestureExtras ?? {}),
                    ownedMode: true,
                    suppressionAvailable: state.visibility?.available === true,
                    intentRecords: state.intentStore?.recordsForReport(
                        new Set(reportSnapshot.windows.map((w) => w.win)),
                    ) ?? [],
                };
            }
            const inner = buildReport(reportSnapshot, closed, delivered, primaryIndex, gestureExtras);
            if (inner === null) {
                state.log.warn("event=report-encode-refused");
                state.presentation?.invalidate();
                break;
            }
            // One job per round, keyed to its exact cut
            // (command-lane.ts). Definitive refusals retry or
            // drain only in later full rounds under fresh
            // facts; each such round awaits its own planner
            // flight and tries/rounds are bounded, so the pace
            // needs no timer and never spins on stale facts.
            const job = prepareCommandRound(state, proofCapture);
            const sentWatermark = String(state.invalidCounter);
            // The report is actually sending now (encode passed):
            // mark any off-mode point it carries, same round.
            tracker?.notePointSent(sentCursorPoint);
            let outcome = await client.capture(inner, {
                nativeInvalid: sentWatermark,
                ...(job.send.length > 0 ? { inlineCommands: job.send.map((entry) => entry.command) } : {}),
            });
            if (sleepEpoch !== state.sleepEpoch) {
                // The sleep fence landed mid-flight: drop this
                // reply whole (no apply, no delivery retirement,
                // no gesture ack) and ticket the wake capture,
                // which re-presents everything from live facts
                // on the retained generation.
                state.capturePending = true;
                break;
            }
            if (state.disposed || generation !== state.settingsGeneration) {
                break;
            }
            // A pause that began while this capture was in
            // flight fences its reply: no apply, no deadline
            // cancel, and the cut is dropped like every other
            // pre-signal queued work. The recovery capture
            // re-derives everything from live facts.
            if (hotplugFenced(state, hotplugEpoch)) {
                dropCommandCut(state, job.cut?.entries ?? job.send, "monitors-changed");
                state.capturePending = true;
                break;
            }
            // One guarded exact-byte replay at most, then one
            // final classification - no inner retry loop.
            let action = classifyCommandOutcome(job, outcome, false);
            if (action.kind === "replay") {
                outcome = await client.resendLastCapture();
                if (sleepEpoch !== state.sleepEpoch) {
                    state.capturePending = true;
                    break;
                }
                if (state.disposed || generation !== state.settingsGeneration) {
                    break;
                }
                // Same fence as the first reply, applied to the
                // replay: a pause that began while the resend
                // was in flight must not fall through to the
                // ambiguous/mismatch retirements below.
                if (hotplugFenced(state, hotplugEpoch)) {
                    dropCommandCut(state, job.cut?.entries ?? job.send, "monitors-changed");
                    state.capturePending = true;
                    break;
                }
                action = classifyCommandOutcome(job, outcome, true);
            }
            const dropJob = (reason: string): void => {
                dropCommandCut(state, job.cut?.entries ?? job.send, reason);
            };
            let disposition: "commit" | "drainCommit" | "nextRound" | "break" = "break";
            switch (action.kind) {
                case "commit": disposition = "commit"; break;
                case "commitDrain": markDrainCommitted(job); disposition = "drainCommit"; break;
                case "retryFresh": scheduleDefinitiveRetry(job); disposition = "nextRound"; break;
                case "drainOwed": markDrainOwed(job); disposition = "nextRound"; break;
                case "dropNext":
                    dropJob(action.reason);
                    state.presentation?.invalidate();
                    disposition = "nextRound";
                    break;
                case "dropBreak":
                    dropJob(action.reason);
                    state.presentation?.invalidate();
                    state.capturePending = true;
                    break;
                case "break": state.presentation?.invalidate(); break;
                case "retireProof": retireProofForFreshHandshake(state, client, action.reason); break;
                case "rebindMismatch":
                    if (generation === state.settingsGeneration) {
                        dropJob("generation-mismatch");
                        state.log.warn("event=capture-generation-mismatch-rebind");
                        requestBind(state);
                    }
                    break;
                case "resetAmbiguous":
                    dropJob(action.reason);
                    state.log.warn(`event=inline-batch-ambiguous reason=${action.reason} recovery=reset`);
                    retireAuthority(state, "inline-admission-ambiguous");
                    requestBind(state);
                    break;
                case "replay": break;
            }
            if (sleepEpoch !== state.sleepEpoch) {
                state.capturePending = true;
                break;
            }
            if (state.disposed || generation !== state.settingsGeneration) {
                break;
            }
            // First successful fresh capture: the broker accepted
            // this round's report as ready. This (never bind
            // success) is the section 7 cancel point for the 5 s
            // visibility release deadline; a failed, stale, or
            // pre-ready capture leaves it running - a pre-ready
            // reply proved nothing, so it neither cancels the
            // deadline nor lifts the hotplug gate. The gate
            // blocks only on an unproved config, so a ready
            // follow-up under the fresh config still runs and
            // lifts both.
            if (outcome.status === "ok" && outcome.value.reply.ready && !outcome.value.staleReply && hotplugEpoch === state.hotplugEpoch) {
                try {
                    state.visibility?.cancelReleaseDeadline();
                } catch (error) {
                    void error;
                }
                // The successful fresh capture in the current
                // epoch lifts the hotplug gate (section 7 for
                // owned): capture resumes from live facts only.
                if (state.hotplugPaused) {
                    clearHotplugGate(state);
                    applyCapturePauseLane(state);
                }
            }
            // The one ready commit: bindings, apply, delivered
            // retirement, and batch retire for an inline send.
            const commitReadyReply = (readyOutcome: Extract<GnomeCaptureClientOutcome, { readonly status: "ok" }>): "continue" | "break" => {
                const value = readyOutcome.value;
                const ingress = pendingGesture?.row;
                if (state.debugLoggingEnabled && (ingress?.phase === "released" || ingress?.phase === "cancelled")) {
                    const settled = value.reply.gestureSettled;
                    const result = settled?.id !== ingress.id ? "none" : settled.committed ? "committed" : "refused";
                    const mover = value.reply.windows.find((row) => row.win === ingress.win);
                    state.log.debug(`event=gesture-terminal win=${ingress.win} phase=${ingress.phase} kind=${ingress.kind} settled=${result} stale=${value.staleReply} round=${round + 1} capturePending=${state.capturePending} row=${mover !== undefined} frame=${mover != null && mover.frame !== null} auth=${mover?.frame_auth ?? "none"} hold=${mover?.frame_hold || "none"}`);
                }
                if (proofCapture || (state.resumeRoster !== null && !value.staleReply)) {
                    // Settle locally on the proof or a current ready
                    // capture after a fenced proof reply.
                    state.resumeRoster = null;
                    applyCapturePauseLane(state);
                    void parkWaitWake(state);
                }
                if (proofCapture) {
                    // The proof rode commandless with no presentation
                    // ingress, so its reply could neither derive a
                    // witness nor show a border: a committed proof
                    // always owes exactly one ordinary capture,
                    // spent by the continuation round below (or, at
                    // the round limit, preserved for the finally
                    // replay). This also carries any settings change
                    // that landed while the proof was held, without
                    // waiting for another native event.
                    state.capturePending = true;
                }
                retireDelivered(state, delivered, value.reply, !value.staleReply);
                acceptReport();
                if (!proofCapture && sentNullCursor && tracker !== null
                    && tracker.acknowledgeCursorNull() && tracker.cursorSeedLive()) {
                    // The accepted null leaves core without a
                    // cursor sample; enqueue exactly one follow-up
                    // round so the picking seed report rides now
                    // instead of waiting for a wake-lane crossing
                    // that core would swallow as the seed. A stale
                    // reply already continues into the next round,
                    // so only the final round needs the ticket.
                    if (!value.staleReply || round >= MAX_CAPTURE_ROUNDS - 1) {
                        state.capturePending = true;
                    }
                }
                if (pendingGesture !== null) {
                    tracker?.acknowledgePending(pendingGesture);
                    // Acking the last queued row drains the overflow
                    // episode: the next saturation may log again.
                    if (tracker !== null && !tracker.pendingOverflow) {
                        state.gestureOverflowLogged = false;
                    }
                }
                if (job.send.length > 0) {
                    // Retire by identity; flight-time arrivals stay
                    // queued behind this cut. Settling kills the
                    // cut's pinned advance and counts with it.
                    state.commandQueue = state.commandQueue.filter((entry) => !job.send.includes(entry));
                    settleCommandCut(state, job.send);
                    if (state.commandQueue.length > 0) {
                        state.capturePending = true;
                    }
                    logInlineCommandFailures(state.log, state.debugLoggingEnabled, job.send.length, value.reply.inlineResults);
                }
                // A committed reply answers a submitted pick
                // even when stale at receive (the correlated
                // ready reply proves promptness); judge before
                // the stale return below.
                if (job.send.length > 0) {
                    state.activation?.noteAnswers(job.send, value.reply.inlineResults);
                }
                if (value.staleReply) {
                    state.log.debug("event=capture-stale");
                    // Stale at receive is not unsent: the correlated
                    // ready reply proves core accepted this capture
                    // (and retained any focus request it minted), but
                    // native input noted meanwhile superseded it
                    // here. Apply and publish nothing; the fresh
                    // covering capture re-presents the same retained
                    // request, never a remint. Cursor facts are
                    // sampled fresh per capture either way.
                    return "continue";
                }
                // Accepted for bindings: ready, non-stale, and still in
                // the captured generation (the loop guard above). This
                // is the single publication point for logical ids; every
                // failed, unready, stale, or superseded reply broke or
                // continued before reaching it.
                publishWorkspaceBindings(state, value.reply.workspaces, generation);
                // Modes publish with the bindings at this same point
                // so the app-menu current-tiling check can never read
                // a mode from a different reply than its proof.
                state.workspaceModes = new Map(
                    value.reply.workspaces.map((row) => [workspaceBindingKey(row.out, row.id), row.mode] as const),
                );
                // Accepted output views publish at the same point:
                // owned-mode rows carry no native bind, so their
                // logical identity for the toggle/menu resolver is
                // this reply's view per output, never a native read.
                if (state.ownedMode) {
                    state.workspaceViews.clear();
                    for (const { out, view } of value.reply.outputs) {
                        if (view !== "") {
                            state.workspaceViews.set(out, view);
                        }
                    }
                }
                // No host-local sole-close clear arm: a null
                // focusRequest means leave focus alone. The core
                // mints (or withholds) the sole-close clear itself,
                // behind its fullscreen and intent fences.
                // Every reply-dependent native write funnels
                // through this one apply (tiling/state/born-clear
                // targets, the selection-lane focus spend, view
                // activation, and the presentation accept behind
                // it); bindings publication above already landed,
                // which is the contract order (publish, then
                // writes). Owned mode routes the whole block
                // through the intent gate: it runs synchronously
                // only when no intent write is owed, else it is
                // held until the write lands (or dropped stale,
                // with a recapture).
                const runApply = (): "apply" | "member-only" | "phased" | "stale" | null => {
                    let result: "apply" | "member-only" | "phased" | "stale" | null = null;
                    result = applyOutcome(state, value.reply, snapshot);
                    if (result === "phased" || result === "stale") {
                        // Owned phase 1 only uninhibited arrivals:
                        // presentation accepts once, after phase 2
                        // lands its writes (runOwnedPhase2). A stale
                        // carry abort retired authority mid-turn:
                        // the fresh capture scheduled there owns
                        // the next accept, so no tail write rides
                        // the dead reply.
                        return result;
                    }
                    armWaylandWake(state);
                    state.presentation?.acceptReply(value.reply);
                    return result;
                };
                let followup: "apply" | "member-only" | "phased" | "stale" | null = null;
                if (state.ownedMode === true && state.intentGate === null) {
                    // Defence in depth (the binder/capture guards
                    // already fail closed before any capture):
                    // owned mode never applies ungated.
                    return "break";
                }
                if (state.ownedMode === true && state.intentGate !== null) {
                    const floorAtSubmit = state.client?.nativeInvalidFloor ?? "0";
                    let syncFollowup: "apply" | "member-only" | "phased" | "stale" | null = null;
                    // Set once submit returns: an apply the gate
                    // resumes later lands outside this round, so
                    // its receipt needs a covering capture wake
                    // (the in-flight ticket in runCapture covers a
                    // capture already running). The synchronous
                    // path keeps the in-loop continuation below.
                    let submitReturned = false;
                    const disposition = state.intentGate.submit(
                        value.reply.intentDesired,
                        (): void => {
                            const result = runApply();
                            if (!submitReturned) {
                                syncFollowup = result;
                            } else if (result !== null && result !== "phased") {
                                // A phased resume schedules its own
                                // follow-up capture from phase 2.
                                scheduleCaptureWake(state);
                            }
                        },
                        (): boolean => !state.disposed
                            && state.settingsGeneration === generation
                            && compareU64(state.client?.nativeInvalidFloor ?? floorAtSubmit, floorAtSubmit) <= 0,
                    );
                    submitReturned = true;
                    if (disposition !== "applied") {
                        // Held or dropped: the round ends here; the
                        // gate resumes or the next accepted reply
                        // re-enters.
                        return "break";
                    }
                    followup = syncFollowup;
                } else {
                    followup = runApply();
                }
                if (followup === "apply") {
                    return "continue";
                }
                if (followup === "member-only" && !memberFollowupSpent) {
                    // Deliver the no-call receipt once immediately; if the broker
                    // still holds the transfer, wait for a new event rather than spin.
                    memberFollowupSpent = true;
                    return "continue";
                }
                if (state.capturePending) {
                    // Spend the ticket only if another round can run.
                    // The caller spends proof tickets; finally replays
                    // any demand left at the round limit.
                    if (!proofCapture && round < MAX_CAPTURE_ROUNDS - 1) {
                        state.capturePending = false;
                    }
                    return "continue";
                }
                return "break";
            };
            if (disposition === "break") {
                break;
            }
            if (disposition === "commit" || disposition === "drainCommit") {
                if (outcome.status !== "ok") {
                    break;
                }
                const committed = commitReadyReply(outcome);
                if (disposition === "commit") {
                    if (committed === "continue") {
                        // A committed proof's ticket is spent by
                        // the continuation round it just bought;
                        // only the round-limit exit preserves it
                        // for the finally replay.
                        if (proofCapture && round < MAX_CAPTURE_ROUNDS - 1) {
                            state.capturePending = false;
                        }
                        continue;
                    }
                    break;
                }
                // A drain commit falls through: its follow-up -
                // apply, ticket, or break alike - is the next
                // round, which reselects the exact cut.
            }
            // Fresh retry, owed drain, post-drain attempt: all
            // belong to a later full round. On the final round,
            // preserve the ticket for the finally lane instead.
            if (round >= MAX_CAPTURE_ROUNDS - 1) {
                state.capturePending = true;
                break;
            }
            continue;
        }
    } catch (error) {
        void error;
        state.log.warn("event=capture-failed");
    } finally {
        state.captureInFlight = false;
        const captureTicketReady = state.capturePending && !state.disposed && !state.sleeping
            && !recoveryDisplayBlocked(state) && !hotplugGateBlocked(state);
        if (captureTicketReady && state.client === client && !client.bound && generation === state.settingsGeneration) {
            // The client can learn a correlated binding loss from a
            // reply the capture fence discards. Spend the same ticket
            // on the existing binder rather than waiting for another event.
            // An in-flight binder will pump capture on success unless
            // it is already waiting for this very capture to finish.
            state.capturePending = false;
            if (!state.bindInFlight || (binderOwnsCapture && !state.bindQueued)) {
                requestBind(state);
            }
        } else if (captureTicketReady && state.client !== null && state.client.bound
            && state.settingsAcceptedGeneration === state.settingsGeneration && state.pendingShowSettleCancel === null) {
            // Replay the queued capture unless a settle wait owns it.
            state.capturePending = false;
            void runCapture(state);
        } else if ((state.waylandWakeOwed || hasUnspentHeldEntry(state)) && !state.disposed && !state.sleeping && !recoveryDisplayBlocked(state)
            && state.client !== null && state.client.bound
            && state.settingsAcceptedGeneration === state.settingsGeneration) {
            // The owed wake survives every exit - capture/transport
            // failure, stale or rejected reply, no-apply, or a
            // throwing apply - not only the committed-apply path.
            // While fullscreen live armWaylandWake keeps the flag
            // and dispatches nothing; the next noteInvalid
            // re-drives it once fullscreen clears. An unspent
            // younger entry is likewise re-armed here when the
            // wake capture exited before a committed apply (its
            // own apply never ran to arm it): still bounded, as
            // armWaylandWake only arms for entries whose single
            // wake has not fired - a spent entry whose capture
            // failed gets no second retry.
            armWaylandWake(state);
        }
    }
}

// Detailed form: phase 2 needs the outcome itself (state/view
// writes, focus disposition, member/creation receipts) and
// whether the apply threw, none of which the continuation
// enum carries. The enum wrapper below keeps every other
// call site unchanged.
function runSyncApplyOutcomeDetailed(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
    host: ApplyHost,
): { result: "apply" | "member-only" | null; outcome: ApplyOutcome | null; threw: boolean } {
    try {
        const observedByWin = new Map(snapshot.windows.map((w) => [w.win, w] as const));
        // Arm the own-advance note for exactly this synchronous
        // dispatch, and only for a focus request our own
        // dispatched command minted (explicit-command): a
        // transition landing on that target is our own move.
        // Automatic-admission, focus-follows-cursor, and
        // positive-close requests arm nothing, so their
        // landings break the epoch like external transitions.
        state.ownFocusExpectation = reply.focusRequest?.kind === "window" && reply.focusRequest.cause === "explicit-command"
            ? reply.focusRequest.target
            : null;
        const request = reply.focusRequest ?? null;
        const deadline = host.ownedMode === true && request !== null ? ownedFocusDeadlineDisposition(state, request.id) : undefined;
        const cutFocusIntact = snapshot.focusEpoch === undefined
            || snapshot.focusEpoch === readLiveFocusStamp(state).epoch;
        const outcome = applyWorldReply(deadline === undefined ? host : { ...host, ownedFocusDeadline: deadline }, reply, observedByWin, state.scope.length > 0, snapshot.focusedGlobal, cutFocusIntact);
        state.ownFocusExpectation = null;
        if (outcome.deferredOverview) {
            // Nothing actuated: no continuation is licensed.
            state.ownFocusAdvance = null;
            state.log.debug("event=apply-deferred-overview");
            return { result: null, outcome, threw: false };
        }
        // Only a post-write read-back proving the target
        // foreground earns the continuation, pinned as the
        // feedback's own pre->post pair, and only when the
        // feedback is the called disposition of this reply's
        // explicit-command focus request (the cause gate is
        // load-bearing: selection-lane stamps every cause's
        // feedback with the request id alike, so automatic
        // admission, FFC, and positive-close feedback would
        // match on id alone): anything else (no request,
        // refused, not-called, called-but-unproved, same-post
        // coincidence, or a notify that landed during dispatch
        // without proved read-back) leaves no advance to
        // spend, so pre-advance stamps break instead of riding
        // a signal-seeded guess.
        const feedback = outcome.focusFeedback;
        if (state.ownedMode === true && !outcome.stopped) {
            finishOwnedFocusApply(state, request, feedback?.disposition.kind, () => structuralInvalid(state), outcome.focusDeadlineSpent, outcome.focusDeadlineAlreadyFocused === true);
            noteOwnedFocusLateReadiness(state);
        }
        if (feedback !== null && request !== null && request !== undefined && feedback.id === request.id
            && request.cause === "explicit-command" && feedback.disposition.kind === "called"
            && feedback.foregroundProven === true && feedback.post !== null && feedback.post === feedback.target) {
            state.ownFocusAdvance = { from: feedback.pre, to: feedback.post };
        } else {
            state.ownFocusAdvance = null;
        }
        mergeRetained(state, outcome);
        // Owned member receipts name their logical preimage
        // from the last applied reply (the current reply already
        // commits a mover to its target): publish this reply's
        // homes only after its apply consumed the previous ones.
        // Replace, never merge: a reply's rows are the full
        // managed inventory (core publishes held, minimized and
        // mover rows explicitly, never silent absence), so a
        // missing row is a closed window whose stale home must
        // not survive as a later receipt preimage.
        if (state.ownedMode === true) {
            state.replyHomes.clear();
            for (const row of reply.windows) {
                state.replyHomes.set(row.win, { out: row.out, ws: row.ws });
            }
        }
        if (outcome.frames.length > 0 || outcome.states.length > 0 || outcome.views.length > 0 || outcome.focusFeedback !== null) {
            return { result: "apply", outcome, threw: false };
        }
        // L1: creation receipts (refused/threw appends emit no native
        // event) get the same immediate follow-up as member receipts
        // instead of stalling until an unrelated native event.
        return { result: outcome.members.length > 0 || outcome.creations.length > 0 ? "member-only" : null, outcome, threw: false };
    } catch (error) {
        void error;
        // A throw after a landed notify must not leave any
        // continuation behind: without proved feedback there is
        // no licence, however the transition was observed.
        state.ownFocusExpectation = null;
        state.ownFocusAdvance = null;
        state.log.warn("event=apply-failed");
        return { result: null, outcome: null, threw: true };
    }
}

function runSyncApplyOutcome(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
    host: ApplyHost,
): "apply" | "member-only" | null {
    return runSyncApplyOutcomeDetailed(state, reply, snapshot, host).result;
}

// Cancel a pending owned phase 2: bump the epoch (the resume
// recheck's second fence) and remove its redraw later.
function cancelOwnedPhase2(state: RuntimeState): void {
    state.ownedPhaseEpoch += 1;
    const cancel = state.ownedPhase2Cancel;
    state.ownedPhase2Cancel = null;
    try {
        cancel?.();
    } catch (error) {
        void error;
    }
}

// Proven-exclusion release: core's release lane needs a homed,
// represented window, so observe-excluded ledger windows (and
// dialogs of excluded roots) strand without this. Reply-turn
// only, never the signal turn; absence alone proves nothing.
function releaseExcludedLedgered(state: RuntimeState, snapshot: ObserveSnapshot): void {
    const visibility = state.visibility;
    // Ordinary releases wait for overview/grab to end, like arrivals.
    // Teardown and fatal releases use their own paths.
    if (visibility === null || ownedVisibilityDeferred(state) !== null) {
        return;
    }
    // Live proof first (liveness, then the exclusion predicate);
    // the snapshot scan runs only for a proven candidate, and a
    // closing/unmapped object never reaches a native show.
    const released = visibility.releaseLedgeredWhere((win): boolean => {
        if (!windowLivenessOk(win)) {
            return false;
        }
        if (!provenExcludedWindow(
            windowTypeFor(win).candidate,
            state.scope.length > 0 ? appIdFor(win) : null,
            state.scope,
        )) {
            return false;
        }
        const id = stableSequenceId(win);
        return id !== null && !snapshot.windows.some((w) => w.win === id);
    });
    if (released) {
        // No reply row carries an adapter-only release: owe one
        // follow-up capture so core observes the ownership change.
        scheduleCaptureWake(state);
    }
}

// Owned two-phase apply (section 5): a controlled visibility
// target splits the apply across one redraw. Phase 1 (inside
// the intent gate, so nothing writes before the intent write
// lands) uninhibits every arriving family; phase 2 runs at the
// next redraw's before-redraw later - deferred frames, focus
// spend, then the departing hides in one synchronous block -
// and ends with a follow-up capture only when something
// actually changed (progress-gated, see runOwnedPhase2).
// Converged replies - and replies without controlled
// visibility rows - keep the single synchronous path.
function applyOutcome(state: RuntimeState, reply: WorldReply, snapshot: ObserveSnapshot): "apply" | "member-only" | "phased" | "stale" | null {
    // Every newer owned reply supersedes a pending phase 2,
    // before the split decision: rows-less and held replies
    // included. Nothing is lost thereby - visibility, frame
    // and focus targets are level-triggered per reply, so the
    // newer reply re-derives whatever still applies; a held
    // row explicitly supersedes the older hide. Phase 2 itself
    // bypasses this entry (runSyncApplyOutcome direct), so it
    // cannot self-cancel.
    if (state.ownedMode === true) {
        cancelOwnedPhase2(state);
        retireOwnedFocusDeadline(state, reply.focusRequest ?? null);
    }
    if (state.ownedMode === true && state.visibilityArmed === true && state.visibility !== null) {
        releaseExcludedLedgered(state, snapshot);
        // Split on live ledger state, not row presence: core
        // republishes a controlled target for every window on
        // every publication, so row presence alone would phase
        // (and recapture) forever on a settled desktop. Phase
        // only when an arriving family is actually ledger-
        // hidden or a departing family is not yet hidden; a
        // converged reply takes the ordinary synchronous path.
        const visibility = state.visibility;
        const suppressedByUs = (win: WindowLike): boolean => {
            try {
                return visibility.isLedgered(win) === true;
            } catch (error) {
                void error;
                return false;
            }
        };
        let hasArrival = false;
        let hasDeparture = false;
        for (const row of reply.windows) {
            if (row.visibility === null || row.visibility === undefined
                || row.visibility_auth !== "controlled" || row.visibility_hold !== "") {
                continue;
            }
            const win = state.liveIndex.get(row.win) ?? null;
            if (win === null) {
                continue;
            }
            const suppressed = suppressedByUs(win);
            if (row.visibility.shown) {
                if (suppressed) {
                    hasArrival = true;
                    break;
                }
            } else if (!suppressed || visibility.isHeldNewcomer(win)) {
                // A newcomer hold is not yet a landed workspace hide.
                hasDeparture = true;
            }
        }
        if (hasArrival) {
            // A real arrival waits for the redraw split, whole
            // apply deferred under grab/overview as before.
            const deferredReason = ownedVisibilityDeferred(state);
            if (deferredReason !== null) {
                state.log.debug(`event=owned-apply-deferred reason=${deferredReason}`);
                return null;
            }
            return dispatchOwnedPhase1(state, reply, snapshot);
        }
        if (hasDeparture) {
            // Departure-only: nothing arriving waits on phase 1,
            // so no redraw split is needed. The overview fence
            // still defers the whole apply; under a grab the
            // ordinary apply gates carry unrelated updates while
            // the hide itself stays deferred.
            if (readOverviewVisible(state) !== false) {
                state.log.debug("event=owned-apply-deferred reason=overview");
                return null;
            }
            return dispatchOwnedDepartureOnly(state, reply, snapshot, ownedGrabActive(state));
        }
    }
    // Converged (or visibility-free) owned replies still carry:
    // shown groups gather before the writes that depend on them
    // being on the active workspace, hidden groups after this
    // apply has inhibited them. A gather licences one follow-up
    // round, where the next sweep proves zero writes.
    const carryCtx = buildCarryContext(state, snapshot, reply);
    const shown = carryOwnedFamilies(state, carryCtx, "shown");
    if (shown.stale) {
        scheduleCaptureWake(state);
        return "stale";
    }
    const result = runSyncApplyOutcome(state, reply, snapshot, applyHost(state));
    const post = carryOwnedFamilies(state, carryCtx, "post");
    if (post.stale) {
        scheduleCaptureWake(state);
        return "stale";
    }
    if ((shown.movedAny || post.movedAny) && result === null) {
        return "apply";
    }
    return result;
}

// The held/grab/overview predicate (section 5): while a native
// grab is active or the overview is not proved hidden, hides
// and shows wait. Convergence rides existing events only -
// grab-op-end wakes a capture, overview-hidden captures
// directly - so this never polls. Returns the defer reason.
function ownedGrabActive(state: RuntimeState): boolean {
    if (state.grabWindow !== null) {
        return true;
    }
    try {
        return state.inputTracker?.isGrabActive() === true;
    } catch (error) {
        void error;
        return true;
    }
}

function readOverviewVisible(state: RuntimeState): boolean | null {
    try {
        return applyHost(state).overviewVisible();
    } catch (error) {
        void error;
        return null;
    }
}

function ownedVisibilityDeferred(state: RuntimeState): string | null {
    if (ownedGrabActive(state)) {
        return "grab";
    }
    return readOverviewVisible(state) === false ? null : "overview";
}

// Native-workspace carry (sections 3-5): every managed window
// lives on the active native workspace, so a native switch (or a
// first start spread over native workspaces, or a window moved
// away by hand) is undone by gathering its group onto the active
// workspace. This runs only inside the intent-gated owned apply
// (the sync, departure-only and phase-2 paths below): the
// covering capture has already reported the original homeSeeds
// for core to consume, and the gate has accepted the durable
// intent, so the mutation can neither destroy a seed nor strand
// a stale stored home. The signal turn never moves a window.
//
// Exact Mutter 51.1 model (src/core/window.c): the public
// change_workspace moves the called window, every
// foreach_transient descendant, and every ancestor in its
// transient chain, unsticking each member before its equality
// check. The only call that provably reaches a whole native
// family is a call on the family root (find_root_ancestor),
// issued even when the root already sits on the target: a
// descendant call would miss siblings. The group judged and
// preflighted is exactly {root} plus foreach_transient(root);
// relatives Mutter's own enumeration cannot reach (for example
// override-redirect descendants, outside the DEFAULT display
// roster foreach_transient walks) are never touched by the call,
// so they never block the group either. Readability is judged
// on that affected set only: a member whose native root lookup,
// JS transient getter, or live workspace read is unreadable
// blocks its whole group (other groups proceed), as do excluded,
// pinned (proved, or pin-unproved where a primary-only secondary
// masks a user pin), fullscreen or unknown-fullscreen, held,
// and not-yet-inhibited hidden members. A skip blocks only its
// group, is re-judged from live facts on the next covering
// apply, and logs one debug line per group per reason. A refused
// call is attempted once per active target (no restore writes),
// and a group another actor keeps moving away is reported as a
// conflict and left alone until the active workspace changes.
//
// One context per apply turn is shared by the shown and post
// sweeps: roster, native-root groups, and snapshot/reply maps
// are built once; live workspace and active-workspace reads
// refresh per phase. The native traversal runs at most once per
// root per turn, and only for a root with a potential off-target
// member. Before every setter, and again after it returns (the
// setter emits workspace-changed synchronously, so handlers
// reenter inside the call), the sweep proves the same
// generation fence (disposed, settings generation, phase epoch)
// and the same live active-workspace identity established at
// phase start. Workspaces are compared by object identity,
// never index, so index compaction cannot strand a group. The
// native invalid floor is deliberately not a fence here: our
// own setters raise it through the workspace-changed handlers,
// and unrelated groups must not strand on our own signals. A
// retirement detected at either fence aborts the sweep with no
// further record writes and no caller apply writes; the caller
// schedules a fresh capture under the new authority.
const CARRY_MAX_REDISPLACEMENTS = 3;

type CarryPhase = "shown" | "post";

function carryRecord(state: RuntimeState, anchor: WindowLike): OwnedCarryRecord {
    let record = state.carryFamilies.get(anchor);
    if (record === undefined) {
        record = { redisplacements: 0, settledTarget: null, failedTarget: null, blockedTarget: null };
        state.carryFamilies.set(anchor, record);
    }
    return record;
}

function readCarryWorkspace(win: WindowLike, enumerated: ReadonlyArray<WorkspaceLike>): WorkspaceLike | null {
    try {
        const ws = win.get_workspace();
        return workspaceLivenessOk(ws, enumerated) ? ws : null;
    } catch (error) {
        void error;
        return null;
    }
}

interface CarryOutcome {
    movedAny: boolean;
    stale: boolean;
}

function carryIdle(): CarryOutcome {
    return { movedAny: false, stale: false };
}

interface CarryFence {
    disposed: boolean;
    settingsGeneration: number;
    ownedPhaseEpoch: number;
}

interface CarryGroup {
    root: WindowLike;
    rootInRoster: boolean;
    members: WindowLike[];
    affected: WindowLike[] | null;
    affectedReadable: boolean;
}

interface CarryContext {
    fence: CarryFence;
    manager: WorkspaceManagerLike;
    rosterList: WindowLike[];
    rosterSet: Set<WindowLike>;
    idOf: Map<WindowLike, string | null>;
    rootReadableOf: Map<WindowLike, boolean>;
    snapshotById: Map<string, ObservedWindowFact>;
    replyByWin: Map<string, WorldReply["windows"][number]>;
    groups: CarryGroup[];
}

function carryFenceOk(state: RuntimeState, fence: CarryFence): boolean {
    return state.disposed === fence.disposed
        && state.settingsGeneration === fence.settingsGeneration
        && state.ownedPhaseEpoch === fence.ownedPhaseEpoch;
}

function carryLiveActive(ctx: CarryContext): WorkspaceLike | null {
    try {
        return typeof ctx.manager.get_active_workspace === "function"
            ? ctx.manager.get_active_workspace()
            : null;
    } catch (error) {
        void error;
        return null;
    }
}

function carryStableId(ctx: CarryContext, win: WindowLike): string | null {
    let id = ctx.idOf.get(win);
    if (id === undefined) {
        try {
            id = stableSequenceId(win);
        } catch (error) {
            void error;
            id = null;
        }
        ctx.idOf.set(win, id);
    }
    return id;
}

// Latest-reply authority per logical (modal) family: the modal
// root's controlled row decides shown/hidden. No controlled
// root row means no authority to place the group.
function carryModalClass(ctx: CarryContext, row: ObservedWindowFact): "shown" | "hidden" | null {
    let current = row;
    const seen = new Set<string>([current.win]);
    while (current.modal === true && current.transientFor !== null) {
        const parent = ctx.snapshotById.get(current.transientFor);
        if (parent === undefined || seen.has(parent.win)) {
            return null;
        }
        seen.add(parent.win);
        current = parent;
    }
    const replyRow = ctx.replyByWin.get(current.win);
    if (replyRow === undefined || replyRow.visibility === null || replyRow.visibility === undefined
        || replyRow.visibility_auth !== "controlled" || replyRow.visibility_hold !== "") {
        return null;
    }
    return replyRow.visibility.shown === true ? "shown" : "hidden";
}

// The exact affected set for one root call: the root plus its
// foreach_transient descendants, computed at most once per root
// per turn and only for a potential off-active candidate. An
// absent or throwing traversal reads as unreadable (null);
// callers then skip the group without guessing its membership.
function carryAffected(group: CarryGroup): WindowLike[] | null {
    if (group.affected !== null) {
        return group.affectedReadable ? group.affected : null;
    }
    const seen = new Set<WindowLike>([group.root]);
    const list: WindowLike[] = [group.root];
    let readable = false;
    try {
        readable = compatForeachTransient(group.root, (win): boolean => {
            if (win !== null && typeof win === "object" && !seen.has(win)) {
                seen.add(win);
                list.push(win);
            }
            return true;
        });
    } catch (error) {
        void error;
        readable = false;
    }
    group.affectedReadable = readable;
    group.affected = readable ? list : [];
    return readable ? list : null;
}

// One context per apply turn, shared by the shown and post
// sweeps. Null when the entry gates defer or the roster/target
// reads fail (both phases then no-op, exactly as the former
// per-sweep entry guard did). Root grouping uses only the
// native find_root_ancestor probe; a window whose root lookup
// is unreadable forms its own singleton group and is judged
// again, fail-closed, if a candidate root's traversal reaches
// it. Carry records prune here, once per turn.
function buildCarryContext(
    state: RuntimeState,
    snapshot: ObserveSnapshot,
    reply: WorldReply,
): CarryContext | null {
    if (state.ownedMode !== true || state.visibilityArmed !== true || state.disposed
        || state.sleeping || state.hotplugPaused === true) {
        return null;
    }
    if (state.visibility === null || ownedVisibilityDeferred(state) !== null) {
        return null;
    }
    let rosterList: WindowLike[];
    let manager: WorkspaceManagerLike;
    try {
        const wins = global.display.list_all_windows();
        if (!Array.isArray(wins)) {
            return null;
        }
        rosterList = [...wins];
        manager = global.display.get_workspace_manager();
        const enumerated = listWorkspaces(manager);
        const target = enumerated !== null && typeof manager.get_active_workspace === "function"
            ? manager.get_active_workspace()
            : null;
        if (enumerated === null || !workspaceLivenessOk(target, enumerated)) {
            return null;
        }
    } catch (error) {
        void error;
        return null;
    }
    const fence: CarryFence = {
        disposed: state.disposed,
        settingsGeneration: state.settingsGeneration,
        ownedPhaseEpoch: state.ownedPhaseEpoch,
    };
    const snapshotById = new Map<string, ObservedWindowFact>();
    for (const row of snapshot.windows) {
        snapshotById.set(row.win, row);
    }
    const replyByWin = new Map<string, WorldReply["windows"][number]>();
    for (const row of reply.windows) {
        replyByWin.set(row.win, row);
    }
    const rosterSet = new Set<WindowLike>(rosterList);
    const idOf = new Map<WindowLike, string | null>();
    const rootReadableOf = new Map<WindowLike, boolean>();
    const groups: CarryGroup[] = [];
    const groupByRoot = new Map<WindowLike, CarryGroup>();
    for (const win of rosterList) {
        let id: string | null = null;
        try {
            id = stableSequenceId(win);
        } catch (error) {
            void error;
        }
        idOf.set(win, id);
        const rootRaw = compatFindRootAncestor(win);
        const readable = rootRaw !== null;
        rootReadableOf.set(win, readable);
        const root: WindowLike = readable ? rootRaw : win;
        let group = groupByRoot.get(root);
        if (group === undefined) {
            group = { root, rootInRoster: rosterSet.has(root), members: [], affected: null, affectedReadable: true };
            groupByRoot.set(root, group);
            groups.push(group);
        }
        group.members.push(win);
    }
    const ctx: CarryContext = {
        fence, manager, rosterList, rosterSet, idOf, rootReadableOf, snapshotById, replyByWin, groups,
    };
    // Prune records whose anchor left the captured inventory.
    for (const anchor of [...state.carryFamilies.keys()]) {
        const anchorId = carryStableId(ctx, anchor);
        if (anchorId === null || !snapshotById.has(anchorId)) {
            state.carryFamilies.delete(anchor);
        }
    }
    // The root of a skipped group can itself be excluded from capture.
    for (const root of state.carrySkipReasons.keys()) {
        if (!groupByRoot.has(root)) {
            state.carrySkipReasons.delete(root);
        }
    }
    return ctx;
}

function carryOwnedFamilies(
    state: RuntimeState,
    ctx: CarryContext | null,
    phase: CarryPhase,
): CarryOutcome {
    if (ctx === null) {
        return carryIdle();
    }
    if (!carryFenceOk(state, ctx.fence)) {
        return { movedAny: false, stale: true };
    }
    if (state.ownedMode !== true || state.visibilityArmed !== true
        || state.sleeping || state.hotplugPaused === true) {
        return carryIdle();
    }
    const visibility = state.visibility;
    if (visibility === null || ownedVisibilityDeferred(state) !== null) {
        return carryIdle();
    }
    // Live facts refresh per phase: the enumerated roster and
    // the active workspace identity are re-read now, and member
    // workspaces are read once into this phase's cache (the
    // post-setter landed reads below bypass the cache).
    let enumerated: WorkspaceLike[] | null = null;
    try {
        enumerated = listWorkspaces(ctx.manager);
    } catch (error) {
        void error;
        enumerated = null;
    }
    const phaseTargetRaw = enumerated !== null ? carryLiveActive(ctx) : null;
    if (enumerated === null || !workspaceLivenessOk(phaseTargetRaw, enumerated)) {
        return carryIdle();
    }
    const phaseTarget = phaseTargetRaw as WorkspaceLike;
    const liveCache = new Map<WindowLike, WorkspaceLike | null>();
    const wsOf = (win: WindowLike): WorkspaceLike | null => {
        let ws = liveCache.get(win);
        if (ws === undefined) {
            ws = readCarryWorkspace(win, enumerated as WorkspaceLike[]);
            liveCache.set(win, ws);
        }
        return ws;
    };
    for (const win of ctx.rosterList) {
        wsOf(win);
    }
    let movedAny = false;
    for (const group of ctx.groups) {
        if (!carryFenceOk(state, ctx.fence)) {
            return { movedAny, stale: true };
        }
        const root = group.root;
        const anchorId = carryStableId(ctx, root);
        const record = carryRecord(state, root);
        const skipGroup = (reason: string): void => {
            if (state.carrySkipReasons.get(root) !== reason) {
                state.carrySkipReasons.set(root, reason);
                try {
                    state.log.debug(`event=owned-carry-skipped win=${anchorId ?? "unknown"} reason=${reason}`);
                } catch (error) {
                    void error;
                }
            }
        };
        const settleGroup = (): void => {
            record.settledTarget = phaseTarget;
            record.failedTarget = null;
            if (record.blockedTarget === phaseTarget) {
                record.blockedTarget = null;
                record.redisplacements = 0;
            }
            state.carrySkipReasons.delete(root);
        };
        if (!group.rootInRoster) {
            // The native root lies outside the enumerated roster
            // (or the root lookup itself was unreadable and this
            // singleton claims itself): its affected set cannot
            // be proved, so the group never moves this turn.
            skipGroup("unreadable");
            continue;
        }
        // Cheap potential check over the root group: only a
        // group with a readable off-target member, or an
        // unreadable workspace read that might hide one, pays
        // for the exact native traversal below.
        const potentialOff = group.members.some((member) => {
            const ws = wsOf(member);
            return ws === null || ws !== phaseTarget;
        });
        if (!potentialOff) {
            settleGroup();
            continue;
        }
        const affected = carryAffected(group);
        if (affected === null) {
            skipGroup("unreadable");
            continue;
        }
        // Unreadable-class preflight over the exact affected
        // set, before any excluded judgement: liveness, native
        // root readability, live workspace readability, and the
        // JS transient getter. A throwing getter still leaves
        // the member in the native affected set - recognising
        // the throw is what keeps the root call from moving it
        // unpreflighted.
        let unreadable = false;
        for (const member of affected) {
            if (!windowLivenessOk(member)) {
                unreadable = true;
                break;
            }
            let rootReadable = ctx.rootReadableOf.get(member);
            if (rootReadable === undefined) {
                rootReadable = compatFindRootAncestor(member) !== null;
                ctx.rootReadableOf.set(member, rootReadable);
            }
            if (!rootReadable || wsOf(member) === null) {
                unreadable = true;
                break;
            }
            if (typeof member.get_transient_for !== "function") {
                unreadable = true;
                break;
            }
            try {
                // Throwability probe only (result unused): the
                // affected set is native-exact, so a closed or
                // live parent identity changes nothing here.
                member.get_transient_for();
            } catch (error) {
                void error;
                unreadable = true;
                break;
            }
        }
        if (unreadable) {
            skipGroup("unreadable");
            continue;
        }
        interface CarryMember { win: WindowLike; row: ObservedWindowFact }
        const members: CarryMember[] = [];
        let missingRow = false;
        for (const member of affected) {
            const memberId = carryStableId(ctx, member);
            const row = memberId !== null ? ctx.snapshotById.get(memberId) : undefined;
            if (row === undefined) {
                // A companion the capture does not carry (proven
                // non-candidate, out of scope, or a held row)
                // would be implicitly moved by the cascade.
                missingRow = true;
                break;
            }
            members.push({ win: member, row });
        }
        if (missingRow) {
            skipGroup("excluded");
            continue;
        }
        const offTarget = members.filter((member) => wsOf(member.win) !== phaseTarget);
        if (offTarget.length === 0) {
            // Every potential off-target member was outside the
            // native affected set; nothing needs to move.
            settleGroup();
            continue;
        }
        // Phase eligibility: the shown sweep (before this apply
        // writes frames/focus/hides) may implicitly move only
        // shown-classified companions; the post sweep also
        // allows hidden-classified companions already inhibited
        // by this apply. Anything else blocks the group silently
        // until a later phase or reply re-judges it.
        let eligible = true;
        for (const member of offTarget) {
            const cls = carryModalClass(ctx, member.row);
            if (phase === "shown") {
                if (cls !== "shown") {
                    eligible = false;
                    break;
                }
            } else if (cls === "shown") {
                continue;
            } else if (cls === "hidden") {
                let ledgered = false;
                try {
                    ledgered = visibility.isLedgered(member.win) === true;
                } catch (error) {
                    void error;
                }
                if (!ledgered) {
                    eligible = false;
                    break;
                }
            } else {
                eligible = false;
                break;
            }
        }
        if (!eligible) {
            continue;
        }
        // Whole-group preflight: every window the root call
        // would touch, including on-target companions (the call
        // unsticks before equality and cascades regardless).
        let preflightReason: string | null = null;
        for (const member of members) {
            let held = false;
            try {
                held = visibility.isHeldNewcomer(member.win) === true;
            } catch (error) {
                void error;
            }
            if (held) {
                preflightReason = "held";
                break;
            }
            if (state.grabWindow === member.win) {
                preflightReason = "grabbed";
                break;
            }
            if (member.row.fullScreen === true) {
                preflightReason = "fullscreen";
                break;
            }
            let liveFullscreen: unknown;
            let fullscreenReadable = typeof member.win.is_fullscreen === "function";
            if (fullscreenReadable) {
                try {
                    liveFullscreen = member.win.is_fullscreen();
                } catch (error) {
                    void error;
                    fullscreenReadable = false;
                }
            }
            if (!fullscreenReadable || (liveFullscreen !== true && liveFullscreen !== false)) {
                preflightReason = "fullscreen-unknown";
                break;
            }
            if (liveFullscreen === true) {
                preflightReason = "fullscreen";
                break;
            }
            if (member.row.alwaysOnAllWorkspaces === true) {
                preflightReason = "pinned";
                break;
            }
            let liveEffective: boolean | null = null;
            let stickyReadable = true;
            try {
                liveEffective = effectiveStickyOf(member.win);
            } catch (error) {
                void error;
                stickyReadable = false;
            }
            if (!stickyReadable) {
                preflightReason = "unreadable";
                break;
            }
            if (liveEffective === true) {
                // A masked pin (primary-only secondary: sticky
                // null) cannot prove the absence of a user pin,
                // which the cascade would silently unset.
                preflightReason = member.row.alwaysOnAllWorkspaces === null ? "pin-unproved" : "pinned";
                break;
            }
            let candidate: boolean | null = null;
            let candidateReadable = true;
            try {
                candidate = windowTypeFor(member.win).candidate;
            } catch (error) {
                void error;
                candidateReadable = false;
            }
            if (!candidateReadable) {
                preflightReason = "unreadable";
                break;
            }
            if (candidate === null) {
                preflightReason = "unreadable";
                break;
            }
            if (candidate !== true) {
                preflightReason = "excluded";
                break;
            }
            if (state.scope.length > 0) {
                let inScope = false;
                let scopeReadable = true;
                try {
                    inScope = windowMatchesScope(member.win, state.scope);
                } catch (error) {
                    void error;
                    scopeReadable = false;
                }
                if (!scopeReadable) {
                    preflightReason = "unreadable";
                    break;
                }
                if (!inScope) {
                    preflightReason = "excluded";
                    break;
                }
            }
        }
        if (preflightReason !== null) {
            skipGroup(preflightReason);
            continue;
        }
        if (record.blockedTarget !== null && record.blockedTarget === phaseTarget) {
            continue;
        }
        // A blocked record for a different target clears below,
        // with its failed target; judge refusal on that basis
        // before mutating anything.
        const failedNow = record.blockedTarget !== null ? null : record.failedTarget;
        if (failedNow === phaseTarget) {
            continue;
        }
        // Setter fence: same generation authority and same live
        // active-workspace identity as established this phase.
        if (!carryFenceOk(state, ctx.fence) || carryLiveActive(ctx) !== phaseTarget) {
            return { movedAny, stale: true };
        }
        if (record.blockedTarget !== null) {
            record.blockedTarget = null;
            record.redisplacements = 0;
            record.failedTarget = null;
        }
        if (record.settledTarget === phaseTarget) {
            record.redisplacements += 1;
            if (record.redisplacements >= CARRY_MAX_REDISPLACEMENTS) {
                record.blockedTarget = phaseTarget;
                try {
                    state.log.warn(`event=owned-carry-conflict win=${anchorId ?? "unknown"}`);
                } catch (error) {
                    void error;
                }
                continue;
            }
        }
        // One direct call, always on the root - even when the
        // root already sits on the target, where the public
        // fn's equality return still cascades to descendants.
        let called = false;
        if (typeof root.change_workspace === "function") {
            try {
                called = compatChangeWindowWorkspace(root, phaseTarget);
            } catch (error) {
                void error;
                called = false;
            }
        }
        // The setter reentered synchronously (workspace-changed
        // handlers run inside the call): re-prove authority and
        // target identity before any record write or landed
        // verdict. A retirement here strands writes only in the
        // orphaned record, so none are made.
        if (!carryFenceOk(state, ctx.fence) || carryLiveActive(ctx) !== phaseTarget) {
            return { movedAny, stale: true };
        }
        let landed = called;
        if (landed) {
            for (const member of members) {
                if (readCarryWorkspace(member.win, enumerated) !== phaseTarget) {
                    landed = false;
                    break;
                }
            }
        }
        if (!landed) {
            record.failedTarget = phaseTarget;
            try {
                state.log.warn(`event=owned-carry-refused win=${anchorId ?? "unknown"}`);
            } catch (error) {
                void error;
            }
            continue;
        }
        record.settledTarget = phaseTarget;
        record.failedTarget = null;
        state.carrySkipReasons.delete(root);
        movedAny = true;
    }
    return { movedAny, stale: false };
}

// Departure-only same-turn apply: with no arrival to show in
// phase 1, the departing hides ride this synchronous block
// after frames and the focus spend (the phase-2 host), so they
// need no redraw. Under a grab the hide itself stays deferred:
// the ordinary host applies unrelated updates through the
// native per-lane gates (the member lane still grab-holds) and
// the deferred flag keeps the stale-focus clear from firing on
// the not-yet-hidden target. The shared phase-2 progress
// accounting decides the single continuation: a landed
// departure (ledger diff) notifies, a refusal alone parks with
// no invented retry or receipt.
function dispatchOwnedDepartureOnly(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
    grabDeferred: boolean,
): "apply" | "stale" | null {
    const suppressedBefore = snapshotSuppressedByUs(state, reply);
    const frameAttemptsBefore = state.frameAttemptCounter;
    const host: ApplyHost = grabDeferred
        ? { ...applyHost(state), ownedVisibilityDeferred: true }
        : { ...applyHost(state), ownedFocusAfterFrames: true };
    const carryCtx = buildCarryContext(state, snapshot, reply);
    const shown = carryOwnedFamilies(state, carryCtx, "shown");
    if (shown.stale) {
        scheduleCaptureWake(state);
        return "stale";
    }
    const detailed = runSyncApplyOutcomeDetailed(state, reply, snapshot, host);
    const post = carryOwnedFamilies(state, carryCtx, "post");
    if (post.stale) {
        scheduleCaptureWake(state);
        return "stale";
    }
    return ownedVisibilityProgress(state, suppressedBefore, frameAttemptsBefore, detailed, false) || shown.movedAny || post.movedAny ? "apply" : null;
}

function dispatchOwnedPhase1(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
): "apply" | "member-only" | "phased" | "stale" | null {
    const visibility = state.visibility;
    if (visibility === null) {
        return runSyncApplyOutcome(state, reply, snapshot, applyHost(state));
    }
    const factByWin = new Map(snapshot.windows.map((w) => [w.win, w] as const));
    const suppressedByUs = (win: WindowLike): boolean => {
        try {
            return visibility.isLedgered(win) === true;
        } catch (error) {
            void error;
            return false;
        }
    };
    const arrivingWins: Array<{ id: string; win: WindowLike; wasSuppressed: boolean }> = [];
    let showFailed = false;
    for (const row of reply.windows) {
        if (row.visibility?.shown !== true || row.visibility_auth !== "controlled" || row.visibility_hold !== "") {
            continue;
        }
        const fact = factByWin.get(row.win);
        const win = state.liveIndex.get(row.win) ?? null;
        if (fact === undefined || win === null) {
            continue;
        }
        arrivingWins.push({ id: row.win, win, wasSuppressed: suppressedByUs(win) });
        try {
            if (visibility.showFamilyContaining(win) !== true) {
                showFailed = true;
            }
        } catch (error) {
            void error;
            showFailed = true;
        }
    }
    if (showFailed) {
        state.log.warn("event=owned-show-failed");
    }
    // Phase-1 progress (any family actually released) rides
    // the phase-2 closure: it licences exactly one follow-up
    // capture after phase 2 so core observes the shows. A
    // show that released nothing adds no wake of its own.
    const phase1Progress = arrivingWins.some((entry) => entry.wasSuppressed && !suppressedByUs(entry.win));
    scheduleOwnedPhase2(state, reply, snapshot, phase1Progress);
    return "phased";
}

function scheduleOwnedPhase2(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
    phase1Progress: boolean,
): void {
    cancelOwnedPhase2(state);
    const epoch = state.ownedPhaseEpoch;
    const generation = state.settingsGeneration;
    const floorAtPhase1 = state.client?.nativeInvalidFloor ?? "0";
    let fired = false;
    let cancel: (() => void) | null = null;
    const runPhase2 = (): boolean => {
        if (fired) {
            return false;
        }
        fired = true;
        if (state.ownedPhase2Cancel === cancel) {
            state.ownedPhase2Cancel = null;
        }
        runOwnedPhase2(state, reply, snapshot, epoch, generation, floorAtPhase1, phase1Progress);
        return false;
    };
    try {
        cancel = scheduleBeforeRedraw(global.display, runPhase2);
    } catch (error) {
        void error;
        cancel = null;
    }
    if (cancel === null) {
        // No laters API on this host: an idle later still puts
        // phase 2 after the current synchronous pass. Owned
        // mode requires the probed GNOME 50+ surface, so this
        // is only a defensive fallback.
        const idleId = GLib.idle_add(GLib.PRIORITY_DEFAULT, (): boolean => runPhase2());
        cancel = (): void => {
            try {
                GLib.source_remove(idleId);
            } catch (error) {
                void error;
            }
        };
    }
    state.ownedPhase2Cancel = cancel;
}

// Ledger membership of every controlled-visibility window,
// snapshotted before an owned apply so the progress accounting
// below can diff it afterwards. Unreadable reads as not
// suppressed, matching the dispatch split.
function snapshotSuppressedByUs(state: RuntimeState, reply: WorldReply): Map<string, boolean> {
    const suppressedBefore = new Map<string, boolean>();
    const visibility = state.visibility;
    if (visibility === null) {
        return suppressedBefore;
    }
    for (const row of reply.windows) {
        if (row.visibility === null || row.visibility === undefined
            || row.visibility_auth !== "controlled" || row.visibility_hold !== "") {
            continue;
        }
        const win = state.liveIndex.get(row.win) ?? null;
        if (win === null) {
            continue;
        }
        let suppressed = false;
        try {
            suppressed = visibility.isLedgered(win) === true;
        } catch (error) {
            void error;
            suppressed = false;
        }
        suppressedBefore.set(row.win, suppressed);
    }
    return suppressedBefore;
}

// The follow-up decision shared by phase 2 and same-turn
// departure-only applies: phase-1 progress, a frame-attempt
// counter diff (advances per attempted write; vetoes never
// reach it), anything written (state/view attempts, frames),
// a focus actually called or a terminal deadline spend,
// a new member/creation receipt set (once-only bound via the
// stored signature, so a repeating receipt cannot spin), a
// ledger diff (a hide/show that landed), or an apply that
// threw (partial writes may have landed). A refused
// hide/show/focus with none of these parks: no retry and no
// receipt is invented, and the next native event or reply
// re-drives it.
function ownedVisibilityProgress(
    state: RuntimeState,
    suppressedBefore: Map<string, boolean>,
    frameAttemptsBefore: number,
    detailed: { result: "apply" | "member-only" | null; outcome: ApplyOutcome | null; threw: boolean },
    phase1Progress: boolean,
): boolean {
    let progress = phase1Progress || state.frameAttemptCounter !== frameAttemptsBefore || detailed.threw;
    if (!progress && detailed.outcome !== null) {
        const outcome = detailed.outcome;
        if (outcome.frames.length > 0 || outcome.states.length > 0 || outcome.views.length > 0) {
            progress = true;
        } else if (outcome.focusFeedback?.disposition.kind === "called"
            || (outcome.focusFeedback !== null
                && state.ownedFocusDeadline.wait?.spent === true
                && state.ownedFocusDeadline.wait.id === outcome.focusFeedback.id)) {
            progress = true;
        } else if (outcome.members.length > 0 || outcome.creations.length > 0) {
            const receiptKey = JSON.stringify([outcome.members, outcome.creations]);
            if (receiptKey !== state.ownedPhase2ReceiptKey) {
                state.ownedPhase2ReceiptKey = receiptKey;
                progress = true;
            }
        }
    }
    if (!progress) {
        const visibility = state.visibility;
        if (visibility !== null) {
            for (const [winId, wasSuppressed] of suppressedBefore) {
                const win = state.liveIndex.get(winId) ?? null;
                if (win === null) {
                    continue;
                }
                let suppressed = false;
                try {
                    suppressed = visibility.isLedgered(win) === true;
                } catch (error) {
                    void error;
                    suppressed = false;
                }
                if (suppressed !== wasSuppressed) {
                    progress = true;
                    break;
                }
            }
        }
    }
    return progress;
}

function runOwnedPhase2(
    state: RuntimeState,
    reply: WorldReply,
    snapshot: ObserveSnapshot,
    epoch: number,
    generation: number,
    floorAtPhase1: string,
    phase1Progress: boolean,
): void {
    // Freshness recheck at resume: disable, a generation fence
    // or any native invalidation past the phase-1 watermark
    // cancels the phase without writes. The epoch check drops
    // a phase a newer reply superseded; the dropped phase
    // still recaptures so core settles from fresh facts.
    const fresh = !state.disposed
        && state.ownedPhaseEpoch === epoch
        && state.settingsGeneration === generation
        && compareU64(state.client?.nativeInvalidFloor ?? floorAtPhase1, floorAtPhase1) <= 0;
    if (!fresh) {
        if (!state.disposed) {
            scheduleCaptureWake(state);
        }
        return;
    }
    const deferredReason = ownedVisibilityDeferred(state);
    if (deferredReason !== null) {
        state.log.debug(`event=owned-apply-deferred reason=${deferredReason}`);
        scheduleCaptureWake(state);
        return;
    }
    const host: ApplyHost = { ...applyHost(state), ownedFocusAfterFrames: true };
    // Progress snapshot for the follow-up decision (see
    // ownedVisibilityProgress): a phase 2 that changes none
    // of these must not recapture by itself.
    const suppressedBefore = snapshotSuppressedByUs(state, reply);
    const frameAttemptsBefore = state.frameAttemptCounter;
    let detailed: { result: "apply" | "member-only" | null; outcome: ApplyOutcome | null; threw: boolean } = { result: null, outcome: null, threw: false };
    const carryCtx = buildCarryContext(state, snapshot, reply);
    const shown = carryOwnedFamilies(state, carryCtx, "shown");
    if (shown.stale) {
        scheduleCaptureWake(state);
        return;
    }
    detailed = runSyncApplyOutcomeDetailed(state, reply, snapshot, host);
    const post = carryOwnedFamilies(state, carryCtx, "post");
    if (post.stale) {
        scheduleCaptureWake(state);
        return;
    }
    const phase2Progress = ownedVisibilityProgress(state, suppressedBefore, frameAttemptsBefore, detailed, phase1Progress) || shown.movedAny || post.movedAny;
    try {
        armWaylandWake(state);
    } catch (error) {
        void error;
    }
    try {
        state.presentation?.acceptReply(reply);
    } catch (error) {
        void error;
    }
    // Follow-up capture only when something actually
    // changed (see the progress snapshot above); a no-
    // progress phase 2 parks here and retries on the next
    // native event or reply instead of spinning redraws.
    if (phase2Progress) {
        scheduleCaptureWake(state);
    }
}

// Synchronous structural fence: retained presentation hides now
// (focus/view/eligibility/membership changed under it) and the
// paired invalidation schedules the fresh covering capture.
export function structuralInvalid(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    state.structuralCounter += 1;
    try {
        state.presentation?.invalidate();
    } catch (error) {
        void error;
    }
    noteInvalid(state, { structural: true });
}

// Floor-only invalidation fence for grab-op-begin: advance the
// native-invalidation watermark so a reply sent before the grab
// lands stale, but start no capture here. The coalesced wake
// sends the covering capture: already armed by the started row
// on the normal path, armed here on begun-but-rowless paths
// (unresolvable token, unreadable frame, dropped row). A wake
// firing mid-flight tickets in runCapture, so it is not lost.
// Guards mirror noteInvalid; raising the floor alone would be
// harmless in those states, but their wakes are parked anyway.
export function raiseInvalidFloor(state: RuntimeState): void {
    if (state.disposed || state.sleeping || recoveryDisplayBlocked(state)) {
        return;
    }
    const watermark = advanceCounter(state, "invalid");
    state.client?.noteNativeInvalid(watermark);
    scheduleCaptureWake(state);
}

export function noteInvalid(state: RuntimeState, opts?: { readonly structural?: boolean }): void {
    if (state.disposed || state.sleeping) {
        return;
    }
    const hadHotplugGate = state.hotplugPaused;
    if (hadHotplugGate && state.hotplugGateTimerId === null && state.displayConfig.kind === "ready") {
        const fresh = displayConfigFresh(state);
        clearHotplugGate(state);
        if (!fresh) {
            // A short roster would substitute fallback output IDs for
            // still-connected monitors. Allow it only on a fresh session.
            retireAuthority(state, "monitors-changed");
        }
    }
    // A positive current DisplayConfig completes a
    // disruptive-edge recovery: clear the debt before re-arming
    // so the fresh handshake may bind. Pending results stay
    // blocked and coalesce onto the in-flight fetch (epoch).
    const displayConfig = state.displayConfig;
    const configRecovered = state.awaitingRecoveryDisplayConfig && displayConfig.kind === "ready";
    if (configRecovered) {
        state.awaitingRecoveryDisplayConfig = false;
        // Wake topology proof: the fresh fetch must echo the
        // signature the sleep fence recorded, signal or no
        // signal. A delta with no gate standing replays the
        // full monitors gate (which refetches under the gate).
        // A delta under an already-standing gate (the wake
        // replay of an asleep signal) adds nothing: the gate
        // owns this recovery and the just-landed config is its
        // fresh config, so don't discard it for a redundant
        // refetch even if the expired gate just ended.
        const expectedTopology = state.sleepTopologySignature;
        state.sleepTopologySignature = null;
        if (expectedTopology !== null
            && !hadHotplugGate
            && displayConfigTopologySignature(displayConfig.rows) !== expectedTopology) {
            pauseHotplug(state);
            return;
        }
    }
    if (recoveryDisplayBlocked(state)) {
        // A transiently failed recovery fetch must not wedge
        // until the next disruptive edge: the next genuine
        // structural event re-arms exactly one bounded fetch
        // while the config is unavailable and none is active.
        // Ordinary invalidations (motion/geometry, and the
        // DisplayConfig finish itself, which arrives here
        // without the structural mark) never re-arm, so there
        // is no self-triggered or frame-frequency retry pump
        // and no idle timer - recovery stays event-driven
        // with the fresh-handshake debt intact throughout.
        if (opts?.structural === true && state.displayConfig.kind === "unavailable"
            && state.displayConfigCancellable === null) {
            beginRecoveryDisplayConfig(state);
        }
        return;
    }
    // Hotplug gate with an unproved config (unavailable,
    // zero rows, or a roster that does not cover the proved
    // monitor count): stay gated and mirror the recovery
    // branch above - only a genuine structural event re-arms
    // one fetch while none is active.
    if (hotplugGateBlocked(state)) {
        if (opts?.structural === true && state.displayConfigCancellable === null) {
            beginRecoveryDisplayConfig(state);
        }
        return;
    }
    if (configRecovered || hadHotplugGate) {
        // The roster can become fresh as Mutter catches up, even
        // after a short config paid the DisplayConfig debt.
        applyCapturePauseLane(state);
    }
    updateFullscreenSuspension(state);
    const client = state.client;
    const watermark = advanceCounter(state, "invalid");
    client?.noteNativeInvalid(watermark);
    if (client !== null && (!client.bound || state.settingsAcceptedGeneration !== state.settingsGeneration)) {
        // Failed/exhausted bind: this native event re-arms one bounded
        // binder sequence. Single-flight coalesces event storms; no
        // idle poll and no self-retry loop.
        requestBind(state);
        return;
    }
    void runCapture(state);
    armWaylandWake(state);
    void parkWaitWake(state);
}
