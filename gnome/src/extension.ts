// GNOME Shell extension entry (GNOME 48-51, Wayland only):
// enable/disable lifecycle, the observe -> capture -> apply loop over
// the shared v4 client, DisplayConfig output identity, native drag /
// focus-follows-cursor ingress, broker-gated shortcut binding, and
// fail-open teardown. No layout policy lives here: the broker/core
// owns every decision; this module only moves native facts up and
// core targets down, and every failure path hides nothing and closes
// nothing (windows stay visible and usable when disabled). Recovery
// is owned here (event-driven bindAndPump); the client stays
// primitive-only.

import Gio from "gi://Gio";
import GLib from "gi://GLib";
import Meta from "gi://Meta";
import Clutter from "gi://Clutter";
import Shell from "gi://Shell";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import Extension from "resource:///org/gnome/shell/extensions/extension.js";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import type {
    ApplicationIdentity,
    HostCapabilities,
    WorldCommand,
    WorldInlineCommandEntry,
    WorldReply,
} from "../../ts/world-client/src/index";
import { MAX_INLINE_COMMANDS } from "../../ts/world-client/src/index";
import { buildReport, primaryOutputId, type BuildReportExtras, type RetainedAttempts } from "./report";
import type { WorldCreationAttempt } from "../../ts/world-client/src/index";
import { GnomeWorldClient } from "./world-client";
import { createGioDbusTransport, type GnomeDbusTransport } from "./dbus-client";
import { GnomeInputTracker, type ActiveGrabFacts, type NativeActorLike, type PendingGestureIngress } from "./input";
import {
    GnomeShortcutBinder,
    type GnomeShortcutBinderOptions,
    type GnomeShortcutConstants,
} from "./shortcuts";
import { applyWorldReply, type ApplyHost, type DeferredCreationAttempt } from "./apply";
import { GnomeTopBarPager, type PagerWorkspaceSelectionEntry } from "./pager";
import {
    GnomePresentationAdapter,
    createNativePresentationPort,
    type PresentationAdapterPort,
} from "./presentation";
import { compatAppendWorkspace, compatIsWaylandCompositor, compatRemoveWorkspace, readFrameRect, readMaximized } from "./compat";
import {
    appIdFor,
    captureObservation,
    nativeStickyOf,
    normalizeScopeClassList,
    outputIdForConnector,
    readBakedScopeClass,
    stableSequenceId,
    windowLivenessOk,
    windowMatchesScope,
    workspaceLivenessOk,
    WorkspaceLifetimeIds,
    type DisplayConfigState,
    type ObserveSnapshot,
    type OutputIdentityRow,
    type ShellHost,
} from "./observe";
import { createOmnitilerLogger, silentLogger, type OmnitilerLogger } from "./log";

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

const MUTTER_SCHEMA = "org.gnome.mutter";
const DISPLAY_CONFIG_SERVICE = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_CONFIG_INTERFACE = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_CONFIG_PATH = "/org/gnome/Mutter/DisplayConfig";
const DISPLAY_CONFIG_TIMEOUT_MS = 2000; // Local compositor query; fall back to held identity rather than wait behind a stuck endpoint.
const MAX_BIND_ATTEMPTS = 3; // Bound startup/owner races without polling a missing planner.
const MAX_CAPTURE_ROUNDS = 32; // Bound nonconverging observe/apply feedback from a single event.
const MAX_RETAINED_PER_LANE = 1024; // Bound unacknowledged native feedback during transport failure.
const MUTTER_PREFS_IDLE_PRIORITY = 210; // G_PRIORITY_DEFAULT_IDLE (200) + 10: after Mutter's queued prefs reload.

export const GNOME_UNAVAILABLE_FACTS: ReadonlyArray<string> = [
    "privileged",
    "activationInhibited",
    "toolWindow",
    "owned",
    "executable",
    "processId",
    "activationPolicy",
    "layer",
    "shellSurface",
];

export function gnomeCapabilities(
    workspacesOnlyOnPrimary: boolean,
    dynamicWorkspaces: boolean,
    nonOverlayPager = false,
): HostCapabilities {
    return {
        hostOwned: true,
        equalCount: false,
        sharedNativeRoster: true,
        birthClear: true,
        nativeSelectorScope: workspacesOnlyOnPrimary ? "primary-only" : "all-outputs",
        windowSuppression: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager,
        nativeDynamicRoster: dynamicWorkspaces === true,
        unavailableFacts: [...GNOME_UNAVAILABLE_FACTS],
    };
}

export function gnomeIdentity(): ApplicationIdentity {
    return { appId: null, executable: null, processId: null };
}

interface RuntimeState {
    client: GnomeWorldClient | null;
    transport: GnomeDbusTransport | null;
    log: OmnitilerLogger;
    debugSettings: import("gi://Gio").SettingsLike | null;
    // The extension's own settings (same object as debugSettings):
    // shortcut strvs and the focus-follows-cursor gate read here,
    // never from foreign schemas.
    extensionSettings: import("gi://Gio").SettingsLike | null;
    mutterSettings: import("gi://Gio").SettingsLike | null;
    workspaceGates: readonly [primaryOnly: boolean, dynamic: boolean] | null;
    focusFollowsCursor: boolean;
    focusFollowsCursorAccepted: boolean | null;
    // True when the current bind flight already attempted the
    // optional focus-follows-cursor publication: the capture it
    // immediately precedes must not retry the same divergence a
    // second time (the next native event retries, once).
    focusFollowsCursorAttemptedAtBind: boolean;
    // Once-per-episode overflow diagnostic latch (input.ts drops
    // rows fail-closed when its bounded inbox saturates).
    gestureOverflowLogged: boolean;
    inputTracker: GnomeInputTracker | null;
    presentation: GnomePresentationAdapter | null;
    // Probed at enable before the client is constructed: the
    // declared nonOverlayPager capability rides this exact value
    // (and every later rebind) for the whole enable.
    pagerReady: boolean;
    shortcutBinder: GnomeShortcutBinder | null;
    // Broker-proved capture-pause lease state, as last delivered
    // by the joining/transition unicast. Starts true (unproved,
    // fail-closed) and is reset to true whenever lease proof is
    // lost (session loss, planner appearance). The binder lane
    // applies this AND-ed with current-generation settings
    // acceptance, so a lease proof landing before the baseline
    // accepts never puts live chords on an unaccepted bind.
    brokerCapturePaused: boolean;
    unwatchCapturePause: (() => void) | null;
    commandQueue: WorldInlineCommandEntry[];
    clutterFilterId: number | null;
    captureWakeId: number | null;
    grabWindow: WindowLike | null;
    grabUnmanaging: boolean;
    scope: readonly string[];
    displayConfig: DisplayConfigState;
    displayConfigEpoch: number;
    displayConfigCancellable: { cancel(): void } | null;
    outputs: OutputIdentityRow[];
    invalidCounter: number;
    // Structural-change watermark: focus/view/eligibility/membership
    // changes hide retained presentation synchronously and fence
    // any in-flight capture witness (ordinary geometry does not).
    structuralCounter: number;
    // Windows the shell has begun unmanaging: renderer joins refuse
    // them in O(1) without rescanning the display roster.
    unmanagedWindows: WeakSet<WindowLike>;
    frameAttemptCounter: number;
    adapterCounter: number;
    retained: RetainedAttempts;
    creationSpent: Set<string>;
    pendingCreations: DeferredCreationAttempt[];
    workspaceIds: WorkspaceLifetimeIds;
    liveIndex: Map<string, WindowLike>;
    liveSet: Set<WindowLike>;
    liveRosterIds: Set<string>;
    unmanagedIds: Set<string>;
    lastEmittedIds: string[];
    windowWiring: Map<WindowLike, Array<() => void>>;
    signalIds: Array<() => void>;
    capturePending: boolean;
    captureInFlight: boolean;
    waitParked: boolean;
    bindInFlight: boolean;
    bindQueued: boolean;
    settingsGeneration: number;
    settingsAcceptedGeneration: number;
    // (out, nativeBind) -> core logical workspace id, published only
    // from accepted WorldReply workspace rows and stamped with the
    // settings generation that accepted them. A stamp mismatch (new
    // generation or clear) fails the tiling-toggle resolver closed
    // until a fresh accepted reply republishes; a broker-only
    // pause retains the mapping (the lease gates capture, not
    // world authority).
    workspaceBindings: Map<string, string>;
    // Reverse proof for pager identities: (out, logicalId) pairs
    // derived once per publish from the final unambiguous live
    // forward map above (never a per-row rescan). Replaced and
    // cleared together with it, under the same generation stamp.
    workspaceBoundIdentities: Set<string>;
    workspaceBindingsGeneration: number;
    waitEpoch: number;
    disposed: boolean;
    lastObserved: ObserveSnapshot | null;
}

function createState(): RuntimeState {
    return {
        client: null,
        transport: null,
        log: silentLogger,
        debugSettings: null,
        extensionSettings: null,
        mutterSettings: null,
        workspaceGates: null,
        focusFollowsCursor: false,
        focusFollowsCursorAccepted: null,
        focusFollowsCursorAttemptedAtBind: false,
        gestureOverflowLogged: false,
        inputTracker: null,
        presentation: null,
        pagerReady: false,
        shortcutBinder: null,
        brokerCapturePaused: true,
        unwatchCapturePause: null,
        commandQueue: [],
        clutterFilterId: null,
        captureWakeId: null,
        grabWindow: null,
        grabUnmanaging: false,
        scope: [],
        displayConfig: { kind: "pending" },
        displayConfigEpoch: 0,
        displayConfigCancellable: null,
        outputs: [],
        invalidCounter: 0,
        structuralCounter: 0,
        unmanagedWindows: new WeakSet<WindowLike>(),
        frameAttemptCounter: 0,
        adapterCounter: 0,
        retained: { frames: [], members: [], views: [], states: [], creations: [], focus: [] },
        creationSpent: new Set<string>(),
        pendingCreations: [],
        workspaceIds: new WorkspaceLifetimeIds(),
        liveIndex: new Map<string, WindowLike>(),
        liveSet: new Set<WindowLike>(),
        liveRosterIds: new Set<string>(),
        unmanagedIds: new Set<string>(),
        lastEmittedIds: [],
        windowWiring: new Map<WindowLike, Array<() => void>>(),
        signalIds: [],
        capturePending: false,
        captureInFlight: false,
        waitParked: false,
        bindInFlight: false,
        bindQueued: false,
        settingsGeneration: 0,
        settingsAcceptedGeneration: -1,
        workspaceBindings: new Map<string, string>(),
        workspaceBoundIdentities: new Set<string>(),
        workspaceBindingsGeneration: -1,
        waitEpoch: 0,
        disposed: false,
        lastObserved: null,
    };
}

function clearRetained(state: RuntimeState): void {
    state.retained = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };
    state.creationSpent.clear();
    state.pendingCreations = [];
    // Queued explicit commands belong to the dead generation: they
    // must never ride a later bind as if freshly pressed.
    state.commandQueue = [];
    // The gesture inbox belongs to the dead generation too:
    // unacknowledged rows (including a finished grab's terminal
    // drop intent) are discarded, never replayed into the next
    // bind's first capture. A native grab still in flight is
    // retained by the tracker as a barrier only.
    state.inputTracker?.reset();
    state.gestureOverflowLogged = false;
    state.focusFollowsCursorAttemptedAtBind = false;
    state.workspaceBindings.clear();
    state.workspaceBoundIdentities.clear();
    state.workspaceBindingsGeneration = -1;
    // Generation loss: overlays strict-hide and the pager
    // projection clears with the retained lanes above.
    state.presentation?.dropGeneration();
}

function advanceCounter(state: RuntimeState, kind: "invalid" | "frame"): string {
    if (kind === "invalid") {
        state.invalidCounter += 1;
        return String(state.invalidCounter);
    }
    state.frameAttemptCounter += 1;
    return String(state.frameAttemptCounter);
}

// Tri-state Mutter bool read: null means the settings object is
// absent or the read failed/threw. Declaration sites refuse to bind
// on null (withhold workspace authority entirely rather than guess
// a capability from an unreadable gate); actuation gate reads fall
// back to the restrictive reading (primary-only true, dynamic
// true) so an unreadable gate can never permit a static-roster
// append against a live dynamic roster.
function readMutterBoolTri(state: RuntimeState, key: string): boolean | null {
    const settings = state.mutterSettings;
    if (settings === null) {
        return null;
    }
    try {
        const value = settings.get_boolean(key);
        return value === true ? true : value === false ? false : null;
    } catch (error) {
        void error;
        return null;
    }
}

function readMutterBool(state: RuntimeState, key: string): boolean {
    return readMutterBoolTri(state, key) ?? true;
}

// M1: both workspace-authority gates must be readable before any
// capability is declared or any bind is accepted. Unreadable (null
// settings object, throwing read, non-boolean) withholds authority:
// enable refuses outright and a later unreadable change invalidates
// the current generation without rebinding guessed capabilities.
function readWorkspaceGates(state: RuntimeState): RuntimeState["workspaceGates"] {
    const primaryOnly = readMutterBoolTri(state, "workspaces-only-on-primary");
    const dynamic = readMutterBoolTri(state, "dynamic-workspaces");
    return primaryOnly === null || dynamic === null ? null : [primaryOnly, dynamic];
}

function readExtensionBool(state: RuntimeState, key: string): boolean {
    try {
        return state.extensionSettings?.get_boolean(key) === true;
    } catch (error) {
        void error;
        return false;
    }
}

// Display time for the static-roster actuation calls (Meta GIR
// requires a timestamp argument): the display's current-time
// stamp, zero when unproved (Mutter treats 0 as no specific event).
function displayTimeNow(): number {
    try {
        const time = global.display.get_current_time();
        return Number.isSafeInteger(time) && time >= 0 ? time : 0;
    } catch (error) {
        void error;
        return 0;
    }
}

function constNumber(value: unknown, fallback: number): number {
    return typeof value === "number" && Number.isSafeInteger(value) ? value : fallback;
}

// The native foreground owns the pointer in fullscreen, including
// windows outside the tiler's scope. An unreadable read stays quiet.
function updateFullscreenSuspension(state: RuntimeState): void {
    const tracker = state.inputTracker;
    if (tracker === null || !state.focusFollowsCursor) {
        return;
    }
    let suspended = true;
    try {
        const focus = global.display.get_focus_window();
        suspended = focus !== null && focus?.is_fullscreen() !== false;
    } catch (error) {
        void error;
    }
    tracker.setFullscreenSuspended(suspended);
}

// The single capture-wake path shared by tracker wakes (gesture
// rows, FFC crossings) and explicit command submission: one
// coalesced GLib idle (priority DEFAULT, one-shot, return false).
// No timeout source exists anywhere in this lane, so idle hosts
// perform zero stage motion and zero writes.
function scheduleCaptureWake(state: RuntimeState): void {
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

function cancelCaptureWake(state: RuntimeState): void {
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
function submitInlineCommand(state: RuntimeState, command: WorldInlineCommandEntry, token: string): boolean {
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
function applyCapturePauseLane(state: RuntimeState): void {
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

function setCapturePausedLane(state: RuntimeState, brokerPaused: boolean): void {
    state.brokerCapturePaused = brokerPaused;
    applyCapturePauseLane(state);
}

export interface WorkspaceBindingsState {
    workspaceBindings: Map<string, string>;
    workspaceBoundIdentities: Set<string>;
    workspaceBindingsGeneration: number;
}

export function workspaceBindingKey(out: string, nativeBind: string): string {
    return `${out}\u0000${nativeBind}`;
}

// Publish the (out, nativeBind) -> logical-id snapshot from one
// accepted WorldReply. The snapshot replaces the previous one
// wholesale (reply rows are the full core mapping), rows without a
// native bind or a live existence prove nothing, and a key claimed
// by two different logical ids is dropped (ambiguous: fail closed
// for that cell rather than last-wins). Callers invoke this only
// for ready, non-stale replies in the current generation; failed,
// unready, stale, or superseded replies never reach here.
export function publishWorkspaceBindings(
    state: WorkspaceBindingsState,
    rows: readonly WorldReply["workspaces"][number][],
    generation: number,
): void {
    const next = new Map<string, string>();
    const conflicted = new Set<string>();
    for (const row of rows) {
        if (row.out === "" || row.bind === "" || row.id === "" || !row.exist) {
            continue;
        }
        const key = workspaceBindingKey(row.out, row.bind);
        if (conflicted.has(key)) {
            continue;
        }
        const prior = next.get(key);
        if (prior !== undefined && prior !== row.id) {
            next.delete(key);
            conflicted.add(key);
            continue;
        }
        next.set(key, row.id);
    }
    state.workspaceBindings = next;
    // Reverse (out, logicalId) proof derived once from the reply
    // rows gated by final forward-map equality: a row enters only
    // when the finished forward map still binds its exact native
    // cell to its logical id, so ambiguous native cells (dropped
    // above) fail closed for every claimant. The wire parser
    // already enforces unique (out, id); the identity conflict
    // branch keeps direct synthetic calls fail-closed too.
    // Bounded by the reply rows, replaced wholesale here, and
    // cleared with the forward authority in clearRetained.
    const boundIdentities = new Set<string>();
    const conflictedIdentities = new Set<string>();
    const identityNative = new Map<string, string>();
    for (const row of rows) {
        if (row.out === "" || row.bind === "" || row.id === "" || !row.exist) {
            continue;
        }
        const nativeKey = workspaceBindingKey(row.out, row.bind);
        if (next.get(nativeKey) !== row.id) {
            continue;
        }
        const identity = `${row.out}\u0000${row.id}`;
        if (conflictedIdentities.has(identity)) {
            continue;
        }
        const priorNative = identityNative.get(identity);
        if (priorNative !== undefined && priorNative !== nativeKey) {
            boundIdentities.delete(identity);
            conflictedIdentities.add(identity);
            continue;
        }
        identityNative.set(identity, nativeKey);
        boundIdentities.add(identity);
    }
    state.workspaceBoundIdentities = boundIdentities;
    state.workspaceBindingsGeneration = generation;
}

// The bound logical id for one rendered pager identity, or null
// when the accepted snapshot proves nothing for it. O(1) against
// the reverse proof publishWorkspaceBindings derived from the
// final unambiguous live bindings: unbound rows (no native bind),
// exiting rows (`exist` false, dropped at publish) and ambiguous
// cells (dropped at publish) are simply absent and fail closed.
// This proves the captured identity only; it never resolves a
// different target from it.
export function boundLogicalWorkspaceId(
    state: WorkspaceBindingsState,
    out: string,
    wsId: string,
): string | null {
    if (out === "" || wsId === "") {
        return null;
    }
    return state.workspaceBoundIdentities.has(`${out}\u0000${wsId}`) ? wsId : null;
}

// Pager activation sink: re-prove the captured proof (never
// retarget it), then enter the same bounded FIFO shortcuts use.
// Dead generation, unaccepted settings, an unbound capture lane,
// or a binding that no longer proves the exact captured (out,
// logical id) refuses fail-closed with nothing queued. The
// capture-pause lease gates shortcut capture only, so it does
// not gate pager clicks on the already-mounted panel surface.
function submitPagerWorkspaceSelection(state: RuntimeState, entry: PagerWorkspaceSelectionEntry): boolean {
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
function resolveToggleWorkspaceTilingTarget(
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

function installClutterFilter(state: RuntimeState): void {
    const tracker = state.inputTracker;
    if (tracker === null || state.clutterFilterId !== null) {
        return;
    }
    const stage = global.stage;
    if (stage === null || stage === undefined || typeof stage.get_actor_at_pos !== "function") {
        return;
    }
    try {
        const id = Clutter.Event.add_filter(stage, (event, actor) =>
            tracker.filterEvent(
                event as unknown as Parameters<GnomeInputTracker["filterEvent"]>[0],
                actor as unknown as Parameters<GnomeInputTracker["filterEvent"]>[1],
            ));
        if (typeof id === "number" && Number.isSafeInteger(id)) {
            state.clutterFilterId = id;
        }
    } catch (error) {
        void error;
    }
}

function removeClutterFilter(state: RuntimeState): void {
    if (state.clutterFilterId === null) {
        return;
    }
    const id = state.clutterFilterId;
    state.clutterFilterId = null;
    try {
        Clutter.Event.remove_filter(id);
    } catch (error) {
        void error;
    }
}

function createInputTracker(state: RuntimeState): GnomeInputTracker {
    return new GnomeInputTracker({
        resolveWindow: (nativeWindow: unknown): string | null => {
            if (nativeWindow === null || nativeWindow === undefined || typeof nativeWindow !== "object") {
                return null;
            }
            const win = nativeWindow as WindowLike;
            const id = stableSequenceId(win);
            if (id === null || !state.liveSet.has(win)) {
                return null;
            }
            if (state.scope.length > 0 && !windowMatchesScope(win, state.scope)) {
                return null;
            }
            return id;
        },
        samplePointer: (): readonly [number, number] | null => {
            try {
                if (typeof global.get_pointer !== "function") {
                    return null;
                }
                const point = global.get_pointer();
                if (!Array.isArray(point)) {
                    return null;
                }
                const x = point[0];
                const y = point[1];
                return typeof x === "number" && typeof y === "number"
                    && Number.isFinite(x) && Number.isFinite(y)
                    ? [x, y]
                    : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        pickActorAt: (x: number, y: number): NativeActorLike | null => {
            try {
                const stage = global.stage;
                if (stage === null || stage === undefined || typeof stage.get_actor_at_pos !== "function") {
                    return null;
                }
                const mode = constNumber(Clutter.PickMode.REACTIVE, 1);
                return stage.get_actor_at_pos(mode, x, y) as unknown as NativeActorLike | null;
            } catch (error) {
                void error;
                return null;
            }
        },
        isReleaseButton: (button: number): boolean => {
            if (button === 1) {
                return true;
            }
            try {
                return typeof Meta.prefs_get_mouse_button_resize === "function"
                    && button === Meta.prefs_get_mouse_button_resize();
            } catch (error) {
                void error;
                return false;
            }
        },
        onFilterWanted: (wanted: boolean): void => {
            if (wanted) {
                installClutterFilter(state);
            } else {
                removeClutterFilter(state);
            }
        },
        onWake: (): void => {
            scheduleCaptureWake(state);
        },
    });
}

function shortcutConstants(): GnomeShortcutConstants {
    const flags = Meta.KeyBindingFlags as { NONE?: unknown; IGNORE_AUTOREPEAT?: unknown } | undefined;
    const actions = Meta.KeyBindingAction as { NONE?: unknown } | undefined;
    const modes = Shell.ActionMode as { NORMAL?: unknown } | undefined;
    return {
        keyBindingFlagsNone: constNumber(flags?.NONE, 0),
        keyBindingIgnoreAutorepeat: constNumber(flags?.IGNORE_AUTOREPEAT, 16),
        actionModeNormal: constNumber(modes?.NORMAL, 1),
        keyBindingActionNone: constNumber(actions?.NONE, 0),
    };
}

function createShortcutBinder(state: RuntimeState): GnomeShortcutBinder | null {
    const wm = Main.wm as Partial<GnomeShortcutBinderOptions["wm"]> | undefined;
    if (wm === undefined || typeof wm.addKeybinding !== "function" || typeof wm.removeKeybinding !== "function") {
        state.log.warn("Main.wm keybinding surface unavailable; shortcuts unbound");
        return null;
    }
    const realWm = wm as GnomeShortcutBinderOptions["wm"];
    const settings = state.extensionSettings;
    if (settings === null) {
        state.log.warn("extension settings unavailable; shortcuts unbound");
        return null;
    }
    const binder = new GnomeShortcutBinder({
        wm: realWm,
        settings,
        display: {
            grabAccelerator: (accelerator: string, flags: number): number => {
                const display = global.display as { grab_accelerator?: unknown; ungrab_accelerator?: unknown };
                if (typeof display.grab_accelerator !== "function") {
                    throw new Error("grab_accelerator unavailable");
                }
                // Never acquire a grab whose release surface is
                // absent: the failure is known before the grab,
                // unlike afterwards, when it could be permanent.
                if (typeof display.ungrab_accelerator !== "function") {
                    throw new Error("ungrab_accelerator unavailable; refusing grab");
                }
                const grab = display.grab_accelerator as (a: string, f: number) => unknown;
                const id = grab.call(global.display, accelerator, flags);
                return typeof id === "number" && Number.isSafeInteger(id) && id >= 0 ? id : 0;
            },
            ungrabAccelerator: (actionId: number): boolean => {
                // False is a proved answer (no external grab for a
                // valid id); a missing surface, a throw, or a
                // non-boolean result is unknown and propagates for
                // the binder to retain and retry - never coerced.
                const display = global.display as { ungrab_accelerator?: unknown };
                if (typeof display.ungrab_accelerator !== "function") {
                    throw new Error("ungrab_accelerator unavailable");
                }
                const ungrab = display.ungrab_accelerator as (a: number) => unknown;
                const result = ungrab.call(global.display, actionId);
                if (result !== true && result !== false) {
                    throw new Error("ungrab_accelerator result unreadable");
                }
                return result;
            },
        },
        constants: shortcutConstants(),
        submitCommand: (command: WorldCommand, token: string): boolean =>
            submitInlineCommand(state, command, token),
        onFailed: (token: string): void => {
            state.log.warn(`shortcut press failed token=${token}`);
        },
        onRefused: (status): void => {
            state.log.warn(`shortcut refused token=${status.token} status=${status.status}`);
        },
        onUngrabFailed: (actionId): void => {
            state.log.warn(`shortcut ungrab failed actionId=${actionId}`);
        },
        env: {
            toggleWorkspaceTilingTarget: () => resolveToggleWorkspaceTilingTarget(state),
            readResizeSignature: (): string | null => {
                const snapshot = state.lastObserved;
                if (snapshot === null) {
                    return null;
                }
                const rows = snapshot.windows
                    .map((w) => `${w.win}@${w.out}/${w.nativeWs ?? "-"}`)
                    .join(",");
                return `${snapshot.focusedGlobal}|${rows}`;
            },
        },
        scheduleAfterNativeUpdate: (callback: () => void): (() => void) => {
            let id: number | null = null;
            try {
                const scheduled = GLib.idle_add(MUTTER_PREFS_IDLE_PRIORITY, (): boolean => {
                    id = null;
                    callback();
                    return false;
                });
                if (typeof scheduled === "number" && Number.isSafeInteger(scheduled)) {
                    id = scheduled;
                }
            } catch (error) {
                void error;
            }
            if (id === null) {
                callback();
                return (): void => undefined;
            }
            const scheduledId = id;
            return (): void => {
                try {
                    GLib.source_remove(scheduledId);
                } catch (error) {
                    void error;
                }
            };
        },
    });
    // The binder starts unpaused internally; sync it to the
    // fail-closed lease lane until the broker bootstrap or a lease
    // transition proves the actual pause state.
    binder.setCapturePaused(true);
    return binder;
}

interface MonitorManagerProbe {
    get_monitor_for_connector(connector: string): number;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

// The connector join lives on the backend monitor manager
// (global.backend.get_monitor_manager()), never on the display.
function backendMonitorManager(): MonitorManagerProbe | null {
    try {
        const backend = global.backend as { get_monitor_manager?: unknown } | null;
        if (backend === null || typeof backend !== "object" || typeof backend.get_monitor_manager !== "function") {
            return null;
        }
        const manager = (backend.get_monitor_manager as () => unknown)() as MonitorManagerProbe | null;
        if (manager === null || typeof manager !== "object" || typeof manager.get_monitor_for_connector !== "function") {
            return null;
        }
        return manager;
    } catch (error) {
        void error;
        return null;
    }
}

function monitorIndexForConnector(connector: string): number {
    const manager = backendMonitorManager();
    if (manager === null) {
        return -1;
    }
    try {
        const idx = manager.get_monitor_for_connector(connector);
        return Number.isSafeInteger(idx) && idx >= 0 ? idx : -1;
    } catch (error) {
        void error;
        return -1;
    }
}

function layoutMonitors(): ReadonlyArray<unknown> {
    try {
        const monitors = Main.layoutManager.monitors;
        return Array.isArray(monitors) ? monitors : [];
    } catch (error) {
        void error;
        return [];
    }
}

function enumeratedWorkspaces(): ReadonlyArray<WorkspaceLike> {
    try {
        const workspaces = global.display.get_workspace_manager().get_workspaces();
        return Array.isArray(workspaces) ? workspaces : [];
    } catch (error) {
        void error;
        return [];
    }
}

function shellHost(state: RuntimeState): ShellHost {
    return {
        display: global.display,
        layoutMonitors: layoutMonitors(),
        getOverviewVisible: (): boolean => {
            try {
                return Main.overview.visible === true;
            } catch (error) {
                void error;
                return false;
            }
        },
        monitorForConnector: (connector: string): number => monitorIndexForConnector(connector),
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> => enumeratedWorkspaces(),
        workspaceIdOf: (ws: WorkspaceLike): string => state.workspaceIds.idFor(ws),
        // Projection reuses the proved bound gates: runCapture
        // validates a fresh tri-state read equals the bound pair
        // before captureObservation may project, so the selector
        // is never guessed here. Actuation reads in applyHost
        // keep their own strict fresh reads and fallbacks.
        workspacesOnlyOnPrimary: state.workspaceGates !== null
            ? state.workspaceGates[0]
            : readMutterBool(state, "workspaces-only-on-primary"),
        log: state.log,
    };
}

// One fresh indexed roster per capture: enumerate once, prove
// liveness, index by canonical id. Apply resolution is O(1) against
// this snapshot -- no retained object is ever touched before this
// proof, and no per-window roster rescans happen.
function buildLiveIndex(state: RuntimeState): boolean {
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

function resolveWindowLive(state: RuntimeState, winId: string): WindowLike | null {
    const win = state.liveIndex.get(winId);
    if (win === undefined || !windowLivenessOk(win)) {
        return null;
    }
    return win;
}

type SignalTarget = {
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
};

function connectSafe(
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

function unwireWindow(state: RuntimeState, win: WindowLike): void {
    const disconnects = state.windowWiring.get(win);
    if (disconnects === undefined) {
        return;
    }
    state.windowWiring.delete(win);
    for (const disconnect of [...disconnects].reverse()) {
        disconnect();
    }
}

function wireWindow(state: RuntimeState, win: WindowLike): void {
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

function applyHost(state: RuntimeState): ApplyHost {
    const host = shellHost(state);
    return {
        displayLastUserTime: (): number => {
            try {
                return global.display.get_current_time();
            } catch (error) {
                void error;
                return 0;
            }
        },
        isStillListed: (win: WindowLike): boolean => state.liveSet.has(win),
        overviewVisible: (): boolean => host.getOverviewVisible(),
        readLiveFrame: readFrameRect,
        readLiveMembership: (win: WindowLike): { out: string; ws: string } | null => {
            try {
                const ws = win.get_workspace();
                if (ws === null || ws === undefined) {
                    return null;
                }
                if (!workspaceLivenessOk(ws, enumeratedWorkspaces())) {
                    return null;
                }
                const monitor = win.get_monitor();
                if (!Number.isSafeInteger(monitor) || monitor < 0) {
                    return null;
                }
                const row = state.outputs.find((output) => output.monitorIndex === monitor);
                if (row === undefined) {
                    return null;
                }
                return { out: row.out, ws: state.workspaceIds.idFor(ws) };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveFullscreen: (win: WindowLike): boolean | null => {
            try {
                const value = win.is_fullscreen();
                return value === true ? true : value === false ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => {
            try {
                const primaryOnly = readMutterBoolTri(state, "workspaces-only-on-primary");
                if (primaryOnly === null) {
                    return null;
                }
                if (!primaryOnly) {
                    return nativeStickyOf(win, false, false);
                }
                const monitor = win.get_monitor();
                const primary = global.display.get_primary_monitor();
                if (!Number.isSafeInteger(monitor) || monitor < 0 || !Number.isSafeInteger(primary) || primary < 0) {
                    return null;
                }
                return nativeStickyOf(win, true, monitor === primary);
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null => {
            try {
                for (const ws of enumeratedWorkspaces()) {
                    if (state.workspaceIds.idFor(ws) === nativeId) {
                        return ws;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveView: (): { out: string; ws: string } | null => {
            try {
                const manager = global.display.get_workspace_manager();
                const active = manager.get_active_workspace();
                if (active === null || active === undefined) {
                    return null;
                }
                if (!workspaceLivenessOk(active, enumeratedWorkspaces())) {
                    return null;
                }
                const idx = global.display.get_primary_monitor();
                const out = primaryOutputId(state.outputs, idx);
                if (out === undefined) {
                    return null;
                }
                return { out, ws: state.workspaceIds.idFor(active) };
            } catch (error) {
                void error;
                return null;
            }
        },
        primaryOutputId: (): string | null => {
            try {
                return primaryOutputId(state.outputs, global.display.get_primary_monitor()) ?? null;
            } catch (error) {
                void error;
                return null;
            }
        },
        workspacesOnlyOnPrimary: (): boolean => readMutterBool(state, "workspaces-only-on-primary"),
        monitorIndexOfOut: (out: string): number | null => state.outputs.find((o) => o.out === out)?.monitorIndex ?? null,
        nativeDynamicRoster: (): boolean => readMutterBool(state, "dynamic-workspaces"),
        inventoryComplete: (): boolean => state.lastObserved?.complete === true,
        creationSpent: (op: string): boolean => state.creationSpent.has(op),
        rosterNativeIds: (): string[] | null => {
            // M3: read the manager roster directly - the enumerated
            // helper masks failures as [], which would fabricate an
            // empty `before` roster instead of vetoing the creation.
            try {
                const workspaces = global.display.get_workspace_manager().get_workspaces();
                if (!Array.isArray(workspaces)) {
                    return null;
                }
                return workspaces.map((ws) => state.workspaceIds.idFor(ws));
            } catch (error) {
                void error;
                return null;
            }
        },
        createNativeWorkspace: (): WorkspaceLike | null => {
            const manager = global.display.get_workspace_manager();
            if (manager === null || manager === undefined) {
                return null;
            }
            return compatAppendWorkspace(manager, displayTimeNow());
        },
        removeNativeWorkspace: (ws: WorkspaceLike): boolean => {
            const manager = global.display.get_workspace_manager();
            if (manager === null || manager === undefined) {
                return false;
            }
            return compatRemoveWorkspace(manager, ws, displayTimeNow());
        },
        workspaceWindowCount: (ws: WorkspaceLike): number | null => {
            try {
                const listed = ws.list_windows();
                return Array.isArray(listed) ? listed.length : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWindow: (winId: string): WindowLike | null => resolveWindowLive(state, winId),
        focusedWinId: (): string | null => {
            try {
                const focus = global.display.get_focus_window();
                if (focus === null || focus === undefined || !windowLivenessOk(focus)) {
                    return null;
                }
                return stableSequenceId(focus);
            } catch (error) {
                void error;
                return null;
            }
        },
        // Hover actuation license: desired on and accepted by
        // core. Anything else (off, unproved, refused) fences
        // retained hover requests in apply while ordinary focus
        // and tiling actuation proceed.
        focusFollowsCursorProved: (): boolean =>
            state.focusFollowsCursor === true && state.focusFollowsCursorAccepted === true,
        inScope: (winId: string): boolean => {
            if (state.scope.length === 0) {
                return true;
            }
            const win = resolveWindowLive(state, winId);
            if (win === null) {
                return false;
            }
            try {
                const appId = appIdFor(win);
                return appId !== null && state.scope.includes(appId);
            } catch (error) {
                void error;
                return false;
            }
        },
        nowMs: (): string => state.client?.brokerClock ?? "0",
        nextFrameAttemptId: (): string => advanceCounter(state, "frame"),
        log: state.log,
    };
}

// Presentation adapter host ports: thin closures over live Shell
// state read at call time (live index, held outputs, display
// facts); the native probes and fences live in presentation.ts.
function createPresentationPort(state: RuntimeState): PresentationAdapterPort {
    return createNativePresentationPort({
        windowGroup: (): unknown => global.window_group,
        stage: (): unknown => global.stage,
        resolveWindow: (winId: string): unknown => resolveWindowLive(state, winId),
        isUnmanaged: (win: unknown): boolean => state.unmanagedWindows.has(win as WindowLike),
        inScope: (win: unknown): boolean =>
            state.scope.length === 0 || windowMatchesScope(win as WindowLike, state.scope),
        liveHome: (winId: string): { out: string; ws: string } | null => {
            const win = resolveWindowLive(state, winId);
            return win === null ? null : applyHost(state).readLiveMembership(win);
        },
        outputs: (): readonly OutputIdentityRow[] => state.outputs,
        // M3-only tri-state proof read, deliberately not the M2
        // `shellHost` boolean (which collapses unknown/throwing
        // reads to false): only `visible === false` proves the
        // Overview hidden, and this direct read also keeps the
        // frame-callback paint gate off `shellHost` reconstruction
        // (and its layout-monitor read) on every frame.
        overviewVisible: (): boolean | null => {
            try {
                const visible: unknown = Main.overview.visible;
                return visible === true ? true : visible === false ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        monitorFullscreen: (monitorIndex: number): boolean | null => {
            try {
                const value: unknown = global.display.get_monitor_in_fullscreen(monitorIndex);
                return typeof value === "boolean" ? value : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        activeGrab: (): ActiveGrabFacts | null => state.inputTracker?.activeGrabFacts() ?? null,
        focusedWindowObject: (): unknown => {
            try {
                return global.display.get_focus_window();
            } catch (error) {
                void error;
                return undefined;
            }
        },
        invalidWatermark: (): string => String(state.invalidCounter),
        structuralWatermark: (): string => String(state.structuralCounter),
        log: state.log,
    });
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
function requestBind(state: RuntimeState): void {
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

async function runCapture(state: RuntimeState): Promise<void> {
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
function structuralInvalid(state: RuntimeState): void {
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

function noteInvalid(state: RuntimeState): void {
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

function boundedIdentityText(value: unknown): string | null {
    if (typeof value !== "string" || value === "") {
        return null;
    }
    let bytes = 0;
    for (const ch of value) {
        const cp = ch.codePointAt(0) ?? 0;
        bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
        if (bytes > 256) {
            return null;
        }
    }
    return value;
}

// Pure wire-shape parse, exported for offline tests: GetCurrentState
// returns (serial, monitors, logical_monitors, properties) where each
// monitor is (spec, modes, properties) and spec is the nested
// [connector, vendor, product, serial] tuple (mutter CONFIG_VARIANT_TYPE
// `(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})`). The
// connector joins through the backend monitor manager only; rows
// whose connector cannot be proved carry monitorIndex null and never
// guess a position.
export function parseDisplayConfigMonitors(
    unpacked: unknown,
    monitorIndexFor: (connector: string) => number,
): OutputIdentityRow[] | null {
    try {
        if (!Array.isArray(unpacked)) {
            return null;
        }
        const monitors = unpacked[1];
        if (!Array.isArray(monitors)) {
            return null;
        }
        const rows: OutputIdentityRow[] = [];
        for (const entry of monitors) {
            if (!Array.isArray(entry)) {
                continue;
            }
            const spec = entry[0];
            if (!Array.isArray(spec)) {
                continue;
            }
            const connector = boundedIdentityText(spec[0]);
            if (connector === null) {
                continue;
            }
            const idx = monitorIndexFor(connector);
            const monitorIndex = Number.isSafeInteger(idx) && idx >= 0 ? idx : null;
            rows.push({
                out: outputIdForConnector(connector, monitorIndex ?? 0),
                connector,
                manufacturer: boundedIdentityText(spec[1]),
                model: boundedIdentityText(spec[2]),
                serial: boundedIdentityText(spec[3]),
                full: null,
                work: null,
                scale: null,
                monitorIndex,
            });
        }
        return rows;
    } catch (error) {
        void error;
        return null;
    }
}

function fetchDisplayConfig(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    const epoch = ++state.displayConfigEpoch;
    try {
        state.displayConfigCancellable?.cancel();
    } catch (error) {
        void error;
    }
    state.displayConfigCancellable = null;
    let cancellable: InstanceType<typeof Gio.Cancellable> | null = null;
    try {
        cancellable = new Gio.Cancellable();
    } catch (error) {
        void error;
        cancellable = null;
    }
    state.displayConfigCancellable = cancellable;
    const isCurrent = (): boolean => !state.disposed && epoch === state.displayConfigEpoch;
    const finish = (config: DisplayConfigState): void => {
        state.displayConfigCancellable = null;
        state.displayConfig = config;
        state.log.debug(`displayconfig ${config.kind}`);
        noteInvalid(state);
    };
    try {
        Gio.DBus.session.call(
            DISPLAY_CONFIG_SERVICE,
            DISPLAY_CONFIG_PATH,
            DISPLAY_CONFIG_INTERFACE,
            "GetCurrentState",
            null,
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            DISPLAY_CONFIG_TIMEOUT_MS,
            cancellable,
            (_connection: unknown, res: unknown): void => {
                if (!isCurrent()) {
                    return;
                }
                let rows: OutputIdentityRow[] | null = null;
                try {
                    const variant = Gio.DBus.session.call_finish(res);
                    const unpacked = variant !== null && typeof variant === "object"
                        && "deep_unpack" in variant && typeof variant.deep_unpack === "function"
                        ? variant.deep_unpack()
                        : variant;
                    rows = parseDisplayConfigMonitors(unpacked, monitorIndexForConnector);
                } catch (error) {
                    void error;
                }
                finish(rows === null ? { kind: "unavailable" } : { kind: "ready", rows });
            },
        );
    } catch (error) {
        void error;
        if (isCurrent()) {
            finish({ kind: "unavailable" });
        }
    }
}

export default class OmnitilerExtension extends Extension {
    private _state: RuntimeState | null = null;

    enable(): void {
        if (this._state !== null) {
            this.teardown(this._state);
            this._state = null;
        }
        // Fresh state per enable: callbacks from a previous enable
        // close over the old state object, see it disposed, and can
        // never revive it.
        const state = createState();
        this._state = state;
        try {
            state.debugSettings = this.getSettings();
        } catch (error) {
            void error;
            state.debugSettings = null;
        }
        state.log = createOmnitilerLogger({
            debugLogging: (): boolean => {
                try {
                    return state.debugSettings?.get_boolean("debug-logging") === true;
                } catch (error) {
                    void error;
                    return false;
                }
            },
        });
        // Meta 51 leaves is_wayland_compositor explicitly undefined at
        // runtime; missing means the supported Wayland-only branch.
        const wayland = compatIsWaylandCompositor(Meta);
        if (!wayland) {
            state.log.warn("Wayland compositor required; refusing to enable");
            state.disposed = true;
            this._state = null;
            return;
        }
        try {
            state.mutterSettings = new Gio.Settings({ schema_id: MUTTER_SCHEMA });
        } catch (error) {
            void error;
            state.mutterSettings = null;
        }
        // M1: unreadable workspace gates withhold authority - refuse
        // to enable (connecting nothing) rather than declaring a
        // guessed static/dynamic or primary-only capability.
        const gates = readWorkspaceGates(state);
        if (gates === null) {
            state.log.warn("mutter workspace settings unreadable; refusing to enable");
            state.disposed = true;
            this._state = null;
            return;
        }
        const baked = readBakedScopeClass() ?? "";
        const normalized = normalizeScopeClassList(baked);
        if (normalized === null) {
            state.log.warn("scope malformed; refusing to start");
            state.disposed = true;
            this._state = null;
            return;
        }
        state.scope = normalized;
        // The extension's own settings object serves shortcut strvs
        // and the focus-follows-cursor gate; no foreign settings
        // object is ever written or read for shortcuts.
        state.extensionSettings = state.debugSettings;
        // Probe + attach the top-bar pager BEFORE the client is
        // constructed: the declared nonOverlayPager capability is
        // this attach verdict for the whole enable. Row activation
        // resolves only through the accepted-reply binding snapshot
        // and submits through the bounded inline FIFO.
        const topBarPager = new GnomeTopBarPager({
            logger: state.log,
            workspaceBound: (out: string, wsId: string): boolean => {
                try {
                    if (state.disposed || state.workspaceBindingsGeneration !== state.settingsGeneration) {
                        return false;
                    }
                    return boundLogicalWorkspaceId(state, out, wsId) === wsId;
                } catch (error) {
                    void error;
                    return false;
                }
            },
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean =>
                submitPagerWorkspaceSelection(state, entry),
            // Rendered-row generation fence: a broker/settings
            // generation change retires stamps drawn before it,
            // even if the replacement generation rebinds the same
            // logical id on the same output.
            generation: (): number => state.settingsGeneration,
        });
        let pagerReady = false;
        try {
            topBarPager.attach();
            pagerReady = topBarPager.ready;
        } catch (error) {
            void error;
            pagerReady = false;
        }
        try {
            state.presentation = new GnomePresentationAdapter(createPresentationPort(state), topBarPager);
        } catch (error) {
            void error;
            state.presentation = null;
            try {
                topBarPager.dispose();
            } catch (disposeError) {
                void disposeError;
            }
            pagerReady = false;
        }
        state.pagerReady = pagerReady;
        const identity = gnomeIdentity();
        const capabilities = gnomeCapabilities(gates[0], gates[1], pagerReady);
        state.workspaceGates = gates;
        state.focusFollowsCursor = readExtensionBool(state, "focus-follows-cursor");
        try {
            state.transport = createGioDbusTransport({ gio: Gio, glib: GLib });
        } catch (error) {
            void error;
            state.log.warn("planner client unavailable; extension inert");
            state.transport = null;
        }
        // Binder and capture-pause subscription BEFORE the client
        // is constructed: a watcher may deliver synchronously
        // (appearance replay inside construction) before any
        // handshake can start, and both the pause lane and the
        // signal filter must already be live to receive it. The
        // binder starts fail-closed paused; the subscription
        // also installs the transport's exact-owner filter the
        // moment an owner is vouched for, still before any
        // appeared subscriber can send DiscoverWorld.
        state.shortcutBinder = createShortcutBinder(state);
        if (state.transport !== null) {
            try {
                state.unwatchCapturePause = state.transport.watchCapturePause((paused: boolean): void => {
                    if (state.disposed) {
                        return;
                    }
                    state.log.debug(`capture pause=${paused}`);
                    setCapturePausedLane(state, paused);
                });
            } catch (error) {
                void error;
                state.unwatchCapturePause = null;
            }
        }
        if (state.transport !== null) {
            const transport = state.transport;
            try {
                state.client = new GnomeWorldClient({
                    transport,
                    identity,
                    capabilities,
                    adapterIdProvider: (): string => {
                        try {
                            return GLib.uuid_string_random();
                        } catch (error) {
                            void error;
                            state.adapterCounter += 1;
                            return `gnome-${state.adapterCounter}`;
                        }
                    },
                    // onBound fires inside handshake(), before settings are
                    // sent; bindAndPump is the single sequencer that
                    // captures and parks only after handshake+settings.
                    onBound: (): void => {
                        state.log.info("planner bound");
                    },
                    onSessionLost: (): void => {
                        state.waitEpoch += 1;
                        state.waitParked = false;
                        state.log.warn("session lost");
                        clearRetained(state);
                        state.focusFollowsCursorAccepted = null;
                        state.inputTracker?.setFocusFollowsCursor(false);
                        // Losing the owner loses lease proof: bindings
                        // come down until the next owner's bootstrap
                        // unicast re-proves the pause state.
                        setCapturePausedLane(state, true);
                    },
                    onPlannerAppeared: (): void => {
                        // Owner change invalidates any in-flight/current
                        // settings acceptance; the serialized binder
                        // rebinds under the new generation. Queued
                        // commands and lease proof belong to the old
                        // owner and never carry over.
                        state.commandQueue = [];
                        setCapturePausedLane(state, true);
                        state.settingsGeneration += 1;
                        requestBind(state);
                    },
                });
            } catch (error) {
                void error;
                state.log.warn("planner client unavailable; extension inert");
                state.client = null;
            }
        }
        state.inputTracker = createInputTracker(state);
        updateFullscreenSuspension(state);
        this.wireSignals(state);
        buildLiveIndex(state);
        fetchDisplayConfig(state);
        // Defer the initial bind until the transport vouches for
        // a planner owner: with no owner, onPlannerAppeared is
        // the re-arm and no attempts burn against an absent
        // planner. JS is single-threaded, so an appearance
        // cannot slip between this check and the call; a
        // synchronous replay during construction already landed
        // above and leaves ready true here.
        if (state.transport !== null && state.transport.ready) {
            requestBind(state);
        }
        state.log.info(`enabled scope=${state.scope.length === 0 ? "-" : state.scope.join(",")}`);
    }

    private wireSignals(state: RuntimeState): void {
        const bag = state.signalIds;
        // Focus/view/eligibility/membership changes hide retained
        // presentation synchronously, then schedule fresh capture.
        const onStructural = (): void => structuralInvalid(state);
        const display = global.display as SignalTarget;
        // GJS signal callbacks are emitter-first: the display is
        // args[0] and the subject window (when present) is args[1].
        const wireFromSignal = (...args: unknown[]): void => {
            if (state.disposed) {
                return;
            }
            const win = args[1] as WindowLike | undefined;
            if (win !== undefined && win !== null && typeof win === "object") {
                wireWindow(state, win);
            }
            onStructural();
        };
        connectSafe(display, "window-created", wireFromSignal, bag);
        connectSafe(display, "window-entered-monitor", wireFromSignal, bag);
        connectSafe(display, "window-left-monitor", wireFromSignal, bag);
        connectSafe(display, "notify::focus-window", onStructural, bag);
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
            for (const signal of ["active-workspace-changed", "workspaces-reordered", "workspace-added", "workspace-removed", "notify::n-workspaces"]) {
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
                fetchDisplayConfig(state);
                onStructural();
            }, bag);
        }
        connectSafe(Main.overview as SignalTarget, "showing", (): void => {
            state.log.debug("overview showing; deferring writes");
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
                    clearRetained(state);
                    state.settingsGeneration += 1;
                    // New generation is unaccepted until the rebind
                    // lands: keep the binder paused (lease proof is
                    // preserved in brokerCapturePaused).
                    applyCapturePauseLane(state);
                    state.client?.reset("workspace-settings-changed");
                    if (readWorkspaceGates(state) === null) {
                        state.log.warn("mutter workspace settings unreadable; withholding rebind");
                        return;
                    }
                    requestBind(state);
                }, bag);
            }
        }
        const extSettings = state.extensionSettings;
        if (extSettings !== null) {
            connectSafe(extSettings as SignalTarget, "changed::focus-follows-cursor", (): void => {
                if (state.disposed) {
                    return;
                }
                const enabled = readExtensionBool(state, "focus-follows-cursor");
                if (enabled !== state.focusFollowsCursor) {
                    state.focusFollowsCursor = enabled;
                    // Suspension first: enabling FFC under a
                    // fullscreen focus must land suspended, never
                    // briefly arming the motion filter.
                    updateFullscreenSuspension(state);
                    state.inputTracker?.setFocusFollowsCursor(enabled && state.focusFollowsCursorAccepted === true);
                    noteInvalid(state);
                }
            }, bag);
        }
    }

    private teardown(state: RuntimeState): void {
        state.disposed = true;
        state.displayConfigEpoch += 1;
        try {
            state.displayConfigCancellable?.cancel();
        } catch (error) {
            void error;
        }
        state.displayConfigCancellable = null;
        for (const disconnect of [...state.signalIds].reverse()) {
            disconnect();
        }
        state.signalIds = [];
        for (const win of [...state.windowWiring.keys()]) {
            unwireWindow(state, win);
        }
        cancelCaptureWake(state);
        try {
            state.shortcutBinder?.dispose();
        } catch (error) {
            void error;
        }
        state.shortcutBinder = null;
        try {
            state.inputTracker?.dispose();
        } catch (error) {
            void error;
        }
        state.inputTracker = null;
        try {
            state.presentation?.dispose();
        } catch (error) {
            void error;
        }
        state.presentation = null;
        removeClutterFilter(state);
        try {
            state.unwatchCapturePause?.();
        } catch (error) {
            void error;
        }
        state.unwatchCapturePause = null;
        state.grabWindow = null;
        state.grabUnmanaging = false;
        // Positively-unlocked disable asks the broker to restore
        // recorded shortcut preimages (GN2): fire-and-forget only,
        // because Shell disable() is synchronous; the transport
        // directs it at the watcher-pinned owner with NO_AUTO_START
        // and issues no call at all without one. Locked and
        // unknown alike keep bindings untouched: only a proved
        // `isLocked === false` permits the restore, so a throwing
        // or non-boolean lock read fails closed. Requested before
        // client dispose, which disposes the transport underneath.
        let unlocked = false;
        try {
            unlocked = Main.sessionMode?.isLocked === false;
        } catch (error) {
            void error;
            unlocked = false;
        }
        if (unlocked && state.transport !== null) {
            try {
                void state.transport.restoreShortcutPreimage().then(
                    (): void => undefined,
                    (): void => {
                        state.log.debug("shortcut preimage restore refused");
                    },
                );
            } catch (error) {
                void error;
            }
        }
        try {
            state.client?.dispose();
        } catch (error) {
            void error;
        }
        state.client = null;
        clearRetained(state);
        state.liveIndex.clear();
        state.liveSet.clear();
        state.liveRosterIds.clear();
        state.unmanagedIds.clear();
        state.lastEmittedIds = [];
        state.log.info("disabled");
    }

    disable(): void {
        const state = this._state;
        this._state = null;
        if (state !== null) {
            this.teardown(state);
        }
    }
}
