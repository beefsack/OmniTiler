// Per-enable runtime state and the low-level Shell reads it needs:
// instance-lifetime only (one state object per enable, created in
// extension.ts and dropped with it; no module-scoped mutable state).
// Settings tri-state reads, structural counters, and retained-lane
// clearing live here because every other composition module reads
// or mutates this one state object.

import type { BackendLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import type { ApplicationIdentity, HostCapabilities, WorldInlineCommandEntry } from "../../ts/world-client/src/index";
import { WorkspaceLifetimeIds, type DisplayConfigState, type ObserveSnapshot, type OutputIdentityRow } from "./observe";
import { silentLogger, type OmnitilerLogger } from "./log";
import type { GnomeWorldClient } from "./world-client";
import type { GnomeDbusTransport } from "./dbus-client";
import type { GnomeInputTracker } from "./input";
import type { GnomeShortcutBinder } from "./shortcuts";
import type { GnomePresentationAdapter } from "./presentation";
import type { DeferredCreationAttempt } from "./apply";
import type { RetainedAttempts } from "./report";

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

export const MUTTER_SCHEMA = "org.gnome.mutter";
export const DISPLAY_CONFIG_SERVICE = "org.gnome.Mutter.DisplayConfig";
export const DISPLAY_CONFIG_INTERFACE = "org.gnome.Mutter.DisplayConfig";
export const DISPLAY_CONFIG_PATH = "/org/gnome/Mutter/DisplayConfig";
export const DISPLAY_CONFIG_TIMEOUT_MS = 2000; // Local compositor query; fall back to held identity rather than wait behind a stuck endpoint.
export const MAX_BIND_ATTEMPTS = 3; // Bound startup/owner races without polling a missing planner.
export const MAX_CAPTURE_ROUNDS = 32; // Bound nonconverging observe/apply feedback from a single event.
export const MAX_RETAINED_PER_LANE = 1024; // Bound unacknowledged native feedback during transport failure.
export const MUTTER_PREFS_IDLE_PRIORITY = 210; // G_PRIORITY_DEFAULT_IDLE (200) + 10: after Mutter's queued prefs reload.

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

export interface RuntimeState {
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
    // Granted native roster tokens of the in-flight GN5 resume
    // proof (ordinal seed order), or null when no proof is open.
    // Set only on a correlated grant, cleared when the proof
    // commits or is refused; never cleared by clearRetained,
    // which also runs between settings retries of the same proof.
    resumeRoster: readonly string[] | null;
    // True between a confirmed logind PrepareForSleep(true) and
    // its matching false: no bind, capture, wait, settings or
    // command may move while sleeping.
    sleeping: boolean;
    // Owned logind PrepareForSleep subscription teardown (per
    // enable); null when not subscribed. Cancelled/unsubscribed
    // first in teardown so no stale callback can fire afterwards.
    unwatchPrepareForSleep: (() => void) | null;
    // Disruptive-edge recovery (sleep start, monitor hotplug):
    // old authority is retired and a fresh handshake is owed, but
    // only after a positive current DisplayConfig fetch. While
    // true with a non-ready config every recovery entry refuses
    // (pending/failed never apply via the old roster); the fetch
    // finish with kind ready clears it through noteInvalid.
    awaitingRecoveryDisplayConfig: boolean;
    // The next successful bind must be an explicit fresh
    // handshake, never a GN5 resume replay. Set by every
    // disruptive-edge retirement, cleared only when a bind for
    // the current settings generation is accepted.
    freshHandshakeRequired: boolean;
}

export function createState(): RuntimeState {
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
        resumeRoster: null,
        sleeping: false,
        unwatchPrepareForSleep: null,
        awaitingRecoveryDisplayConfig: false,
        freshHandshakeRequired: false,
    };
}

export function clearRetained(state: RuntimeState): void {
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

export function advanceCounter(state: RuntimeState, kind: "invalid" | "frame"): string {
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
export function readMutterBoolTri(state: RuntimeState, key: string): boolean | null {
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

export function readMutterBool(state: RuntimeState, key: string): boolean {
    return readMutterBoolTri(state, key) ?? true;
}

// M1: both workspace-authority gates must be readable before any
// capability is declared or any bind is accepted. Unreadable (null
// settings object, throwing read, non-boolean) withholds authority:
// enable refuses outright and a later unreadable change invalidates
// the current generation without rebinding guessed capabilities.
export function readWorkspaceGates(state: RuntimeState): RuntimeState["workspaceGates"] {
    const primaryOnly = readMutterBoolTri(state, "workspaces-only-on-primary");
    const dynamic = readMutterBoolTri(state, "dynamic-workspaces");
    return primaryOnly === null || dynamic === null ? null : [primaryOnly, dynamic];
}

export function readExtensionBool(state: RuntimeState, key: string): boolean {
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
export function displayTimeNow(): number {
    try {
        const time = global.display.get_current_time();
        return Number.isSafeInteger(time) && time >= 0 ? time : 0;
    } catch (error) {
        void error;
        return 0;
    }
}

export function constNumber(value: unknown, fallback: number): number {
    return typeof value === "number" && Number.isSafeInteger(value) ? value : fallback;
}

// The native foreground owns the pointer in fullscreen, including
// windows outside the tiler's scope. An unreadable read stays quiet.
export function updateFullscreenSuspension(state: RuntimeState): void {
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
