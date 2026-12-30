// Per-enable runtime state and the low-level Shell reads it needs:
// instance-lifetime only (one state object per enable, created in
// extension.ts and dropped with it; no module-scoped mutable state).
// Settings tri-state reads, structural counters, and retained-lane
// clearing live here because every other composition module reads
// or mutates this one state object.

import type { BackendLike, CursorTrackerLike, DisplayLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import type { SettingsLike } from "gi://Gio";
import type { StageLike } from "gi://Clutter";
import type { ApplicationIdentity, HostCapabilities, WorldInlineCommandEntry, WorldIntentStore } from "../../ts/world-client/src/index";
import { cancelOwnedFocusDeadline, type OwnedFocusDeadline } from "./owned-focus-deadline";
import { WorkspaceLifetimeIds, stableSequenceId, windowLivenessOk, type DisplayConfigState, type ObserveSnapshot, type OutputIdentityRow } from "./observe";
import { silentLogger, type OmnitilerLogger } from "./log";
import { resolveGnomeAppearance, type GnomeAppearance } from "./appearance";
import type { GnomeWorldClient } from "./world-client";
import type { GnomeDbusTransport } from "./dbus-client";
import type { GnomeInputTracker } from "./input";
import type { GnomeShortcutBinder } from "./shortcuts";
import type { GnomePresentationAdapter } from "./presentation";
import type { DeferredCreationAttempt, PendingWaylandResize } from "./apply-lane-types";
import type { RetainedAttempts } from "./report";
import type { GnomeVisibility } from "./visibility";
import type { GnomeHiddenActivation } from "./activation";
import type { IntentApplyGate } from "./intent-apply-gate";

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
export const MAX_DEFINITIVE_RETRIES = 2; // Bound fresh-round retries of a never-admitted cut (KDE precedent).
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
        stateNeutralSuppression: false,
        levelTriggeredVisibility: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager,
        nativeDynamicRoster: dynamicWorkspaces === true,
        clearFocus: true,
        attachedModalDialogs: true,
        unavailableFacts: [...GNOME_UNAVAILABLE_FACTS],
    };
}

// Tiler-owned mode capabilities (GNOME 50+ only, gated on the
// inhibit_mapped probe, never on version numbers): the extension
// owns one logical workspace list per display and hides windows
// itself. The Mutter workspace gates no longer declare anything:
// no shared roster, no dynamic roster, per-output selector scope.
// birthClear rides true as in native mode - it gates core's
// automatic birth-clear lane, a host mechanism Mutter still
// provides under either ownership model.
export function gnomeOwnedCapabilities(nonOverlayPager = false): HostCapabilities {
    return {
        hostOwned: false,
        equalCount: false,
        sharedNativeRoster: false,
        birthClear: true,
        nativeSelectorScope: "per-output",
        windowSuppression: true,
        stateNeutralSuppression: true,
        levelTriggeredVisibility: true,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager,
        nativeDynamicRoster: false,
        clearFocus: true,
        attachedModalDialogs: true,
        unavailableFacts: [...GNOME_UNAVAILABLE_FACTS],
    };
}

// The owned-mode switch: the user-facing GSettings key OR the
// developer environment switch below, AND the capability probe
// must hold. An unreadable key (null tri-state) reads off for
// that source; the developer source can still carry it. The
// source name rides the enable/toggle log lines so a refusal or
// an activation is attributable without ambient guessing.
export const PER_DISPLAY_WORKSPACES_KEY = "per-display-workspaces";

export function ownedModeSource(keyRequested: boolean | null, devRequested: boolean): string | null {
    const fromKey = keyRequested === true;
    const fromDev = devRequested === true;
    if (fromKey && fromDev) {
        return "key+dev-env";
    }
    if (fromKey) {
        return "key";
    }
    return fromDev ? "dev-env" : null;
}

export function resolveOwnedMode(requested: boolean, probeAvailable: boolean): boolean {
    return requested === true && probeAvailable === true;
}

// Developer-only stage 4 switch: the launcher exports this as
// "1" for a private --devkit run only (scripts/dev-gnome.sh
// strips it in every other mode). Read once at enable from the
// Shell process environment; absent or any other value is off,
// so a plain session never enters owned mode.
export const OWNED_DEV_ENV_KEY = "OMNITILER_DEV_OWNED_MODE";

export function ownedDevSwitchRequested(value: string | null | undefined): boolean {
    return value === "1";
}

// Owned mode fails closed: without a constructed intent store AND
// apply gate it must never bind, capture or apply (no ungated
// writes, no report riding unhydrated intent). Native mode reads
// no intent bytes and is always ready.
export function ownedIntentReady(state: RuntimeState): boolean {
    return state.ownedMode !== true || (state.intentStore !== null && state.intentGate !== null);
}

export function gnomeIdentity(): ApplicationIdentity {
    return { appId: null, executable: null, processId: null };
}

// Raw foreground identity stamped at shortcut callback entry:
// the focused window's stable sequence (null for a proved
// no-focus foreground) under the current break epoch. Known
// mirrors the observation read: a missing focus window proves
// absence, an unreadable identity proves nothing.
export interface LiveFocusStamp {
    readonly focusId: string | null;
    readonly known: boolean;
    readonly epoch: number;
}

export interface QueuedInlineCommand {
    readonly command: WorldInlineCommandEntry;
    readonly stamp: LiveFocusStamp | null;
    readonly implicit: boolean;
    readonly token: string;
}

// The one attempted inline cut retained across capture rounds
// after a definitive not-admitted refusal (command-lane.ts):
// retries reselect exactly these entries under fresh facts, so
// late arrivals never merge into the send. `advance` is the
// verified own-focus continuation the first send spent, kept
// only for this cut until it settles - later cuts never borrow
// it, and a reprove against it still rechecks the live stamp
// and epoch. `queueFull` is the one drain phase: `owed` awaits
// the one commandless drain, `committed` marks that drain done
// so the next send is the single post-drain attempt.
export type QueueFullPhase = "none" | "owed" | "committed";

export interface RetainedCommandCut {
    readonly entries: readonly QueuedInlineCommand[];
    attempts: number;
    readonly advance: { readonly from: string | null; readonly to: string } | null;
    queueFull: QueueFullPhase;
}

export function readLiveFocusStamp(state: RuntimeState): LiveFocusStamp {
    let focusId: string | null = null;
    let known = false;
    try {
        const win = global.display.get_focus_window();
        if (win === null || win === undefined) {
            known = true;
        } else if (windowLivenessOk(win)) {
            const id = stableSequenceId(win);
            if (id !== null) {
                focusId = id;
                known = true;
            }
        }
    } catch (error) {
        void error;
        focusId = null;
        known = false;
    }
    return { focusId, known, epoch: state.focusBreakEpoch };
}

// Only a proved-unlocked session is unlocked: locked, unknown,
// and unreadable lock reads all fail closed (held).
export function sessionLockHeld(isLocked: unknown): boolean {
    return isLocked !== false;
}

// Break every unproved press cut: later presses stamp the new
// epoch, queued stamps can no longer reprove.
export function advanceFocusBreak(state: RuntimeState): void {
    state.focusBreakEpoch += 1;
    state.ownFocusExpectation = null;
    state.ownFocusAdvance = null;
}

// Synchronous focus-transition note (signal-wiring): landing on
// the target the apply lane is actuating this dispatch merely
// preserves the epoch - it never licenses a continuation by
// itself. Any other transition breaks the epoch. A continuation
// is licensed only later, in the same dispatch, by applyOutcome
// pinning read-back-proved feedback for that very request; a
// throw, an unproved read-back, or a deferred apply leaves no
// advance behind (the epoch preservation alone cannot merge
// anything: reprove still demands live==stamp or a pinned pair).
export function noteLiveFocusTransition(state: RuntimeState): void {
    const live = readLiveFocusStamp(state);
    if (live.known && live.focusId !== null && live.focusId === state.ownFocusExpectation) {
        return;
    }
    advanceFocusBreak(state);
}

// Structural signature for the resize key-repeat counter (I3):
// the live focused window's identity plus its single-window
// monitor/workspace reads. Never enumerates the roster and
// never reads a stale capture snapshot, so a focus change the
// last capture has not seen still resets the counter. Null
// means unreadable identity (direction/mode-only counting);
// the empty string is a proved no-focus foreground.
export function readLiveResizeSignature(): string | null {
    try {
        const win = global.display.get_focus_window();
        if (win === null || win === undefined) {
            return "";
        }
        if (!windowLivenessOk(win)) {
            return null;
        }
        const id = stableSequenceId(win);
        if (id === null) {
            return null;
        }
        let monitor = "-";
        try {
            const value = win.get_monitor();
            if (Number.isSafeInteger(value) && value >= 0) {
                monitor = String(value);
            }
        } catch (error) {
            void error;
        }
        let workspace = "-";
        try {
            const index = win.get_workspace()?.index();
            if (typeof index === "number" && Number.isSafeInteger(index) && index >= 0) {
                workspace = String(index);
            }
        } catch (error) {
            void error;
        }
        return `${id}|${monitor}|${workspace}`;
    } catch (error) {
        void error;
        return null;
    }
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
    // Callback-entry focus stamps ride beside each queued command
    // (never on the wire): implicit-subject presses merge into a
    // snapshot-only cut only on an identical stamp within one
    // break epoch, and the cut head is reproved against the live
    // stamp before send (capture-loop). Null stamp is unstamped
    // (menu/pager lanes); known=false stamps never prove.
    commandQueue: QueuedInlineCommand[];
    // The exact attempted cut retained across rounds after a
    // definitive not-admitted refusal, by object identity in
    // queue order (see RetainedCommandCut). Cleared when the cut
    // settles and on every generation loss (clearRetained).
    commandCut: RetainedCommandCut | null;
    // Host break epoch for press stamps: advances on external
    // focus transitions, authority loss (clearRetained via
    // fence/retire), and origin reset - never on a verified own
    // focus advance, whose continuation the press queue spends.
    focusBreakEpoch: number;
    // Own focus target the apply lane is about to actuate this
    // synchronous dispatch (set by capture-loop from the reply
    // focus request; the transition note only preserves the
    // epoch when the landing matches it, never seeds an advance).
    ownFocusExpectation: string | null;
    // Spend-once latch for clear focus requests, keyed
    // `${id}\u0000${rev}`: a clear already spent (called, or
    // terminally refused) in this generation never re-spends on a
    // retained re-emission, even when its feedback never reached
    // core. Cleared with the generation (clearRetained).
    spentFocusClearKey: string | null;
    // Verified own focus advance, pinned only by applyOutcome
    // from the called, read-back-proved feedback (pre->post) of
    // the dispatched reply's explicit-command focus request: a
    // queued cut stamped on the `from` window may continue onto
    // the `to` window exactly once when the live foreground is
    // `to`. Automatic-admission, focus-follows-cursor, and
    // positive-close requests never licence a continuation
    // (their feedback carries the same id shape, so the cause
    // gate in applyOutcome is what excludes them).
    ownFocusAdvance: { readonly from: string | null; readonly to: string } | null;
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
    // Retired at apply start only on proven ends (see the
    // pruneViewDispatched closure in shell-host.ts): published,
    // evidenced, unproven, and latest-applied ops stay fenced.
    viewDispatched: Set<string>;
    // View ops dispatched but not yet proven applied (post readback
    // did not show the target), keyed by op with the dispatched
    // (output, native target) recorded at mark time: the core omits
    // a static standalone view from transfers while selector
    // authority is unproved, so lane absence alone can never retire
    // these fences - a later redesignation republishing the same op
    // would retry the native write. Retained until proven applied
    // (dispatch readback or late live arrival), refused-delivery
    // death, or generation rotation (KDE unprovenViewOps precedent,
    // 51eb42db). The recorded target lets any live-arrival proof
    // run per output even after the op settles absent or held.
    viewUnproven: Map<string, { readonly out: string; readonly ws: string }>;
    // Latest proven-applied view op per output: retains that op's
    // fence until a newer op proves applied for the same output.
    appliedViewTarget: Map<string, string>;
    // Owned member sends already spent this generation, keyed
    // `${op}/${win}` and armed immediately before the first
    // monitor move or the no-call receipt, so a possibly
    // executed write never repeats (stage 4b-2). Key separator
    // "/" cannot appear in an opaque id.
    memberAttempted: Set<string>;
    // Latest sticky spend per window this generation:
    // win -> `${target}/${cmdSeq}` with null cmdSeq included
    // (mirrors the shell-host fence wiring). One entry per
    // window, retained while rows publish the property at any
    // authority, retired when a row drops it, pruned against
    // the live roster, and cleared with the generation.
    stickyAttempted: Map<string, string>;
    // Logical home per window from the last applied reply:
    // the owned member receipt's logical preimage (the current
    // reply already commits the mover to its target).
    replyHomes: Map<string, { readonly out: string; readonly ws: string }>;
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
    // Which wired windows carry the owned-only user-time
    // subscription, so a mode flip rewires exactly those whose
    // subscription set no longer matches the current mode.
    ownedWindowWiring: Set<WindowLike>;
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
    // Live row census from the same publication (bound or born
    // unbound); the static-secondary proof counts rows from it.
    // Replaced and cleared together with the bindings above.
    workspaceRowIdentities: Set<string>;
    workspaceBindingsGeneration: number;
    // (out, logicalId) -> core tiling mode from the same accepted
    // reply publication as the bindings above (capture-loop owns
    // the write). The app menu reads the current workspace mode
    // from here only behind the resolver's own generation and
    // binding proofs; cleared together with the bindings.
    workspaceModes: Map<string, "tiled" | "floating">;
    // (out) -> accepted core logical view id from the same accepted
    // reply publication as the bindings/modes above (capture-loop
    // owns the write). Owned-mode workspace rows carry no native
    // bind, so the tiling-toggle resolver reads its scope from
    // here (proved against the live row census) instead of the
    // native binding snapshot; the bindings generation stamp
    // fences it and clearRetained retires it with the bindings.
    workspaceViews: Map<string, string>;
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
    // The single delayed rearm for a failed WaitWorldWake on the
    // bound generation: GLib source id of the one pending timeout,
    // or null while a wait is parked or no rearm is owed. Cancelled
    // on disposal, sleep, and every generation fence (the capture
    // wake cancel owns the removal; the callback re-checks the
    // generation before it may park again).
    waitRearmId: number | null;
    // The single bounded post-hold wake for held Wayland resize
    // entries (capture-loop armWaylandWake): GLib source id of
    // the one pending timeout, or null while none is armed. The
    // owed flag keeps a wake whose dispatch met an in-flight
    // capture instead of losing it. Both are cancelled/cleared on
    // disposal, sleep, session loss, and generation change; the
    // callback re-checks the settings generation before firing.
    waylandWakeId: number | null;
    waylandWakeOwed: boolean;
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
    // Bumped synchronously at every native-mode sleep fence
    // (sleep start, or a first wake with no preceding start):
    // bind/settings/capture flights begun before the fence hold
    // the old value and drop their answers on it, so a stale
    // in-flight reply can never apply across the sleep edge
    // while the binding itself is retained.
    sleepEpoch: number;
    // A monitors-changed signal landed while sleeping: the
    // wake runs the existing hotplug gate (pauseHotplug)
    // instead of the plain DisplayConfig refresh, so displays
    // changed during sleep fence exactly like awake ones.
    monitorsChangedWhileAsleep: boolean;
    // Topology signature of the held DisplayConfig at the sleep
    // fence (connector:index per row, sorted), or null when no
    // ready config was held. The wake's fresh fetch must echo
    // it exactly; a delta replays the monitors gate even when
    // no monitors-changed signal ever fired.
    sleepTopologySignature: string | null;
    // Signature of the last ready DisplayConfig rows ever held
    // this enable (updated only by an awake fetch finish). The
    // sleep fence falls back to it when the held config is
    // pending because a pre-sleep recovery fetch discarded the
    // ready rows, so the latched start baseline still names
    // the topology the broker model was proved against.
    lastReadyTopologySignature: string | null;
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
    // Tiler-owned visibility ledger for this enable (visibility.ts):
    // created at enable before any early return so the enable
    // sweep and every release path share one instance. Null only
    // before that construction or after teardown drops it.
    visibility: GnomeVisibility | null;
    // Developer source of the owned-mode request, captured at
    // enable; the user key is re-read live on its changed signal.
    ownedDevSwitch: boolean;
    // Drain timer for ledger residue after a toggle-off; null
    // when no drain is armed.
    ledgerDrainTimerId: number | null;
    // Section 6 hidden-window activation lane (activation.ts):
    // created at enable in owned mode only, null in native mode
    // where no user-time pick is ever judged or submitted.
    activation: GnomeHiddenActivation | null;
    // Owned-mode arm gate for visibility hide/sweep. Stage 4's
    // owned mode owns setting this; it stays false throughout
    // stage 3, which is the structural reason native mode can
    // never hide or sweep a window today.
    visibilityArmed: boolean;
    // First-start homeSeed eligibility (design section 4):
    // every window object present when owned mode was armed,
    // keyed by identity. Membership is not consumed by a
    // capture - a rejected or retried first capture seeds again,
    // and a session rebind (clearRetained) keeps the set - so
    // pre-existing windows keep their seed until the window
    // dies, while windows created later never enter it and ride
    // a null seed (core homes them to the current view).
    homeSeedWindows: WeakSet<WindowLike>;
    homeSeedSnapshotTaken: boolean;
    // Tiler-owned mode for this enable (resolveOwnedMode at
    // enable: developer switch AND probe). Selects the owned
    // handshake, report shape, arrival arm and the intent
    // controller below.
    ownedMode: boolean;
    // Owned-mode intent store + apply gate (world-intent.ts /
    // intent-apply-gate.ts). Null in native mode, where no intent
    // bytes are read, reported or written.
    intentStore: WorldIntentStore | null;
    intentGate: IntentApplyGate | null;
    // Owned two-phase apply (section 5): epoch of the latest
    // phase-1 dispatch and the cancel for its pending redraw
    // phase. A newer phase-1 dispatch, a generation fence
    // (clearRetained) or teardown supersedes the pending phase;
    // the epoch recheck at resume is the second fence.
    ownedPhaseEpoch: number;
    ownedPhase2Cancel: (() => void) | null;
    // Frozen members whose shown signal can resume the latest unspent focus.
    ownedFocusDeadline: OwnedFocusDeadline;
    // Signature of the last member/creation receipt set that
    // licensed a phase-2 follow-up wake. A phase 2 whose only
    // progress is an identical repeating receipt does not wake
    // again (the sync path's once-only member follow-up bound).
    ownedPhase2ReceiptKey: string | null;
    // Shared hotplug pause: monitors-changed gates capture without
    // retiring the session. A fresh accepted capture, ready config
    // after expiry, sleep or teardown clears the gate.
    // The epoch fences captures begun before the latest signal or expiry.
    hotplugPaused: boolean;
    hotplugEpoch: number;
    // Absolute one-shot fallback for the shared monitors-changed
    // gate: armed on the first signal only, cancelled on success,
    // sleep retirement, disable and disposal. Null when unarmed.
    hotplugGateTimerId: number | null;
    // Owned intent-store construction retry (set by the
    // extension entry when the first construction fails closed):
    // re-attempted from requestBind on existing bind events
    // only, never on a timer. Returns true when both the store
    // and its gate are in place.
    intentRetry: (() => boolean) | null;
    // Per native transient root: a refusal is not retried for
    // the same active target, and repeated move-aways are bounded.
    carryFamilies: Map<WindowLike, OwnedCarryRecord>;
    // A skipped root may be outside the captured inventory while
    // its group is still live. Keep its log deduplication separate.
    carrySkipReasons: Map<WindowLike, string>;
}

// One native transient group's carry state (capture-loop sweep).
export interface OwnedCarryRecord {
    redisplacements: number;
    settledTarget: WorkspaceLike | null;
    failedTarget: WorkspaceLike | null;
    blockedTarget: WorkspaceLike | null;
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
        focusBreakEpoch: 0,
        ownFocusExpectation: null,
        ownFocusAdvance: null,
        spentFocusClearKey: null,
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
        viewUnproven: new Map(),
        appliedViewTarget: new Map(),
        memberAttempted: new Set<string>(),
        stickyAttempted: new Map<string, string>(),
        replyHomes: new Map<string, { readonly out: string; readonly ws: string }>(),
        pendingCreations: [],
        pendingWaylandResizes: new Map<string, PendingWaylandResize>(),
        workspaceIds: new WorkspaceLifetimeIds(),
        liveIndex: new Map<string, WindowLike>(),
        liveSet: new Set<WindowLike>(),
        liveRosterIds: new Set<string>(),
        unmanagedIds: new Set<string>(),
        lastEmittedIds: [],
        windowWiring: new Map<WindowLike, Array<() => void>>(),
        ownedWindowWiring: new Set<WindowLike>(),
        signalIds: [],
        capturePending: false,
        captureInFlight: false,
        waitParked: false,
        waitRearmId: null,
        waylandWakeId: null,
        waylandWakeOwed: false,
        commandCut: null,
        bindInFlight: false,
        bindQueued: false,
        settingsGeneration: 0,
        settingsAcceptedGeneration: -1,
        workspaceBindings: new Map<string, string>(),
        workspaceBoundIdentities: new Set<string>(),
        workspaceRowIdentities: new Set<string>(),
        workspaceBindingsGeneration: -1,
        workspaceModes: new Map<string, "tiled" | "floating">(),
        workspaceViews: new Map<string, string>(),
        menuRefresh: null,
        pagerVisibilityRefresh: null,
        stripTeardown: null,
        waitEpoch: 0,
        disposed: false,
        lastObserved: null,
        resumeRoster: null,
        sleeping: false,
        sleepEpoch: 0,
        monitorsChangedWhileAsleep: false,
        sleepTopologySignature: null,
        lastReadyTopologySignature: null,
        unwatchPrepareForSleep: null,
        awaitingRecoveryDisplayConfig: false,
        freshHandshakeRequired: false,
        visibility: null,
        activation: null,
        visibilityArmed: false,
        homeSeedWindows: new WeakSet<WindowLike>(),
        homeSeedSnapshotTaken: false,
        ownedMode: false,
        ownedDevSwitch: false,
        ledgerDrainTimerId: null,
        intentStore: null,
        intentGate: null,
        ownedPhaseEpoch: 0,
        ownedPhase2Cancel: null,
        ownedFocusDeadline: { wait: null, late: new Map(), expiryCount: 0 },
        ownedPhase2ReceiptKey: null,
        hotplugPaused: false,
        hotplugEpoch: 0,
        hotplugGateTimerId: null,
        intentRetry: null,
        carryFamilies: new Map<WindowLike, OwnedCarryRecord>(),
        carrySkipReasons: new Map<WindowLike, string>(),
    };
}

// Arm the visibility ledger for owned mode (section 7): the
// arm lands before the enable sweep and never follows the
// owned verdict anywhere else silently. Native mode stays
// disarmed, so its hide/sweep/release paths stay inert. The
// arm runs unconditionally on enable, before any sweep or
// observation, and reads the raw roster once: both modes seed
// positively-closed transient owners (a native parent object
// absent from that successful roster closed before this
// enable and was never observed unmanaging), while only owned
// mode takes the roster as its first-start homeSeed snapshot.
export function armOwnedVisibility(state: RuntimeState): void {
    state.visibilityArmed = state.ownedMode === true;
    snapshotArmWindows(state);
}

// Snapshot the windows present right now, re-armed on every
// entry into owned mode so windows created during a native
// interval seed into the next cycle. A failed or non-array
// read leaves that arm's additions empty in both modes (no
// home seeds, nothing marked closed). Raw roster membership
// is the absence witness for closed parents: bounded to this
// one read, never the scope-filtered capture roster or the
// actor-liveness-filtered live set, so a roster-present
// parent stays a live owner however unreadable it later is.
function snapshotArmWindows(state: RuntimeState): void {
    if (state.ownedMode === true) {
        state.homeSeedSnapshotTaken = true;
    }
    try {
        const wins = global.display.list_all_windows();
        if (!Array.isArray(wins)) {
            return;
        }
        const present = new Set<WindowLike>();
        for (const win of wins) {
            if (win !== null && typeof win === "object") {
                present.add(win);
                if (state.ownedMode === true) {
                    state.homeSeedWindows.add(win);
                }
            }
        }
        for (const win of wins) {
            if (win === null || typeof win !== "object") {
                continue;
            }
            // Malformed or throwing parent getters prove
            // nothing: only an object owner this successful
            // roster omits is positively closed.
            try {
                const owner: unknown = win.get_transient_for();
                if (owner !== null && typeof owner === "object" && !present.has(owner as WindowLike)) {
                    state.unmanagedWindows.add(owner as WindowLike);
                }
            } catch (error) {
                void error;
            }
        }
    } catch (error) {
        void error;
    }
}

// Only arm-time snapshot objects seed. Native mode never
// snapshots, so nothing is eligible there; a failed arm-time
// read leaves nothing eligible until the next arm.
export function isHomeSeedEligible(state: RuntimeState, win: WindowLike): boolean {
    if (state.ownedMode !== true) {
        return false;
    }
    return state.homeSeedSnapshotTaken && state.homeSeedWindows.has(win);
}

export function clearRetained(state: RuntimeState): void {
    // A pending hidden-window activation (deferred pick or
    // unanswered fallback) belongs to the dead generation too:
    // cancel both sources here, with generation stamps at fire
    // time as the second fence.
    try {
        state.activation?.cancelPending();
    } catch (error) {
        void error;
    }
    // A pending owned phase 2 belongs to the dead generation:
    // cancel its redraw later and advance the epoch so a
    // callback already queued elsewhere drops on its recheck.
    state.ownedPhaseEpoch += 1;
    const ownedPhase2Cancel = state.ownedPhase2Cancel;
    cancelOwnedFocusDeadline(state);
    state.ownedPhase2Cancel = null;
    try {
        ownedPhase2Cancel?.();
    } catch (error) {
        void error;
    }
    state.retained = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };
    // Carry conflict/skip state belongs to the dead generation:
    // a rebind re-judges every group from live facts.
    state.carryFamilies.clear();
    state.carrySkipReasons.clear();
    state.creationSpent.clear();
    state.viewDispatched.clear();
    state.viewUnproven.clear();
    state.appliedViewTarget.clear();
    state.memberAttempted.clear();
    state.stickyAttempted.clear();
    state.replyHomes.clear();
    state.pendingCreations = [];
    state.pendingWaylandResizes.clear();
    state.waylandWakeOwed = false;
    // Queued explicit commands belong to the dead generation: they
    // must never ride a later bind as if freshly pressed.
    state.commandQueue = [];
    // A retained command cut belongs to the dead generation too.
    state.commandCut = null;
    // Authority loss is an origin reset: presses stamped before
    // it can never merge with (or reprove onto) later presses.
    state.focusBreakEpoch += 1;
    state.ownFocusExpectation = null;
    state.ownFocusAdvance = null;
    state.spentFocusClearKey = null;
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
    state.workspaceRowIdentities.clear();
    state.workspaceBindingsGeneration = -1;
    state.workspaceModes.clear();
    state.workspaceViews.clear();
    // Generation loss: overlays strict-hide and the pager
    // projection clears with the retained lanes above.
    state.presentation?.dropGeneration();
}

// Synchronous cancel of an armed show-settle wait: the pending
// later is removed so no stale callback can fire (identity-
// checked inert after the cancel). Callers: extension teardown,
// and the overview-hidden wake, which must capture at the
// presentation boundary rather than ride a before-redraw later
// a stalled frame clock may never fire. Authority retirement
// retains the wait instead, keeping the causal gate across
// generations.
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

// GNOME host default for border radius (the schema default):
// used only when its double read is unreadable, so the border
// group still rides complete instead of falling back to the
// shared core default. A readable read always wins.
const GNOME_DEFAULT_BORDER_RADIUS = 10;

export interface GnomeSettingsSnapshot {
    // Raw values in canonical wire order (the shared client orders
    // again on encode). Only honestly read values ride: a missing
    // settings object, a missing getter, a throw, or a wrong-typed
    // read omits that key - never a guessed or clamped substitute,
    // the one exception being borderRadius's GNOME schema default
    // above - and the core keeps its last-good/default for the
    // omission while valid siblings still apply.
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
// any unreadable member omits the whole group, except
// borderRadius, which falls back to the GNOME schema default.
// cursorWarp is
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
    if (state.ownedMode) {
        // Owned mode: the user's workspace-mode choice becomes
        // effective (design section 9) and core honours the
        // requested mode for hostOwned:false. An unreadable or
        // out-of-grammar value omits the key and core keeps its
        // last-good/default. Note core ignores homeSeeds under a
        // shared mode (seed homing refuses Shared); that is core
        // semantics, not worked around here.
        const ownedMode = extensionStringTri(state, "workspace-mode");
        if (ownedMode === "per-output-local" || ownedMode === "shared") {
            values.push(["mode", ownedMode]);
        }
    } else {
        const gates = readWorkspaceGates(state);
        if (gates !== null) {
            values.push(["mode", gates[0] ? "per-output-local" : "shared"]);
        }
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
    const borderRadius = extensionDoubleTri(state, "border-radius") ?? GNOME_DEFAULT_BORDER_RADIUS;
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
    // The settings handler flips `state.focusFollowsCursor` before
    // calling this on enable, so the flag refreshes exactly when
    // arming; while off it may go stale, and off-mode facts ignore it.
    let suspended = true;
    try {
        const focus = global.display.get_focus_window();
        suspended = focus !== null && focus?.is_fullscreen() !== false;
    } catch (error) {
        void error;
    }
    tracker.setFullscreenSuspended(suspended);
}
