// Per-enable runtime state and the low-level Shell reads it needs:
// instance-lifetime only (one state object per enable, created in
// extension.ts and dropped with it; no module-scoped mutable state).
// Settings tri-state reads, structural counters, and retained-lane
// clearing live here because every other composition module reads
// or mutates this one state object.

import type { BackendLike, CursorTrackerLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { SettingsLike } from "gi://Gio";
import type { StageLike } from "gi://Clutter";
import type { ApplicationIdentity, HostCapabilities, WorldInlineCommandEntry } from "../../ts/world-client/src/index";
import { WorkspaceLifetimeIds, type DisplayConfigState, type ObserveSnapshot, type OutputIdentityRow } from "./observe";
import { silentLogger, type OmnitilerLogger } from "./log";
import { resolveGnomeAppearance, type GnomeAppearance } from "./appearance";
import type { GnomeWorldClient } from "./world-client";
import type { GnomeDbusTransport } from "./dbus-client";
import type { GnomeInputTracker } from "./input";
import type { GnomeShortcutBinder } from "./shortcuts";
import type { GnomePresentationAdapter } from "./presentation";
import type { DeferredCreationAttempt, PendingWaylandResize } from "./apply-lane-types";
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
    // Signal-driven cache of the extension `debug-logging` gate.
    // Connect-before-read at enable, refreshed only by that key's
    // changed signal, disconnected at teardown: the logger never
    // polls GSettings on a hot path.
    debugLoggingEnabled: boolean;
    debugLoggingSignalId: number | null;
    // The extension's own settings (same object as debugSettings):
    // shortcut strvs and the focus-follows-cursor gate read here,
    // never from foreign schemas.
    extensionSettings: import("gi://Gio").SettingsLike | null;
    mutterSettings: import("gi://Gio").SettingsLike | null;
    // Read-only `org.gnome.desktop.interface` for the accent
    // token gate; never written by this adapter.
    interfaceSettings: SettingsLike | null;
    // Resolved host-local appearance, seeded before the first
    // paint and refreshed only by stored appearance signals
    // (never per frame, never into the v4 snapshot).
    appearance: GnomeAppearance | null;
    workspaceGates: readonly [primaryOnly: boolean, dynamic: boolean] | null;
    focusFollowsCursor: boolean;
    focusFollowsCursorAccepted: boolean | null;
    // True when the current bind flight already attempted the
    // complete settings publication: the capture it immediately
    // precedes must not retry the same snapshot a second time
    // (the next native event retries, once). A snapshot that
    // changed after the bind read never matches the bind key, so
    // a mid-bind GSettings change still publishes at that capture.
    settingsAttemptedAtBind: boolean;
    // Canonical key of the last whole-accepted complete settings
    // snapshot for the current settings generation (null before
    // the first acceptance, reset with every generation loss in
    // clearRetained). A dirty snapshot keying equal to this - and
    // whose focus-follows-cursor value the core accepted -
    // publishes no flight at the next capture.
    settingsSnapshotKey: string | null;
    // Per-enable snapshot cache + dirty ticket: ordinary captures
    // reuse the cached snapshot and read no extension GSettings at
    // all. A computational changed signal (connect-before-read at
    // wiring time, so delivery is proven before the first bind
    // read) only sets the ticket; the next bind/capture flight
    // reads fresh once and clears it, coalescing a burst of
    // signals - and edits landing mid-flight - into that one
    // latest read. Cleared with the cache on generation loss.
    settingsSnapshot: GnomeSettingsSnapshot | null;
    settingsDirty: boolean;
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
    // FFC cursor-tracker subscription: the tracker object the
    // `position-invalidated` handler is connected on (identity-
    // checked at disconnect, so a stale unsubscribe never drops
    // a newer subscription) plus its signal id. Null when
    // unsubscribed; missing API leaves both null (fail closed).
    ffcCursorTracker: CursorTrackerLike | null;
    ffcCursorSignalId: number | null;
    captureWakeId: number | null;
    // Workspace-activation show-settle wait: bumped per
    // active-workspace-changed note; non-null cancel while the
    // post-calc-showing settle callback is armed. runCapture
    // gates captureObservation while armed (Mutter emits the
    // activation signal before its queued calc-showing pass
    // clears raw is_hidden). Retained across authority
    // retirement; cancelled synchronously only by teardown.
    showSettleEpoch: number;
    pendingShowSettleCancel: (() => void) | null;
    // Deferred-show candidates already granted one settle pass,
    // keyed by window id with their placement signature
    // (native workspace + monitor) at park time. A candidate
    // still raw-hidden after its pass reports truthfully and
    // never re-parks at the same placement. Entries are NOT
    // pruned by absence (an unreadable round must not re-arm):
    // a later move/unminimise parks afresh via a new placement
    // signature or a proven per-window transition event
    // (workspace-changed, notify::minimized, monitor moves),
    // and closed windows are dropped on accepted captures.
    showSettleParked: Map<string, string>;
    // Set by the observe candidate collector during the current
    // capture round when a candidate was fresh (not yet in the
    // parked map); consumed and reset by the post-observe gate.
    showSettleFresh: boolean;
    // The bounded idle fallback for an unbound laters chain warns
    // once per enable, never per episode.
    showSettleFallbackWarned: boolean;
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
    // Follow-view ops already dispatched this generation (armed
    // before the native activation; spend-once per operation).
    viewDispatched: Set<string>;
    pendingCreations: DeferredCreationAttempt[];
    // First-write Wayland resize fence per live window lifetime, keyed by
    // canonical window id. Cleared with every generation loss
    // (clearRetained) and disable; pruned on unmanaged/closure
    // and on any observed dimension change at capture staging.
    pendingWaylandResizes: Map<string, PendingWaylandResize>;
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
    // (out, logicalId) -> core tiling mode from the same accepted
    // reply publication as the bindings above (capture-loop owns
    // the write). The app menu reads the current workspace mode
    // from here only behind the resolver's own generation and
    // binding proofs; cleared together with the bindings.
    workspaceModes: Map<string, "tiled" | "floating">;
    // Pager menu re-render entry, installed by extension.ts once
    // the panel surface exists. Capture/binder lanes call it
    // after their own transitions so status and conflict rows
    // track readiness without waiting for the next reply; the
    // pager itself no-ops when its fingerprint is unchanged.
    menuRefresh: (() => void) | null;
    // Top-bar pager visibility entry (top-bar-pager /
    // replace-activities-button), installed by extension.ts once
    // the strip exists. Signal-wiring's changed handlers call it;
    // it re-reads both own-settings booleans and applies them
    // synchronously to the strip. Host-local only: no snapshot,
    // capture, or rebind ever rides it.
    pagerVisibilityRefresh: (() => void) | null;
    // Early strip teardown entry, installed by extension.ts once
    // the strip exists and consumed first in teardown: disposing
    // the strip there restores Activities before any later
    // teardown step can throw ahead of presentation disposal
    // (presentation.dispose calls strip.dispose again, a no-op).
    stripTeardown: (() => void) | null;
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
        debugLoggingEnabled: false,
        debugLoggingSignalId: null,
        extensionSettings: null,
        mutterSettings: null,
        interfaceSettings: null,
        appearance: null,
        workspaceGates: null,
        focusFollowsCursor: false,
        focusFollowsCursorAccepted: null,
        settingsAttemptedAtBind: false,
        settingsSnapshotKey: null,
        settingsSnapshot: null,
        settingsDirty: true,
        gestureOverflowLogged: false,
        inputTracker: null,
        presentation: null,
        pagerReady: false,
        shortcutBinder: null,
        brokerCapturePaused: true,
        unwatchCapturePause: null,
        commandQueue: [],
        ffcCursorTracker: null,
        ffcCursorSignalId: null,
        captureWakeId: null,
        showSettleEpoch: 0,
        pendingShowSettleCancel: null,
        showSettleParked: new Map<string, string>(),
        showSettleFresh: false,
        showSettleFallbackWarned: false,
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
        viewDispatched: new Set<string>(),
        pendingCreations: [],
        pendingWaylandResizes: new Map<string, PendingWaylandResize>(),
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
        workspaceModes: new Map<string, "tiled" | "floating">(),
        menuRefresh: null,
        pagerVisibilityRefresh: null,
        stripTeardown: null,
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
    state.viewDispatched.clear();
    state.pendingCreations = [];
    state.pendingWaylandResizes.clear();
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
    state.settingsAttemptedAtBind = false;
    state.settingsSnapshotKey = null;
    state.settingsSnapshot = null;
    state.settingsDirty = true;
    state.workspaceBindings.clear();
    state.workspaceBoundIdentities.clear();
    state.workspaceBindingsGeneration = -1;
    state.workspaceModes.clear();
    // Generation loss: overlays strict-hide and the pager
    // projection clears with the retained lanes above.
    state.presentation?.dropGeneration();
}

// Synchronous cancel of an armed show-settle wait (extension
// teardown only): the pending later is removed so no stale
// callback can fire after disable. Authority retirement retains
// the wait instead, keeping the causal gate across generations.
export function cancelShowSettleWait(state: RuntimeState): void {
    const cancel = state.pendingShowSettleCancel;
    state.pendingShowSettleCancel = null;
    try {
        cancel?.();
    } catch (error) {
        void error;
    }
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

function readDebugLoggingSetting(settings: import("gi://Gio").SettingsLike | null): boolean {
    try {
        return settings?.get_boolean("debug-logging") === true;
    } catch (error) {
        void error;
        return false;
    }
}

// Connect before the initial read so a change racing enable is
// neither missed nor overwritten by a stale snapshot: the signal
// refreshes the cache, the read seeds it, and a synchronous signal
// delivered during connect already landed before the seed read.
export function wireDebugLoggingGate(state: RuntimeState): void {
    const settings = state.debugSettings;
    state.debugLoggingEnabled = false;
    state.debugLoggingSignalId = null;
    if (settings === null) {
        return;
    }
    try {
        state.debugLoggingSignalId = settings.connect("changed::debug-logging", (): void => {
            if (!state.disposed) {
                state.debugLoggingEnabled = readDebugLoggingSetting(settings);
            }
        });
    } catch (error) {
        void error;
        state.debugLoggingSignalId = null;
    }
    state.debugLoggingEnabled = readDebugLoggingSetting(settings);
}

export function disconnectDebugLoggingGate(state: RuntimeState): void {
    const settings = state.debugSettings;
    const id = state.debugLoggingSignalId;
    state.debugLoggingSignalId = null;
    state.debugLoggingEnabled = false;
    if (settings === null || id === null) {
        return;
    }
    try {
        settings.disconnect(id);
    } catch (error) {
        void error;
    }
}

export function readExtensionBool(state: RuntimeState, key: string): boolean {
    try {
        return state.extensionSettings?.get_boolean(key) === true;
    } catch (error) {
        void error;
        return false;
    }
}

export function extensionBoolTriIn(
    settings: SettingsLike | null,
    key: string,
): boolean | null {
    if (settings === null || typeof settings.get_boolean !== "function") {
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

// The new-workspace default key, gated on writability: an
// unreadable value, a missing settings object, or a key the
// backend refuses to write (mandatory/locked) all read as
// unknown (null), so the app-menu radios disable instead of
// offering a write that cannot land. The changed signal from a
// successful write re-enters through signal-wiring's existing
// changed::workspace-default-tiled lane into the next capture.
export function readWorkspaceDefaultTiled(state: RuntimeState): boolean | null {
    const settings = state.extensionSettings;
    if (settings === null) {
        return null;
    }
    try {
        if (typeof settings.is_writable !== "function" || settings.is_writable("workspace-default-tiled") !== true) {
            return null;
        }
    } catch (error) {
        void error;
        return null;
    }
    return extensionBoolTriIn(settings, "workspace-default-tiled");
}

export function writeWorkspaceDefaultTiled(state: RuntimeState, tiled: boolean): boolean {
    if (state.disposed) {
        return false;
    }
    const settings = state.extensionSettings;
    if (settings === null) {
        return false;
    }
    try {
        if (typeof settings.is_writable !== "function" || settings.is_writable("workspace-default-tiled") !== true) {
            return false;
        }
        if (typeof settings.set_boolean !== "function") {
            return false;
        }
        settings.set_boolean("workspace-default-tiled", tiled);
        return true;
    } catch (error) {
        void error;
        return false;
    }
}

export function extensionStringTriIn(
    settings: SettingsLike | null,
    key: string,
): string | null {
    if (settings === null || typeof settings.get_string !== "function") {
        return null;
    }
    try {
        const value = settings.get_string(key);
        return typeof value === "string" && value.length > 0 ? value : null;
    } catch (error) {
        void error;
        return null;
    }
}

export function resolveStateAppearance(state: RuntimeState): GnomeAppearance {
    return resolveGnomeAppearance({
        bool: (key: string): boolean | null => extensionBoolTriIn(state.extensionSettings, key),
        string: (key: string): string | null => extensionStringTriIn(state.extensionSettings, key),
        accentToken: (): string | null => extensionStringTriIn(state.interfaceSettings, "accent-color"),
    });
}

export function refreshStateAppearance(state: RuntimeState): boolean {
    const next = resolveStateAppearance(state);
    if (state.appearance !== null
        && state.appearance.dragPreviewEnabled === next.dragPreviewEnabled
        && state.appearance.colors.border === next.colors.border
        && state.appearance.colors.underlay === next.colors.underlay
        && state.appearance.colors.preview === next.colors.preview
        && state.appearance.colors.pagerHighlight === next.colors.pagerHighlight) {
        return false;
    }
    state.appearance = next;
    return true;
}

// The extension computational keys whose changed signals re-publish
// the v4 settings snapshot: every wire-sourced schema key below.
// Host-local keys (appearance colours, drag-preview and pager
// choices, debug-logging, first-run-completed, shortcuts) and the
// freeform workspace-mode override never enter the snapshot, so
// their changes schedule nothing; cursor-warp stays unsupported
// (capability warp false) and is never sent. Subscription cleanup
// rides signal-wiring's connectSafe bag, torn down at disable.
export const EXTENSION_SETTINGS_KEYS: ReadonlyArray<string> = [
    "gaps-inner",
    "gaps-outer",
    "workspace-default-tiled",
    "move-same-axis",
    "admission-born-maximized",
    "admission-fixed-size",
    "migration-refill",
    "output-switch-target",
    "output-fresh-placement",
    "focus-follows-cursor",
    "border-enabled",
    "border-width",
    "border-gap",
    "border-radius",
    "underlay-enabled",
    "underlay-extension",
];

export interface GnomeSettingsSnapshot {
    // Raw values in canonical wire order (the shared client orders
    // again on encode). Only honestly read values ride: a missing
    // settings object, a missing getter, a throw, or a wrong-typed
    // read omits that key - never a guessed or clamped substitute -
    // and the core keeps its last-good/default for the omission
    // while valid siblings still apply.
    readonly values: Array<readonly [string, unknown]>;
    // Canonical content key of `values`, for change suppression.
    readonly key: string;
    // The focus-follows-cursor value actually sent, or null when
    // the key was omitted (unreadable): the tracker may arm only
    // on a non-null value the core accepted without a diagnostic.
    readonly focusFollowsCursor: boolean | null;
}

function extensionBoolTri(state: RuntimeState, key: string): boolean | null {
    return extensionBoolTriIn(state.extensionSettings, key);
}

function extensionIntTri(state: RuntimeState, key: string): number | null {
    const settings = state.extensionSettings;
    if (settings === null || typeof settings.get_int !== "function") {
        return null;
    }
    try {
        const value = settings.get_int(key);
        return typeof value === "number" && Number.isSafeInteger(value) ? value : null;
    } catch (error) {
        void error;
        return null;
    }
}

function extensionDoubleTri(state: RuntimeState, key: string): number | null {
    const settings = state.extensionSettings;
    if (settings === null || typeof settings.get_double !== "function") {
        return null;
    }
    try {
        const value = settings.get_double(key);
        return typeof value === "number" && Number.isFinite(value) ? value : null;
    } catch (error) {
        void error;
        return null;
    }
}

function extensionStringTri(state: RuntimeState, key: string): string | null {
    return extensionStringTriIn(state.extensionSettings, key);
}

// One complete v4 computational snapshot, read fresh from the
// extension GSettings at publication time (never from persisted
// guesses). `mode` is the effective scope derived from the proven
// Mutter gate - primary-only reads per-output-local, the shared
// selector reads shared - never the freeform extension
// workspace-mode key; an unreadable gate omits it and the core
// still derives the effective mode from the declared capability.
// The border/underlay presentation group rides only complete:
// any unreadable member omits the whole group. cursorWarp is
// omitted always (unsupported here, as on KDE).
export function readGnomeSettingsSnapshot(state: RuntimeState): GnomeSettingsSnapshot {
    const values: Array<readonly [string, unknown]> = [];
    const gap = extensionIntTri(state, "gaps-inner");
    if (gap !== null) {
        values.push(["gap", gap]);
    }
    const outer = extensionIntTri(state, "gaps-outer");
    if (outer !== null) {
        values.push(["outer", outer]);
    }
    const defaultTiled = extensionBoolTri(state, "workspace-default-tiled");
    if (defaultTiled !== null) {
        values.push(["defaultTiled", defaultTiled]);
    }
    const gates = readWorkspaceGates(state);
    if (gates !== null) {
        values.push(["mode", gates[0] ? "per-output-local" : "shared"]);
    }
    const sameAxis = extensionStringTri(state, "move-same-axis");
    if (sameAxis !== null) {
        values.push(["sameAxis", sameAxis]);
    }
    const bornMaximized = extensionStringTri(state, "admission-born-maximized");
    if (bornMaximized !== null) {
        values.push(["bornMaximized", bornMaximized]);
    }
    const predicate = extensionStringTri(state, "admission-fixed-size");
    if (predicate !== null) {
        values.push(["predicate", predicate]);
    }
    const refill = extensionStringTri(state, "migration-refill");
    if (refill !== null) {
        values.push(["refill", refill]);
    }
    const switchTarget = extensionStringTri(state, "output-switch-target");
    if (switchTarget !== null) {
        values.push(["switchTarget", switchTarget]);
    }
    const freshPlacement = extensionStringTri(state, "output-fresh-placement");
    if (freshPlacement !== null) {
        values.push(["freshPlacement", freshPlacement]);
    }
    const focusFollowsCursor = extensionBoolTri(state, "focus-follows-cursor");
    if (focusFollowsCursor !== null) {
        values.push(["focusFollowsCursor", focusFollowsCursor]);
    }
    const borderEnabled = extensionBoolTri(state, "border-enabled");
    const underlayEnabled = extensionBoolTri(state, "underlay-enabled");
    const borderWidth = extensionDoubleTri(state, "border-width");
    const borderGap = extensionDoubleTri(state, "border-gap");
    const borderRadius = extensionDoubleTri(state, "border-radius");
    const underlayExtension = extensionDoubleTri(state, "underlay-extension");
    if (borderEnabled !== null && underlayEnabled !== null && borderWidth !== null
        && borderGap !== null && borderRadius !== null && underlayExtension !== null) {
        values.push(
            ["borderEnabled", borderEnabled],
            ["underlayEnabled", underlayEnabled],
            ["borderWidth", borderWidth],
            ["borderGap", borderGap],
            ["borderRadius", borderRadius],
            ["underlayExtension", underlayExtension],
        );
    }
    return { values, key: JSON.stringify(values), focusFollowsCursor };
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
