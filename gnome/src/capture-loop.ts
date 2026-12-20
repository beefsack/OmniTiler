// The observe -> capture -> apply loop and its bind lifecycle:
// capture wake scheduling, inline command submission, the
// capture-pause lane, pager/toggle command resolution against the
// accepted bindings, per-capture live-index and window wiring,
// retained/creation lane bookkeeping, bindAndPump recovery, the
// capture round itself, and the invalid/structural fences that
// schedule it. Command resolution lives here (not in
// workspace-bindings.ts) because both sinks enter the same bounded
// inline FIFO this module owns.

import GLib from "gi://GLib";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import { MAX_INLINE_COMMANDS, type WorldCreationAttempt, type WorldInlineCommandEntry, type WorldReply } from "../../ts/world-client/src/index";
import { buildReport, primaryOutputId, type BuildReportExtras, type RetainedAttempts } from "./report";
import { captureObservation, stableSequenceId, windowLivenessOk, windowMatchesScope, type ObserveSnapshot } from "./observe";
import { applyWorldReply, type DeferredCreationAttempt } from "./apply";
import { applyHost, shellHost } from "./shell-host";
import { boundLogicalWorkspaceId, publishWorkspaceBindings, workspaceBindingKey } from "./workspace-bindings";
import {
    MAX_BIND_ATTEMPTS,
    MAX_CAPTURE_ROUNDS,
    MAX_RETAINED_PER_LANE,
    advanceCounter,
    clearRetained,
    constNumber,
    gnomeCapabilities,
    gnomeIdentity,
    readWorkspaceGates,
    updateFullscreenSuspension,
    type RuntimeState,
} from "./runtime-state";
import type { GnomeWorldClient } from "./world-client";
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
    if (state.disposed || state.captureWakeId !== null) {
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

export function cancelCaptureWake(state: RuntimeState): void {
    if (state.captureWakeId === null) {
        return;
    }
    const id = state.captureWakeId;
    state.captureWakeId = null;
    try {
        GLib.source_remove(id);
    } catch (error) {
        void error;
    }
}

// Explicit shortcut submission: FIFO into the bounded inline
// queue, woken onto the next capture in press order. Refusal
// (disposed, queue at the shared inline cap) is reported to the
// binder, which fails the press closed through onFailed.
export function submitInlineCommand(state: RuntimeState, command: WorldInlineCommandEntry, token: string): boolean {
    if (state.disposed || state.commandQueue.length >= MAX_INLINE_COMMANDS) {
        state.log.warn(`shortcut submission refused token=${token}`);
        return false;
    }
    state.commandQueue.push(command);
    scheduleCaptureWake(state);
    return true;
}

// Effective binder pause: broker-proved lease pause OR the
// current settings generation not yet accepted. Recomputed on
// every lease delivery, bind acceptance, and bind exhaustion,
// so an acceptance unpauses from the recorded lease proof and
// an exhaustion re-pauses without losing that proof - the next
// event-driven bind (noteInvalid) re-arms recovery, and its
// acceptance unpauses again. No polling, no fresh unicast needed.
export function applyCapturePauseLane(state: RuntimeState): void {
    const paused = state.brokerCapturePaused || state.settingsAcceptedGeneration !== state.settingsGeneration;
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
}

export function setCapturePausedLane(state: RuntimeState, brokerPaused: boolean): void {
    state.brokerCapturePaused = brokerPaused;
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
            || state.client === null || !state.client.bound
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
        if (boundLogicalWorkspaceId(state, entry.out, entry.ws) !== entry.ws) {
            return false;
        }
        return submitInlineCommand(state, entry, "pager");
    } catch (error) {
        void error;
        return false;
    }
}

// Press-time target for toggle-workspace-tiling: the focused
// window's live membership when a window has focus, otherwise the
// active-workspace view on the primary output (the empty-workspace
// case). Both native reads are roster-proved by the apply host;
// the returned scope is always the core logical id joined through
// the accepted-reply binding snapshot, never a native id. Any
// unproved fact - dead generation, unaccepted settings, paused
// lane, unreadable focus, or an unbound native - fails closed.
export function resolveToggleWorkspaceTilingTarget(
    state: RuntimeState,
): { readonly out: string; readonly scope: string } | null {
    try {
        if (state.disposed
            || state.workspaceBindingsGeneration !== state.settingsGeneration
            || state.settingsAcceptedGeneration !== state.settingsGeneration
            || state.client === null || !state.client.bound
            || state.shortcutBinder?.isPaused === true) {
            return null;
        }
        const logicalOf = (out: string, native: string): string | null => {
            const logical = state.workspaceBindings.get(workspaceBindingKey(out, native));
            return logical === undefined || logical === "" ? null : logical;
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
            const scope = logicalOf(membership.out, membership.ws);
            return scope === null ? null : { out: membership.out, scope };
        }
        const view = host.readLiveView();
        if (view === null) {
            return null;
        }
        const scope = logicalOf(view.out, view.ws);
        return scope === null ? null : { out: view.out, scope };
    } catch (error) {
        void error;
        return null;
    }
}

// One fresh indexed roster per capture: enumerate once, prove
// liveness, index by canonical id. Apply resolution is O(1) against
// this snapshot -- no retained object is ever touched before this
// proof, and no per-window roster rescans happen.
export function buildLiveIndex(state: RuntimeState): boolean {
    state.liveIndex = new Map<string, WindowLike>();
    state.liveSet = new Set<WindowLike>();
    state.liveRosterIds = new Set<string>();
    let windows: WindowLike[] = [];
    try {
        windows = global.display.list_all_windows();
    } catch (error) {
        void error;
        return false;
    }
    if (!Array.isArray(windows)) {
        return false;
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
        if (!windowLivenessOk(win)) {
            continue;
        }
        state.liveIndex.set(id, win);
        state.liveSet.add(win);
        wireWindow(state, win);
    }
    return true;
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
    "notify::modal": true,
    "notify::wm-class": true,
};

const WINDOW_SIGNALS: ReadonlyArray<string> = [
    "unmanaging",
    "unmanaged",
    "position-changed",
    "size-changed",
    "workspace-changed",
    "notify::minimized",
    "notify::fullscreen",
    "notify::maximized-horizontally",
    "notify::maximized-vertically",
    "notify::above",
    "notify::modal",
    "notify::title",
    "notify::wm-class",
];

export function unwireWindow(state: RuntimeState, win: WindowLike): void {
    const disconnects = state.windowWiring.get(win);
    if (disconnects === undefined) {
        return;
    }
    state.windowWiring.delete(win);
    for (const disconnect of [...disconnects].reverse()) {
        disconnect();
    }
}

export function wireWindow(state: RuntimeState, win: WindowLike): void {
    if (state.disposed || state.windowWiring.has(win)) {
        return;
    }
    const disconnects: Array<() => void> = [];
    state.windowWiring.set(win, disconnects);
    for (const signal of WINDOW_SIGNALS) {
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
                }
                unwireWindow(state, win);
                structuralInvalid(state);
                return;
            }
            if (signal === "position-changed" || signal === "size-changed") {
                // Grab evidence only: the tracker itself fences to
                // the grabbed window and coalesces the row.
                state.inputTracker?.noteWindowMoved(win);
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
        const evicted = state.retained.creations.shift();
        if (evicted !== undefined) {
            // L2: an evicted receipt retires its spent-op fence with
            // it, never wedging the op until the next clearRetained.
            state.creationSpent.delete(evicted.op);
        }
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

function retireDelivered(state: RuntimeState, delivered: RetainedAttempts): void {
    state.retained.frames = state.retained.frames.filter((row) => !delivered.frames.includes(row));
    state.retained.members = state.retained.members.filter((row) => !delivered.members.includes(row));
    state.retained.views = state.retained.views.filter((row) => !delivered.views.includes(row));
    state.retained.states = state.retained.states.filter((row) => !delivered.states.includes(row));
    state.retained.creations = state.retained.creations.filter((row) => !delivered.creations.includes(row));
    for (const row of delivered.creations) {
        state.creationSpent.delete(row.op);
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
    if (client === null || !client.bound || state.waitParked || state.disposed
        || state.settingsAcceptedGeneration !== state.settingsGeneration) {
        return;
    }
    // Only the current wait task may clear or rearm the parked flag:
    // a superseded wait (newer epoch claimed, or disposed) stands down
    // without touching state a newer wait owns.
    const epoch = ++state.waitEpoch;
    const isCurrent = (): boolean => epoch === state.waitEpoch && !state.disposed;
    state.waitParked = true;
    try {
        const outcome = await client.waitWake();
        if (!isCurrent()) {
            return;
        }
        state.waitParked = false;
        if (outcome.status === "ok" && outcome.value.outcome === "wake") {
            await runCapture(state);
            if (isCurrent()) {
                void parkWaitWake(state);
            }
        } else if (outcome.status === "ok" && (outcome.value.outcome === "lease" || outcome.value.outcome === "superseded")) {
            void parkWaitWake(state);
        }
        // Failed waits stand down until a native event or planner appearance.
    } catch (error) {
        void error;
        if (isCurrent()) {
            state.waitParked = false;
        }
    }
}

// Baseline settings readiness: core latches ready only after a
// first accepted settings publication for the generation
// (pre-settings reports answer pre-ready and authorize nothing).
// The baseline rides alone - an empty values object the core
// backfills from its catalog defaults - so its acceptance never
// depends on the optional focus-follows-cursor key. Per-key
// diagnostics on the baseline (missing defaults) are expected and
// never fail the bind; transport, rejection, a non-accepted
// status, or a lost generation do.
async function publishBaselineSettings(
    state: RuntimeState, client: GnomeWorldClient, generation: number,
): Promise<boolean> {
    const outcome = await client.settings([]);
    if (state.disposed || generation !== state.settingsGeneration || !client.bound) {
        return false;
    }
    if (outcome.status !== "ok" || outcome.value.status !== "accepted") {
        state.log.warn("baseline settings refused");
        return false;
    }
    return true;
}

type FocusFollowsCursorPublishOutcome = "accepted" | "refused" | "lost";

// The optional focus-follows-cursor publication, isolated from
// baseline readiness: a per-key diagnostic, a whole-message
// refusal, or a transport failure disarms the tracker (no filter,
// no cursor facts) and reports "refused" - normal tiling proceeds
// on the baseline. A lost generation/bound state mid-flight
// reports "lost" instead, and callers must not capture under it.
async function publishFocusFollowsCursor(
    state: RuntimeState, client: GnomeWorldClient, generation: number,
): Promise<FocusFollowsCursorPublishOutcome> {
    const enabled = state.focusFollowsCursor;
    const outcome = await client.settings([["focusFollowsCursor", enabled]]);
    if (state.disposed || generation !== state.settingsGeneration || !client.bound) {
        return "lost";
    }
    if (outcome.status !== "ok" || outcome.value.status !== "accepted"
        || outcome.value.diagnostics.some(({ key }) => key === "focusFollowsCursor")) {
        state.log.warn("focus-follows-cursor settings refused");
        state.inputTracker?.setFocusFollowsCursor(false);
        return "refused";
    }
    state.focusFollowsCursorAccepted = enabled;
    state.inputTracker?.setFocusFollowsCursor(enabled && state.focusFollowsCursor);
    return "accepted";
}

async function bindClient(state: RuntimeState, client: GnomeWorldClient, generation: number): Promise<boolean> {
    const hs = await client.handshake();
    if (state.disposed || generation !== state.settingsGeneration) {
        return false;
    }
    if (hs.status !== "ok" || hs.value.gen === null) {
        state.log.warn(`handshake refused kind=${hs.status === "rejected" ? hs.kind : "transport"}`);
        return false;
    }
    if (!(await publishBaselineSettings(state, client, generation))) {
        return false;
    }
    // Baseline accepted: readiness is latched for this generation
    // whatever the optional key does next. A lost generation
    // mid-publication still fails the bind (never capture under
    // it); a refusal binds with the tracker disarmed.
    state.focusFollowsCursorAttemptedAtBind = true;
    if ((await publishFocusFollowsCursor(state, client, generation)) === "lost") {
        return false;
    }
    state.log.info(`bound gen=${hs.value.gen}`);
    return true;
}

// Entry-owned recovery: one serialized handshake+settings binder per
// state. requestBind is the only entry: concurrent callers (boot,
// planner appearance, capability change, native-event re-arm) queue
// exactly one follow-up instead of racing parallel handshakes. The
// queued follow-up drains only when the finished flight left the
// settings generation unaccepted or the client unbound.
export function requestBind(state: RuntimeState): void {
    if (state.disposed || state.client === null) {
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
    for (let attempt = 0; attempt < MAX_BIND_ATTEMPTS && !state.disposed; attempt += 1) {
        const gates = readWorkspaceGates(state);
        if (gates === null) {
            return;
        }
        const previous = state.workspaceGates;
        if (previous === null || gates[0] !== previous[0] || gates[1] !== previous[1]) {
            client.rebindCapabilities(gnomeIdentity(), gnomeCapabilities(gates[0], gates[1], state.pagerReady));
            state.workspaceGates = gates;
        }
        const generation = state.settingsGeneration;
        if (await bindClient(state, client, generation)) {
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
            // Baseline accepted for this generation: unpause from
            // the recorded broker lease proof (if any) before the
            // first capture, without waiting for a fresh unicast.
            applyCapturePauseLane(state);
            await runCapture(state);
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
        state.log.warn("bind exhausted; awaiting next event or planner appearance");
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

export async function runCapture(state: RuntimeState): Promise<void> {
    const client = state.client;
    // Never capture before the current settings generation was
    // accepted by a completed handshake+settings flight.
    if (client === null || state.captureInFlight || state.disposed || !client.bound
        || state.settingsAcceptedGeneration !== state.settingsGeneration) {
        if (state.captureInFlight) {
            state.capturePending = true;
        }
        return;
    }
    const generation = state.settingsGeneration;
    let memberFollowupSpent = false;
    // A bind flight that just attempted the optional publication
    // counts as this run's one attempt: consume its marker here so
    // the first post-bind capture never retries the same
    // divergence twice. The next native event's run retries once,
    // event-driven, with no timer.
    const ffcAttemptedAtBind = state.focusFollowsCursorAttemptedAtBind;
    state.focusFollowsCursorAttemptedAtBind = false;
    let ffcPublishAttempted = ffcAttemptedAtBind;
    state.captureInFlight = true;
    try {
        for (let round = 0; round < MAX_CAPTURE_ROUNDS && !state.disposed && generation === state.settingsGeneration; round += 1) {
            if (!ffcPublishAttempted && state.focusFollowsCursor !== state.focusFollowsCursorAccepted) {
                ffcPublishAttempted = true;
                const outcome = await publishFocusFollowsCursor(state, client, generation);
                if (outcome === "lost" || state.disposed || generation !== state.settingsGeneration || !client.bound) {
                    // Never capture under a lost generation.
                    break;
                }
                // "refused" proceeds: the tracker is disarmed and
                // the baseline readiness stands, so ordinary
                // tiling capture continues without the feature.
            }
            // Fresh tri-state gate validation before any projection:
            // the selector mode captured below must be the proved
            // bound mode. An unreadable or changed gate withholds
            // this capture (no guessed report) and rebinds - an
            // unreadable gate binds nothing until a later readable
            // event, a changed gate redeclares capabilities first.
            const freshGates = readWorkspaceGates(state);
            const boundGates = state.workspaceGates;
            if (freshGates === null || boundGates === null
                || freshGates[0] !== boundGates[0] || freshGates[1] !== boundGates[1]) {
                if (freshGates === null) {
                    state.log.debug("mutter workspace settings unreadable; capture withheld");
                } else {
                    state.log.warn("mutter workspace gates changed; capture withheld pending rebind");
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
            // An enumeration error fails closed: the emptied index
            // must never be read as a positive "all closed" claim.
            if (!buildLiveIndex(state)) {
                state.log.debug("window enumeration unreadable; capture held");
                break;
            }
            const presentationFence = state.presentation?.beginFence() ?? null;
            const snapshot = captureObservation(shellHost(state), state.scope, state.displayConfig);
            if (snapshot === null) {
                state.log.debug("observe unreadable");
                break;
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
            completePendingCreations(state, snapshot, primaryIndex);
            const delivered = snapshotRetained(state);
            // Gesture lane: the tracker FIFO head rides this capture
            // and is acked only on a ready reply (below); cursor
            // facts are sampled fresh at capture time, never cached
            // from motion events.
            const tracker = state.inputTracker;
            const pendingGesture: PendingGestureIngress | null = tracker?.pendingIngress() ?? null;
            let gestureExtras: BuildReportExtras | undefined;
            if (tracker !== null) {
                if (tracker.pendingOverflow) {
                    if (!state.gestureOverflowLogged) {
                        state.gestureOverflowLogged = true;
                        state.log.warn("gesture ingress overflow; newest rows dropped fail-closed");
                    }
                } else {
                    state.gestureOverflowLogged = false;
                }
                const facts = tracker.captureCursorFacts();
                gestureExtras = {
                    ...(pendingGesture !== null ? { gestureIngress: pendingGesture.row } : {}),
                    gestureBarrier: pendingGesture?.row.phase === "started"
                        || pendingGesture?.row.phase === "updated"
                        || tracker.isGrabActive(),
                    cursor: facts.cursor === null ? null : { x: facts.cursor[0], y: facts.cursor[1] },
                    cursorHit: facts.cursorHit !== "" ? facts.cursorHit : null,
                };
            }
            const presentationMaterial = state.presentation !== null && presentationFence !== null
                ? state.presentation.deriveIngress(snapshot, closed, presentationFence)
                : null;
            if (presentationMaterial !== null) {
                gestureExtras = { ...(gestureExtras ?? {}), presentation: presentationMaterial };
            }
            const inner = buildReport(snapshot, closed, delivered, primaryIndex, gestureExtras);
            if (inner === null) {
                state.log.warn("report encode refused");
                state.presentation?.invalidate();
                break;
            }
            // A pre-ready reply has not run the batch. A failed or
            // unproved result cannot be retried under a fresh source.
            const inlineBatch = state.commandQueue.slice(0, MAX_INLINE_COMMANDS);
            let outcome = await client.capture(inner, {
                nativeInvalid: String(state.invalidCounter),
                ...(inlineBatch.length > 0 ? { inlineCommands: inlineBatch } : {}),
            });
            if (state.disposed || generation !== state.settingsGeneration) {
                break;
            }
            if (outcome.status === "transport" && outcome.kind === "timeout") {
                outcome = await client.resendLastCapture();
                if (state.disposed || generation !== state.settingsGeneration) {
                    break;
                }
            }
            if (outcome.status !== "ok") {
                state.presentation?.invalidate();
                if (inlineBatch.length > 0) {
                    state.commandQueue.splice(0, inlineBatch.length);
                    state.log.warn(`inline batch failed n=${inlineBatch.length} kind=${outcome.kind}`);
                }
                break;
            }
            if (!outcome.value.reply.ready) {
                state.presentation?.invalidate();
                break;
            }
            const value = outcome.value;
            retireDelivered(state, delivered);
            acceptReport();
            if (pendingGesture !== null) {
                tracker?.acknowledgePending(pendingGesture);
                // Acking the last queued row drains the overflow
                // episode: the next saturation may log again.
                if (tracker !== null && !tracker.pendingOverflow) {
                    state.gestureOverflowLogged = false;
                }
            }
            if (inlineBatch.length > 0) {
                state.commandQueue.splice(0, inlineBatch.length);
                const results = value.reply.inlineResults ?? [];
                let failed = 0;
                for (const result of results) {
                    if (result.outcome === "failed") {
                        failed += 1;
                    }
                }
                if (failed > 0) {
                    state.log.warn(`inline commands failed n=${failed}/${inlineBatch.length}`);
                }
            }
            if (value.staleReply) {
                state.log.debug("capture stale; re-observe fresh");
                // No stale replay: the already-painted preview
                // stays until a fresh covering reply re-presents
                // it; writes and fences stay exactly as they were.
                continue;
            }
            // Accepted for bindings: ready, non-stale, and still in
            // the captured generation (the loop guard above). This
            // is the single publication point for logical ids; every
            // failed, unready, stale, or superseded reply broke or
            // continued before reaching it.
            publishWorkspaceBindings(state, value.reply.workspaces, generation);
            const followup = applyOutcome(state, value.reply, snapshot);
            state.presentation?.acceptReply(value.reply);
            if (followup === "apply") {
                continue;
            }
            if (followup === "member-only" && !memberFollowupSpent) {
                // Deliver the no-call receipt once immediately; if the broker
                // still holds the transfer, wait for a new event rather than spin.
                memberFollowupSpent = true;
                continue;
            }
            if (state.capturePending) {
                state.capturePending = false;
                continue;
            }
            break;
        }
    } catch (error) {
        void error;
        state.log.warn("capture failed");
    } finally {
        state.captureInFlight = false;
        if (state.capturePending && !state.disposed && state.client !== null && state.client.bound
            && state.settingsAcceptedGeneration === state.settingsGeneration) {
            state.capturePending = false;
            void runCapture(state);
        }
    }
}

function applyOutcome(state: RuntimeState, reply: WorldReply, snapshot: ObserveSnapshot): "apply" | "member-only" | null {
    try {
        const observedByWin = new Map(snapshot.windows.map((w) => [w.win, w] as const));
        const outcome = applyWorldReply(applyHost(state), reply, observedByWin, state.scope.length > 0);
        if (outcome.deferredOverview) {
            state.log.debug("apply deferred for overview");
            return null;
        }
        mergeRetained(state, outcome);
        if (outcome.frames.length > 0 || outcome.states.length > 0 || outcome.views.length > 0 || outcome.focusFeedback !== null) {
            return "apply";
        }
        // L1: creation receipts (refused/threw appends emit no native
        // event) get the same immediate follow-up as member receipts
        // instead of stalling until an unrelated native event.
        return outcome.members.length > 0 || outcome.creations.length > 0 ? "member-only" : null;
    } catch (error) {
        void error;
        state.log.warn("apply failed");
        return null;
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
    noteInvalid(state);
}

export function noteInvalid(state: RuntimeState): void {
    if (state.disposed) {
        return;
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
    void parkWaitWake(state);
}
