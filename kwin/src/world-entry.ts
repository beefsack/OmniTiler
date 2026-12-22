// World production entry (strict v4): the single active KDE policy path
// over the sole broker (DiscoverWorld/DescribeWorld). The broker owns ALL
// sequencing (obs/reqSeq/cmdSeq) and its clock: this adapter owns the
// per-capture source correlation, the local native-invalidation watermark,
// and local shortcut command identities. KWin shortcut commands ride the
// next capture's positional `inlineCommands` array and settle from the
// same reply's `inlineResults`; the external queue/take lanes remain for
// other senders. The legacy plan route and the v1 direct report route are
// removed; Planner is the SOLE workspace policy: every
// selection/send/migration shortcut builds a world command; this module
// never decides trailing reuse/creation, history, hotplug mapping, or
// relative/numbered resolution locally. Native code owns only observation
// plus safe actuation with no silent fallback.

import { connectSignal, readSignal } from "./signal-capability";
import { registerWorldShortcuts } from "./world-shortcuts";
import { createNativePreimageStore, mapWorldStatePropertyToPreimage } from "./world-native-preimage";
import { createNativeRecoveryCoordinator, type NativeRecoveryHost } from "./world-native-recovery";
import { createNativeStateExecutor, createNativeStateHost } from "./world-native-state";
import { createWorldApplyHost, createWorldNativeToggles } from "./world-native";
import { applyWorldRoster, createWorldRosterSpendState } from "./world-roster";
import type { WorldRosterFeedback } from "../../ts/world-client/src/index";
import type { FocusChangesCut, FrozenFocusPrefix } from "../../ts/world-client/src/index";
import {
    createWorldPresentationSubscriber,
    PRESENTATION_EFFECT_CLEAR_METHOD,
    PRESENTATION_EFFECT_HIDE_METHOD,
    PRESENTATION_EFFECT_INTERFACE,
    PRESENTATION_EFFECT_OBJECT,
    PRESENTATION_EFFECT_SERVICE,
    PRESENTATION_EFFECT_SET_METHOD,
    type WorldPresentationSubscriber,
} from "./world-presentation";

import { createWorldIntentStore } from "./world-intent-store";

// Compile-time source identity (retired source-rev module inlined here so
// the installed bundle keeps baking it): the installed KWin bundle build
// (build:installed) bakes the release archive's OMNITILER_SOURCE_REV into
// this constant through an esbuild define; ordinary npm builds resolve
// deterministically to the local-dev fallback. The value is bounded to a
// git revision (40 or 64 lowercase hex) so the constant can never carry
// arbitrary data. The world ready log carries it so the release archive's
// baked-rev grep keeps passing; no transport or behavior effect.
declare const __OMNITILER_SOURCE_REV__: string | undefined;
// Compile-time trace gate: trace builds define "1", ordinary builds define
// "0", so `typeof __OMNITILER_TRACE__ === "string"` folds per bundle and a
// statically-false gate drops the single probe construction block below.
declare const __OMNITILER_TRACE__: string | undefined;

type FocusScopeTrace = {
    kind: "view" | "focus";
    out: string;
    ws: string;
    expectedView: string;
    expectedWin: string | null;
    liveView: string | null | undefined;
    homeOut: string | undefined;
    homeWs: string | undefined;
    membership: boolean | undefined;
    refId: string | null | undefined;
    liveId: string | null | undefined;
    viewSignal: string | null;
    activationSignal: string | null;
    invalidBefore: string;
    invalid: string | undefined;
    viewInvalid: boolean | undefined;
    activationMatches: boolean | undefined;
    views: ReadonlyArray<{ out: string; native: string }> | null | undefined;
    activationInvalid: boolean | undefined;
    viewsMatch: boolean | undefined;
    viewCount: number;
    activationCount: number;
    viewProved: boolean;
    activationProved: boolean;
};

interface TraceObservedWindow { win: string; out: string; ws: string; nativeWs: string | null }
interface TraceObservation {
    focusedGlobal: string;
    closed: ReadonlyArray<string>;
    screens: ReadonlyArray<{ out: string }>;
    native: ReadonlyArray<{ out: string; current: string; order: string[] }>;
    windowFacts: ReadonlyArray<Pick<WorldObservation["windowFacts"][number], "win" | "desktops" | "onAllDesktops">>;
    domains: ReadonlyArray<{ windows: ReadonlyArray<TraceObservedWindow> }>;
    minimized: ReadonlyArray<TraceObservedWindow>;
}

type InlineSettlement = {
    clientCmd: string;
    result: WorldReplyResult | null;
    failedKind: string | null;
};

interface WorldTraceProbe {
    noteFocusScope(exit: FocusScopeTrace): void;
    noteFocusActivation(branch: "own" | "unproved", scope: "view" | "focus" | undefined, serial: number, argc: number, win: string | null): void;
    noteFocusChangesSent(flight: CaptureFlight, replay: boolean): void;
    noteAdded(added: object): void;
    noteDebounceStart(): void;
    noteDebounceFire(): void;
    noteSend(sourceToken: string, observation: TraceObservation | null): void;
    noteReply(sourceToken: string): void;
    // Bounded float/state-target diagnostics (trace builds only): submit
    // records the press/submitted basis per command; the apply pair
    // isolates this flight's per-window core intent, observation facts and
    // newly recorded frame/state attempts so a rapid-toggle run can locate
    // the first per-window divergence instead of aggregate geometry counts.
    // All value formatting/validation lives in the gated implementation;
    // call sites pass raw values only.
    noteTraceCommand(info: {
        op: unknown; clientCmd: unknown; press: unknown; submitted: unknown; focusPress: unknown; rect: unknown;
    }): void;
    noteTraceSent(sourceToken: string, clientCmds: ReadonlyArray<string>): void;
    noteTraceApplyBegin(flight: CaptureFlight): void;
    noteTraceApplied(
        flight: CaptureFlight,
        parsed: WorldReply,
        fresh: WorldObservation,
        takePairs: ReadonlyArray<InlineSettlement>,
    ): void;
    setGeometryFor(
        fresh: WorldObservation,
        base: {
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => boolean;
            readLiveRect: (ref: object) => { x: number; y: number; w: number; h: number } | null;
        },
        sourceToken: string,
    ): (ref: object, rect: { x: number; y: number; w: number; h: number }) => boolean;
    noteSettlementReceipt(parsed: WorldReply): void;
    noteFixtureDescribeReceipt(parsed: WorldReply): void;
    noteFixtureClosedSent(sourceToken: string, gen: string, seq: string, observation: TraceObservation): void;
    noteFixtureArrivalSent(
        sourceToken: string, gen: string, seq: string,
        focus: ReadonlyArray<WorldFocusFeedback>, views: ReadonlyArray<WorldViewAttempt>,
    ): void;
    noteSettlementApplied(parsed: WorldReply): void;
    noteCreationReadback(parsed: WorldReply, op: string | null, ws: string | null, native: string): void;
    noteGestureSettlementDecision(
        path: "discharge" | "in-apply",
        parsed: WorldReply,
        flight: CaptureFlight,
        pending: { instance: string; serial: string; win: string } | null,
        ackPending: { instance: string; serial: string } | null,
        boundGen: string | null,
        adapter: string,
    ): void;
    noteGestureAckArmed(
        ack: { readonly instance: string; readonly serial: string; readonly gen: string },
        parsed: WorldReply,
        matched: { instance: string; serial: string; coreId: string },
    ): void;
    noteGestureAckSend(
        ack: { readonly instance: string; readonly serial: string; readonly gen: string },
        nonce: number,
    ): void;
    noteGestureAckResponse(
        nonce: number,
        status: "fenced" | "unproven" | "retired",
        reason: string,
        ack: { gen: string; instance: string; serial: string } | null,
        parsed: NativeGestureSnapshot | null,
    ): void;
    noteGestureReset(): void;
    noteReplySkipped(stage: string, gen: string, req: string, rev: string, obs: string, reason: string): void;
    noteIntentHeld(
        next: { readonly gen: string; readonly rev: string },
        prev: { readonly gen: string; readonly rev: string } | null,
        parsed: WorldReply,
    ): void;
    noteIntentCleared(
        prev: { readonly gen: string; readonly rev: string } | null,
        stage: "intent-hold" | "intent-persist",
        reason: string,
    ): void;
    noteIntentGateSkipped(
        next: { readonly gen: string; readonly rev: string },
        reason: string,
    ): void;
    stop(): void;
}
// Lifecycle-managed Map keyed by adapter state (cleaned up in stop()) without
// leaving an unused local initializer in ordinary bundles; all references
// below are compile-gated. Avoid WeakMap here due to the QV4 WeakMap.set
// crash hazard observed on asynchronous reply trace paths.
let worldTraceProbes: Map<WorldAdapterState, WorldTraceProbe>;
if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
    worldTraceProbes = new Map();
}

const SOURCE_REV_PATTERN = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

function resolveSourceRev(): string {
    const candidate: unknown =
        typeof __OMNITILER_SOURCE_REV__ === "string" ? __OMNITILER_SOURCE_REV__ : undefined;
    if (typeof candidate === "string" && SOURCE_REV_PATTERN.test(candidate)) {
        return candidate;
    }
    return "local-dev";
}
import {
    WORLD_MAX_REPLY_BYTES,
    WORLD_MAX_REQUEST_BYTES,
    compareU64,
    incrementU64,
    isCanonicalU64,
    isOpaqueId,
    utf8ByteLength,
} from "../../ts/world-client/src/index";
import {
    MAX_INLINE_COMMANDS,
    buildCaptureEnvelope,
    buildWaitRequest,
    incorporatedReportRows,
    subtractIncorporatedAttempts,
    type FrozenWorldReport,
    type WorldAttemptLanes,
    cmdFocusDirectional,
    cmdMigrateDirectional,
    cmdMoveDirectional,
    cmdResize,
    cmdSelectNumbered,
    cmdSelectPrevious,
    cmdSelectRelative,
    cmdSelectTrailing,
    cmdSendDirectional,
    cmdSendNumbered,
    cmdSendRelative,
    cmdToggleMaximize,
    cmdToggleSticky,
    cmdToggleFullscreen,
    cmdToggleOrientation,
    cmdToggleWorkspaceTiling,
    implicitSource,
    isCoreWorldReply,
    isWorldRejection,
    isWorldWaitReply,
    parseWorldReply,
    type WorldCommand,
    type WorldReply,
    type WorldRejection,
    type WorldFocusFeedback,
    type WorldViewAttempt,
    type WorldVisibilitySample,
    type WorldReplyResult,
    type WorldWaitReply,
} from "../../ts/world-client/src/index";
import { freezeWorldReportV4InnerJson } from "./world-report";
import { captureWorldObservation, type PresentationSnapshot, type WorldObservation } from "./world-observe";
import {
    GESTURE_ACK_METHOD,
    GESTURE_INTERFACE,
    GESTURE_LEASE_MS,
    GESTURE_OBJECT,
    GESTURE_SERVICE,
    GESTURE_WAIT_METHOD,
    gestureAckRequest,
    gestureWaitRequest,
    parseNativeGesture,
    type NativeGestureSnapshot,
} from "./world-gesture";
import { WorldAdapterState, type CaptureFlight } from "./world-state";
import { applyWorldReply, type AwaitingCrossingArrival } from "./world-apply";
import { decodeList } from "./qml-list";
import { normalizeNativeId } from "./native-id";
import { createWorldCloseTracker, type ClosedEvidenceToken } from "./world-close-tracker";
import {
    connectPerOutputDesktopNotify, isSeparateWorkspaceMode, perOutputDesktopStatus, type PerOutputDesktopStatus,
} from "./workspace-native";
import { createWorldCommandContext } from "./world-command-context";
import {
    createWorldSettingsLive,
    parseIsolatedSettingsSnapshot,
    readBakedDevSettings,
    type IsolatedSettingsSnapshot,
} from "./world-settings-live";
import {
    buildHandshakeRequest,
    buildSettingsRequest,
    parseConnectionError,
    parseHandshakeReply,
    parseSettingsReply,
    parseSetupError,
} from "../../ts/world-client/src/index";
import { defaultKwinCapabilities, ownApplicationIdentity } from "./world-connection";
import { normalizeScopeClassList, readBakedScopeClass, windowMatchesScopeClass } from "./scope-class";

export const WORLD_DBUS_SERVICE = "com.omnitiler.Planner";
export const WORLD_DBUS_OBJECT = "/com/omnitiler/Planner";
export const WORLD_DBUS_INTERFACE = "com.omnitiler.Planner1";
export const WORLD_DISCOVERY_METHOD = "DiscoverWorld";
export const WORLD_DESCRIBE_METHOD = "DescribeWorld";
export const WORLD_TIMEOUT_MS = 2000;
export const WORLD_DEBOUNCE_MS = 120;
export const WORLD_WAIT_METHOD = "WaitWorldWake";
// Native effect presentation-facts route (Stage 3 ingress, read-only):
// the `omnitiler-active-border` effect owns the well-known object and
// serves one held `WaitPresentationFacts` call per adapter generation.
// The request and reply are single JSON strings (the same callDBus shape
// as every other route): request
// {"instance":"...","rev":"...","leaseMs":20000}, reply
// {"v":1,"instance":"...","rev":"...","invalidation":"...",
//  "chord":0/1,"chordKnown":0/1,"gap":f64,"width":f64,"extension":f64,
//  "changed":0/1,"superseded":0/1,"available":0/1}. A mismatched
// identity completes immediately with the fresh snapshot; otherwise the
// effect holds the call until a fact changes or the bounded lease expires.
export const EFFECT_FACTS_SERVICE = "com.omnitiler.ActiveBorder";
export const EFFECT_FACTS_OBJECT = "/com/omnitiler/ActiveBorder";
export const EFFECT_FACTS_INTERFACE = "com.omnitiler.ActiveBorder1";
export const EFFECT_FACTS_WAIT_METHOD = "WaitPresentationFacts";
// Held-call lease, service-wake scale (the effect clamps to 1-60 s
// server-side). The host watchdog below reuses WAIT_HOST_DEADLINE_MS.
export const EFFECT_FACTS_LEASE_MS = 20000;
// Host call deadline for long-held callDBus (verified, not invented):
// KWin scripting.cpp uses sessionBus().asyncCall(message) with no timeout
// argument (default -1); Qt passes it to libdbus, which substitutes
// _DBUS_DEFAULT_TIMEOUT_VALUE (25 s); errors and timeouts only log and
// never invoke the JS callback. Every long-held callDBus (the generation
// wait below, plus host-deadline discovery recovery) therefore carries a
// watchdog at this deadline that rediscovers and re-arms even with zero
// native events. Normal 2 s capture/command timing is untouched.
export const WAIT_HOST_DEADLINE_MS = 25000;

export interface WorldEntryOverrides {
    readonly workspace?: unknown;
    readonly options?: unknown;
    readonly owner?: unknown;
    readonly adapter?: unknown;
    readonly callDbus?: (
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void;
    readonly scheduleOnce?: (delayMs: number, callback: () => void) => () => void;
    readonly log?: (message: string) => void;
    readonly gestureActive?: () => boolean;
    readonly registerShortcutFn?: (name: string, text: string, sequence: string, callback: () => void) => boolean;
    readonly readWorkspaceModeFn?: () => unknown;
    // Startup-consumed shortcut profile seam (main.xml `shortcutProfile`,
    // legacy `readProfileFn` parity): validated once at startup, never
    // re-read for behavior. Offline only, no KGlobalAccel writes.
    readonly readProfileFn?: () => unknown;
    // Saved default-tiling seam (legacy `defaultTiled` parity): the raw
    // saved value for the core seed policy. Defaults to the KWin script
    // `defaultTiled` config key (backfill `true`); never per-workspace
    // policy, which rides the core reply rows.
    readonly readDefaultTiledFn?: () => unknown;
    readonly readInnerGapFn?: () => unknown;
    readonly readOuterGapFn?: () => unknown;
    readonly readSameAxisMoveFn?: () => unknown;
    // R-MAX-06 born-maximized seam (main.xml `bornMaximized`): resolved
    // live per admission so a deliberate Options reload applies to
    // subsequent admissions with no restart and no state rebuild.
    readonly readBornMaximizedFn?: () => unknown;
    // Validated R-WS-12 G-37 migration source-refill seam (main.xml
    // `migrationSourceRefill`): resolved live per report so a deliberate
    // Options reload applies to subsequent migrations with no restart.
    // Changing it never moves an already-migrated workspace.
    readonly readMigrationSourceRefillFn?: () => unknown;
    readonly readSwitchTargetFn?: () => unknown;
    readonly readFreshPlacementFn?: () => unknown;
    readonly readFocusFollowsCursorFn?: () => unknown;
    // Native-only seams (never workspace policy): the fixed-size
    // predicate reader and the fixed-origin decorator.
    // Native effect presentation-facts seam (read-only, no policy): the
    // transport for the held `WaitPresentationFacts` call on the effect's
    // well-known object. Same callDBus shape as every other route
    // (service/path/iface/method plus one JSON payload string). Absent
    // skips the facts lane entirely (unknown facts hide presentation);
    // production wires the global callDBus, offline tests inject exact
    // replies or omit the seam.
    readonly effectCallDbus?: (
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void;
    // Native effect gesture-facts route (read-only, no policy): the
    // `omnitiler` gesture effect owns the well-known object and serves one
    // held `WaitGesture` call per adapter generation. Absent skips the lane
    // entirely (unknown facts omit ingress truthfully); production wires
    // the global callDBus, offline tests inject exact replies or omit.
    readonly gestureCallDbus?: (
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void;
    // Renderer D-Bus caller for the native effect presentation endpoint
    // (SetPresentation/ClearPresentation): the effect remains the
    // renderer of accepted core shapes only, this only forwards the
    // subscriber payload. Defaults to the global callDBus like the legacy
    // plan adapter.
    readonly highlightCallDbus?: (
        service: string, path: string, iface: string, method: string,
        ...args: ReadonlyArray<unknown>
    ) => void;
    readonly readFixedPredicateFn?: () => unknown;
    readonly fixedOriginOf?: (win: string, ref: object) => { readonly fixedAuto: boolean; readonly fixedSuppress: boolean } | null;
    // Dev/test admission scope seam (default: the baked
    // `__OMNITILER_SCOPE_CLASS__` define, else the `scopeClass` script
    // config, else whole world): comma-joined string or array of exact
    // `resourceClass` identities, validated once at startup. Offline tests
    // pass `scopeClass` directly.
    readonly scopeClass?: string | readonly string[];
    // Offline generic-host fixtures alone can simulate an independent
    // roster. KWin never exposes this value as a user setting.
    readonly sharedNativeRoster?: false;
    readonly readScopeClassFn?: () => unknown;
    readonly devSettingsJson?: string;
    // Compatibility seams accepted from the production entry: generation is
    // superseded by authenticated discovery (never used as the core
    // generation); floatIntent enables opaque intent persistence (bounded
    // seed before the first admissible report, accepted core writes
    // persisted verbatim); the tiling callback fires after each applied
    // reply with the live snapshot.
    readonly generation?: unknown;
    readonly floatIntent?: boolean;
    readonly onWorkspaceTilingChanged?: (snapshot: { scope: string; tiled: boolean; defaultTiled: boolean }) => void;
    // Tray-only seeding seam: invoked once on a changed planner generation
    // (authenticated discovery bind) and on KWin configChanged, never per
    // applied reply. Production entry republishes the tray snapshot there.
    readonly onTraySnapshotResync?: () => void;
}

export interface WorldEntryHandle {
    readonly stop: () => void;
    readonly requestFocus: (direction: unknown) => void;
    readonly requestMove: (direction: unknown) => void;
    readonly requestResize: (direction: unknown, mode: unknown) => void;
    readonly requestToggleOrientation: () => void;
    readonly requestFloat: () => void;
    readonly requestSticky: () => void;
    readonly requestMaximize: () => void;
    readonly requestFullscreen: () => void;
    readonly requestWorkspaceSelect: (index: unknown) => void;
    readonly requestWorkspaceMove: (index: unknown, follow?: unknown) => void;
    readonly requestWorkspacePrevious: () => void;
    readonly requestWorkspaceRelative: (delta: unknown) => void;
    readonly requestWorkspaceRelativeMove: (delta: unknown, follow?: unknown) => void;
    readonly requestSendToOutput: (direction: unknown, follow?: unknown) => void;
    readonly requestWorkspaceMigrate: (direction: unknown) => void;
    readonly getWorkspaceTilingSnapshot: () => { scope: string; tiled: boolean; defaultTiled: boolean };
    readonly requestWorkspaceTilingToggle: () => void;
}

function readProp(value: object, property: string): unknown {
    try {
        return Reflect.get(value, property);
    } catch (error) {
        void error;
        return undefined;
    }
}

function mintAdapterId(provided: unknown): string | null {
    if (isOpaqueId(provided)) {
        return provided as string;
    }
    // Deterministic per-process token is the caller's job; without one we
    // refuse rather than invent an unstable namespace.
    return null;
}

// Fresh adapter incarnation per script evaluation: the stable production
// base plus a Date/random suffix (opaque, bounded). Fresh per evaluation
// with overwhelming probability, so reset request/command counters open a
// fresh sequence namespace against the retained Planner.
export function mintAdapterIncarnation(): string {
    return `kwin-world-adapter-${Date.now().toString(36)}-${Math.floor(Math.random() * 0x100000000).toString(36)}`;
}

function isDirection(value: unknown): value is "left" | "right" | "up" | "down" {
    return value === "left" || value === "right" || value === "up" || value === "down";
}

export function startWorldAdapterEntry(overrides: WorldEntryOverrides = {}): WorldEntryHandle | null {
    const liveWorkspace: unknown = overrides.workspace !== undefined
        ? overrides.workspace
        : (() => {
            try {
                const candidate: unknown = workspace;
                return typeof candidate === "object" && candidate !== null ? candidate : null;
            } catch (error) {
                void error;
                return null;
            }
        })();
    if (typeof liveWorkspace !== "object" || liveWorkspace === null) {
        return null;
    }
    const surface = liveWorkspace as object;
    if (typeof readProp(surface, "windowList") !== "function") {
        return null;
    }
    if (!isOpaqueId(overrides.owner)) {
        return null;
    }
    const owner = overrides.owner as string;
    const adapter = mintAdapterId(overrides.adapter ?? "kwin-world-adapter");
    if (adapter === null) {
        return null;
    }
    let callDbus = overrides.callDbus;
    if (callDbus === undefined) {
        try {
            const native: unknown = callDBus;
            if (typeof native !== "function") {
                return null;
            }
            callDbus = (service, path, iface, method, payload, callback) => {
                try {
                    (native as (...a: ReadonlyArray<unknown>) => void)(service, path, iface, method, payload, callback);
                } catch (error) {
                    void error;
                }
            };
        } catch (error) {
            void error;
            return null;
        }
    }
    const scheduleOnce = overrides.scheduleOnce ?? ((delayMs, callback) => {
        try {
            const timer = new QTimer();
            timer.interval = delayMs;
            timer.singleShot = true;
            timer.timeout.connect(() => {
                try {
                    callback();
                } catch (error) {
                    void error;
                }
            });
            timer.start();
            return () => {
                try {
                    timer.stop();
                } catch (error) {
                    void error;
                }
            };
        } catch (error) {
            void error;
            return () => undefined;
        }
    });
    const log = overrides.log ?? ((message: string): void => {
        try {
            console.log(message);
        } catch (error) {
            void error;
        }
    });
    const state = new WorldAdapterState(adapter, owner);
    let stopped = false;
    let debounceArmed = false;
    let dispatchTimerCancel: (() => void) | null = null;
    // Native-debounce identity: preempting a command cancels the armed 120
    // ms timer, and the epoch below retires its callback (cancel is
    // best-effort) so the stale fire never dispatches a trailing capture.
    let debounceEpoch = 0;
    let presentationDispatchReady = false;
    // A successful native send without exact arrival can arm a scheduling
    // hint by native lifetime id, not by the transient scripting wrapper.
    type CrossingArrival = AwaitingCrossingArrival & { readyRef: object | null };
    const crossingArrivals = new Map<string, CrossingArrival>();
    // No DescribeWorld round may start while a DiscoverWorld round is
    // outstanding: the generation it would carry is known-stale (rebind
    // window) or absent (startup, already gated by boundGen).
    let discoverOutstanding = false;
    // FIFO of local shortcut intents awaiting (or riding) one capture, in
    // press order. There is no locally filed queue envelope: every entry
    // rides the next capture's positional `inlineCommands` array and
    // settles from the same reply's `inlineResults`. Drag-verdict and
    // B9-continuation traffic parks here through submitCommandInner under
    // the same fail-fast single-flight validation (a pending intent or a
    // capture flight refuses as busy). keepSubject is LOCAL routing only
    // (float-origin fallback keeps its press-time subject); it never rides
    // the wire.
    type Seal = {
        guard: number;
        watermark: string;
        prefix: FrozenFocusPrefix;
        report: FrozenWorldReport;
        delivered: WorldAttemptLanes;
        closed: ClosedEvidenceToken;
        gesture: CaptureFlight["gesture"];
        foreground: string;
        subject: string | null;
        torn: boolean;
        trace: TraceObservation | null;
        bytes: number;
        started: boolean;
        // One inline-free drain was already spent proving no admission on a
        // full broker queue; a second refusal drops this segment instead of
        // ping-ponging. proofOwed is separate: every fresh send after any
        // accepted capture that advanced the broker watermark floor must
        // reprove the cut until the seal's work is settled. Exact byte
        // retransmission is not a fresh send.
        fullDrained: boolean;
        proofOwed: boolean;
    };
    type InlineIntent = {
        command: WorldCommand;
        keepSubject: boolean;
        clientCmd: string;
        gen: string;
        seal?: Seal;
        // True while this intent belongs to an outstanding capture (or its
        // exact/definitive replay); only retirement or a definitive refusal
        // clears it.
        sent: boolean;
        // One inline-free drain was already spent on a full broker queue for
        // this unsealed identity; a second refusal drops the batch.
        fullDrained?: boolean;
    };
    // One immutable capture batch: the exact inner report bytes and inline
    // array bytes are retained separately so a definitive not-run rebuild
    // never slices serialized JSON, while an ambiguous delivery replays the
    // exact envelope. A non-null drain marks the one inline-free capacity
    // observation owed after `queue-full`.
    type FlightBatch = {
        intents: InlineIntent[];
        seal: Seal | null;
        inner: string;
        inline: string | null;
        drain: DrainState | null;
        // Bounded definitive rebuilds (busy/unavailable/pre-ready all-not-run).
        definitiveAttempts: number;
    };
    type DrainState = {
        intents: InlineIntent[];
        seal: Seal | null;
        // owed: drain not yet sent; sending: a drain flight owns the wire;
        // apply: the drain reply was accepted and its apply/durability
        // resolution owns the resume.
        phase: "owed" | "sending" | "apply";
        attempts: number;
        // A pre-ready or locally unsendable drain waits for newer native evidence.
        blockedAt: string | null;
        // Current capture source carrying the drain (for batch cleanup).
        flightSource: string | null;
    };
    let subjectSignalsCovered = true;
    let subjectGuard = 0;
    let signalDepth = 0;
    let ownScopeDepth = 0;
    let registeredPress: { guard: number; gen: string | null; clientCmd?: string | null } | null = null;
    let captureReplay: {
        envelope: string; flight: CaptureFlight; headOp: string | null;
        exact: boolean; attempts: number;
    } | null = null;
    let sealResetRequired = false;
    let rendererSealFence: { guard: number; watermark: string; torn: boolean } | null = null;
    const rendererSealCurrent = (): boolean => rendererSealFence === null ||
        (!rendererSealFence.torn && rendererSealFence.guard === subjectGuard && rendererSealFence.watermark === state.currentInvalid);
    const pendingInline: InlineIntent[] = [];
    // An inline-free observation capture owed after `queue-full` proved no
    // admission of one held batch. The sealed press-cut proof stays owed
    // until the drain applies (or its durability hold resolves); a skipped
    // drain fails the sealed cuts closed instead of retrying them.
    let queueFullDrain: DrainState | null = null;
    const MAX_INLINE_DEFINITIVE_RETRIES = 2;
    const MAX_INLINE_EXACT_REPLAYS = 3;
    let discCounter = 0;
    let sourceCounter = 0;
    // Per-producer-lifetime monotonic capture sequence (canonical decimal
    // u64, 1-based) minted alongside the source: transport only, never core
    // sequencing. Same-lifetime rediscovery keeps it monotonic (the broker
    // floor refuses rewound sequences); only a fresh producer lifetime
    // (fresh entry) restarts it.
    let sourceSeq = "0";
    // Exact capture batches keyed by their flight source: intents, the
    // frozen seal (if any), the immutable raw chunks, and the drain marker.
    // Set only when a capture carries local work; consumed on acceptance or
    // a definitive refusal, and never retained across a terminal path.
    const flightBatches = new Map<string, FlightBatch>();
    // Adapter-owned logical<->native mapping snapshot for report bindings,
    // converged from accepted replies (Planner-owned) plus pending tokens.
    // Keyed per (output, native): the separate grid carries a
    // distinct logical identity per output cell, so one native id maps to
    // one logical per output. Only the logical id and output converge here;
    // pin/disp/managed are derived per report in pinRetained below (never
    // stored constants).
    const logicalOfNative = new Map<string, { logical: string; out: string }>();
    const bindingKey = (out: string, native: string): string => `${out}\u0000${native}`;
    const detaches: Array<() => void> = [];
    // Inline compile gates let ordinary builds strip all probe work; an
    // imported/shared boolean does not fold at these use sites in esbuild.
    // Each adapter owns bounded, fail-open trace state. The only added
    // subscription is a trace-only frameGeometryChanged one-shot attached
    // before a requested write, detached on fire/supersede/eviction/stop.
    // Timestamps are wall-clock milliseconds, not native completion proof.
    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
        const tracePending: string[] = [];
        const traceSentBySrc = new Map<string, string[]>();
        const traceRequested = new Map<string, { req: string; ref: object; gen: number; src: string; detach: (() => void) | null }>();
        let traceGeneration = 0;
        const traceEmitPending = (ev: string, extra: string): void => {
            for (const win of [...tracePending]) {
                log(`omnitiler:world:trace win=${win} ev=${ev} t=${Date.now()}${extra}`);
            }
        };
        const traceDetachRequested = (win: string): void => {
            const want = traceRequested.get(win) ?? null;
            if (want === null) {
                return;
            }
            traceRequested.delete(win);
            const done = want.detach;
            want.detach = null;
            if (done !== null) {
                try {
                    done();
                } catch (error) {
                    void error;
                }
            }
        };
        const traceRememberSent = (src: string, wins: string[]): void => {
            traceSentBySrc.delete(src);
            while (traceSentBySrc.size >= 16) {
                const oldest = traceSentBySrc.keys().next();
                if (oldest.done) {
                    break;
                }
                traceSentBySrc.delete(oldest.value as string);
            }
            traceSentBySrc.set(src, wins);
        };
        // Bounded command-subject basis (clientCmd -> press/submitted),
        // filled at submit and consumed at apply. Caps keep rapid spam
        // bounded; eviction drops the oldest unapplied press first.
        const traceCmdSubjects = new Map<string, { op: string; press: string; submitted: string }>();
        // Capture-source batch membership (source -> clientCmds), filled at
        // send and consumed at apply. Bounded like the existing sent map.
        const traceFlightCmds = new Map<string, string[]>();
        // Single global snapshot of the last-diffed attempt rows. Rows
        // carry their own win attribution plus in-row provenance (state
        // rows: the authorizing rev; frame rows: op + attemptMs); the
        // emission label only names the delivery boundary that first
        // observed them - applySrc for rows proven synchronous to one
        // flight's apply, flushSrc for rows first observed at a send-time
        // flush or an apply-begin catch-up. One snapshot (never per-source
        // bases) so every distinct row emits exactly once and is never
        // relabeled under a stale source.
        let traceAttemptSnap: string[] = [];
        // Exact-fixture close provenance (trace only): bounded membership
        // of native ids previously admitted as live in-scope windowFacts
        // on earlier sent captures. The close tracker inventories the
        // whole native world, so a closed id is emitted only when it was
        // positively proven fixture before this capture; unknown ids
        // fail closed (never emitted). FIFO eviction bounds the set.
        const traceFixtureProven = new Set<string>();
        const traceFixtureFocusParents = new Map<string, string>();
        const TRACE_FIXTURE_PROVEN_MAX = 256;
        // Trace value validators mirror the production wire contract
        // (isOpaqueId length and charset for identifiers), never a
        // narrower guess, so dotted, underscored and long source/window
        // ids survive intact instead of collapsing to "-".
        const traceDiagId = (value: unknown): string => (
            isOpaqueId(value) ? value as string : "-"
        );
        const traceLogSafe = (line: string): void => {
            try {
                log(line);
            } catch (error) {
                void error;
            }
        };
        let traceLastRetiredGesture: { gen: string; instance: string; serial: string; coreId: string } | null = null;
        // Bounded explicit correlation storage (avoid WeakMap due to the QV4
        // WeakMap.set crash hazard on asynchronous reply trace paths).
        const traceAckByPending = new Map<string, {
            ackRef: { readonly instance: string; readonly serial: string; readonly gen: string };
            gen: string; req: string; rev: string; obs: string; instance: string; serial: string; coreId: string;
        }>();
        const traceAckCorrelations = new Map<number, {
            gen: string; req: string; rev: string; obs: string; instance: string; serial: string; coreId: string;
        }>();
        const traceIntentMeta = new Map<string, {
            ref: { readonly gen: string; readonly rev: string };
            gen: string; req: string; rev: string; obs: string;
        }>();
        // Canonical broker/reply clock stamps only (rev, nativeInvalid,
        // local watermark, attemptMs share the u64 shape).
        const traceDiagStamp = (value: unknown): string => (
            typeof value === "string" && isCanonicalU64(value) ? value : "-"
        );
        const traceEmitSettlementSnapshot = (phase: "receipt" | "apply", parsed: WorldReply): void => {
            const gen = traceDiagId(parsed.gen);
            const req = traceDiagId(parsed.req);
            const rev = traceDiagId(parsed.rev);
            const obs = traceDiagId(parsed.obs);
            const ev = phase === "receipt" ? "settlement-receipt" : "settlement-applied";
            traceLogSafe(
                `omnitiler:world:trace ev=${ev} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                `ops=${parsed.operationSettled.length} switches=${parsed.switchSettled.length} ` +
                `gesture=${parsed.gestureSettled !== null ? "present" : "none"}`,
            );
            if (parsed.gestureSettled !== null) {
                const g = parsed.gestureSettled;
                const assoc = parsed.gestureSettledAssoc;
                traceLogSafe(
                    `omnitiler:world:trace ev=settlement-gesture phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `id=${traceDiagId(g.id)} committed=${g.committed ? "true" : "false"} ` +
                    `assocInstance=${assoc !== null ? traceDiagId(assoc.instance) : "-"} ` +
                    `assocSerial=${assoc !== null ? traceDiagId(assoc.serial) : "-"} ` +
                    `assocCoreId=${assoc !== null ? traceDiagId(assoc.coreId) : "-"}`,
                );
            }
            for (const row of parsed.operationSettled) {
                traceLogSafe(
                    `omnitiler:world:trace ev=settlement-operation phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `win=${traceDiagId(row.win)} kind=${traceDiagId(row.kind)} op=${traceDiagId(row.op)} ` +
                    `outcome=${traceDiagId(row.outcome)} cause=${traceDiagId(row.cause)}`,
                );
            }
            for (const row of parsed.switchSettled) {
                const shown = row.failed.slice(0, 8).map((w) => traceDiagId(w)).join(",");
                const failedStr = shown !== "" ? shown : "-";
                const omitted = Math.max(0, row.failed.length - 8);
                const base =
                    `omnitiler:world:trace ev=settlement-switch phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `out=${traceDiagId(row.out)} op=${traceDiagId(row.op)} outcome=${traceDiagId(row.outcome)} ` +
                    `focus=${traceDiagId(row.focus)} fallback=${row.fallback ? "true" : "false"} failed=${failedStr}`;
                traceLogSafe(omitted > 0 ? `${base} failedOmitted=${omitted}` : base);
            }
        };
        const traceDiagRect = (value: unknown): string => {
            if (Array.isArray(value) && value.length === 4 &&
                (value as ReadonlyArray<unknown>).every((n) => typeof n === "number" && Number.isInteger(n))) {
                return (value as ReadonlyArray<number>).join(",");
            }
            return "-";
        };
        const traceDiagBool = (value: unknown): string => (
            value === true ? "1" : value === false ? "0" : "-"
        );
        // Closed command/result vocabulary for trace display (open wire
        // strings are never printed raw): unknown or overlong values
        // collapse to "-".
        const traceDiagOp = (value: unknown): string => (
            typeof value === "string" && value.length > 0 && value.length <= 32 &&
            /^[a-z-]+$/.test(value) ? value : "-"
        );
        // Closed scope-authority vocabulary (world-contract "controlled" /
        // "untouched" / "hold"); hold reasons ride traceDiagHold.
        const traceDiagAuth = (value: unknown): string => (
            value === "controlled" || value === "untouched" || value === "hold" ? value : "-"
        );
        // Hold reasons are either none ("", shown as "-") or closed
        // lowercase-hyphen tokens; anything else is not printed.
        const traceDiagHold = (value: unknown): string => (
            value === "" ? "-" : traceDiagOp(value)
        );
        // Closed native-state property vocabulary (world-contract
        // StateAttempt): never print an unrecognized property.
        const traceDiagProperty = (value: unknown): string => (
            value === "fullscreen" || value === "maximized" ||
            value === "sticky" || value === "above" ? value : "-"
        );
        // Canonical broker clock stamps only; foreign or malformed stamps
        // would pass one row off as another, so they collapse to "-".
        const traceDiagAttemptMs = (value: unknown): string => (
            typeof value === "string" && isCanonicalU64(value) ? value : "-"
        );
        // Live window DPI around the write; unreadable rides "-".
        const traceDiagDpi = (value: unknown): string => (
            typeof value === "number" && Number.isInteger(value) ? String(value) : "-"
        );
        // Observe-flight receipt/plan/transfer evidence: sent snapshot at
        // every capture send, fresh readbacks plus reply plan at every
        // accepted apply, sharing only the source token (rev rides apply
        // rows). snap=sent vs snap=fresh vs snap=reply are never merged.
        // Caps ride inline as omit counts. Never logged: titles, app ids,
        // roles, physical metadata, rects. Transfer rows have no
        // source/target arms on the wire (only target out/ws plus
        // cmdSeq): the absence is explicit, never invented.
        const OBSERVE_MAX_SCREENS = 8;
        const OBSERVE_MAX_NATIVE_OUTS = 8;
        const OBSERVE_MAX_ORDER = 8;
        const OBSERVE_MAX_WINS = 16;
        const OBSERVE_MAX_PLAN = 8;
        const OBSERVE_MAX_BINDS = 8;
        const OBSERVE_MAX_XFERS = 8;
        const OBSERVE_MAX_MEMBERS = 8;
        // Closed transfer-kind vocabulary (world-contract window/view/
        // migration); anything else collapses to "-".
        const traceDiagXferKind = (value: unknown): string => (
            value === "window" || value === "view" || value === "migration" ? value : "-"
        );
        const traceEmitFixtureDescribeReceipt = (parsed: WorldReply): void => {
            try {
                const gen = traceDiagId(parsed.gen);
                const req = traceDiagId(parsed.req);
                const rev = traceDiagStamp(parsed.rev);
                const obs = traceDiagStamp(parsed.obs);

                const wsModeByKey = new Map<string, string>();
                for (const ws of parsed.workspaces) {
                    wsModeByKey.set(
                        `${ws.out}\u0000${ws.id}`,
                        ws.mode === "tiled" || ws.mode === "floating" ? ws.mode : "-",
                    );
                }

                const xfersByWin = new Map<string, WorldReply["transfers"]>();
                for (const t of parsed.transfers) {
                    if (t.win !== "") {
                        const list = xfersByWin.get(t.win);
                        if (list !== undefined) {
                            list.push(t);
                        } else {
                            xfersByWin.set(t.win, [t]);
                        }
                    }
                }

                let frameOps = 0;
                let autoClears = 0;
                let stateTargets = 0;
                let aboveTargets = 0;
                const pendingWins: WorldReply["windows"] = [];
                const idleWins: WorldReply["windows"] = [];
                for (const w of parsed.windows) {
                    const hasFrameOp = w.frame_op !== "";
                    const hasAutoClear = w.state.some((s) => s.automaticClear === true);
                    const hasState = w.state.length > 0;
                    if (hasFrameOp) {
                        frameOps += 1;
                    }
                    if (hasAutoClear) {
                        autoClears += 1;
                    }
                    if (hasState) {
                        stateTargets += w.state.length;
                        for (const s of w.state) {
                            if (s.property === "above") {
                                aboveTargets += 1;
                            }
                        }
                    }
                    const winXfers = xfersByWin.get(w.win);
                    if (hasFrameOp || hasAutoClear || hasState || w.cmdSeq !== null || (winXfers !== undefined && winXfers.length > 0)) {
                        pendingWins.push(w);
                    } else {
                        idleWins.push(w);
                    }
                }

                const focusProjected = parsed.focusRequest !== null ? 1 : 0;
                const dragProjected = parsed.dragPreview !== null ? 1 : 0;
                const projectedTargets =
                    frameOps +
                    autoClears +
                    stateTargets +
                    parsed.transfers.length +
                    parsed.nativeCreations.length +
                    focusProjected +
                    dragProjected;

                const shownWindows = pendingWins.length >= OBSERVE_MAX_WINS
                    ? pendingWins.slice(0, OBSERVE_MAX_WINS)
                    : pendingWins.concat(idleWins.slice(0, OBSERVE_MAX_WINS - pendingWins.length));
                const windowsOmitted = Math.max(0, parsed.windows.length - shownWindows.length);

                traceLogSafe(
                    `omnitiler:world:trace ev=describe-receipt gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `ready=${traceDiagBool(parsed.ready)} consumed=${traceDiagBool(parsed.consumed)} ` +
                    `windows=${parsed.windows.length} shownWindows=${shownWindows.length} windowsOmitted=${windowsOmitted} ` +
                    `intentDesired=${parsed.intentDesired.length} ` +
                    `projectedTargets=${projectedTargets} frameOps=${frameOps} autoClears=${autoClears} ` +
                    `stateTargets=${stateTargets} aboveTargets=${aboveTargets} ` +
                    `transfers=${parsed.transfers.length} creations=${parsed.nativeCreations.length} ` +
                    `focusReq=${focusProjected} dragPreview=${dragProjected} ` +
                    `switchPending=absent gesturePending=absent ` +
                    `settledOps=${parsed.operationSettled.length} settledSwitches=${parsed.switchSettled.length} ` +
                    `settledGesture=${parsed.gestureSettled !== null ? 1 : 0}`,
                );

                for (const w of shownWindows) {
                    const wsMode = wsModeByKey.get(`${w.out}\u0000${w.ws}`) ?? "-";
                    const stateOpsStr = w.state.length === 0
                        ? "-"
                        : w.state.map((s) => (
                            `${traceDiagProperty(s.property)}=${traceDiagBool(s.value)}` +
                            `@${traceDiagAuth(s.auth)}:${traceDiagHold(s.reason)}` +
                            `#${s.cmdSeq !== null ? traceDiagStamp(s.cmdSeq) : "-"}`
                        )).join(",");
                    const winXfers = xfersByWin.get(w.win);
                    const xferOpsStr = winXfers === undefined || winXfers.length === 0
                        ? "-"
                        : winXfers.slice(0, OBSERVE_MAX_XFERS).map((t) => (
                            `${traceDiagXferKind(t.kind)}:${traceDiagId(t.op)}:${t.held ? "held" : "active"}#${t.cmdSeq !== null ? traceDiagStamp(t.cmdSeq) : "-"}`
                        )).join(",");
                    traceLogSafe(
                        `omnitiler:world:trace ev=describe-window gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                        `win=${traceDiagId(w.win)} floating=${traceDiagBool(w.floating)} ` +
                        `floatOrigin=${w.float_origin === "capacity" ? "capacity" : "-"} ` +
                        `wsMode=${wsMode} out=${traceDiagId(w.out)} ws=${traceDiagId(w.ws)} ` +
                        `frame=${traceDiagRect(w.frame)} alloc=${traceDiagRect(w.alloc)} ` +
                        `frameAuth=${traceDiagAuth(w.frame_auth)} frameHold=${traceDiagHold(w.frame_hold)} ` +
                        `memberAuth=${traceDiagAuth(w.member_auth)} memberHold=${traceDiagHold(w.member_hold)} ` +
                        `frameOp=${w.frame_op !== "" ? traceDiagId(w.frame_op) : "-"} ` +
                        `autoClear=${w.state.some((s) => s.automaticClear === true) ? "1" : "-"} ` +
                        `cmdSeq=${w.cmdSeq !== null ? traceDiagStamp(w.cmdSeq) : "-"} ` +
                        `stateOps=${stateOpsStr} xferOps=${xferOpsStr}`,
                    );
                }

                for (const t of parsed.transfers.slice(0, OBSERVE_MAX_XFERS)) {
                    traceLogSafe(
                        `omnitiler:world:trace ev=describe-op lane=transfer gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                        `op=${traceDiagId(t.op)} kind=${traceDiagXferKind(t.kind)} win=${t.win !== "" ? traceDiagId(t.win) : "-"} ` +
                        `out=${traceDiagId(t.out)} ws=${traceDiagId(t.ws)} held=${traceDiagBool(t.held)} ` +
                        `cmdSeq=${t.cmdSeq !== null ? traceDiagStamp(t.cmdSeq) : "-"}`,
                    );
                }
                for (const c of parsed.nativeCreations.slice(0, OBSERVE_MAX_XFERS)) {
                    traceLogSafe(
                        `omnitiler:world:trace ev=describe-op lane=creation gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                        `op=${traceDiagId(c.op)} out=${traceDiagId(c.out)} ws=${traceDiagId(c.ws)}`,
                    );
                }
                if (parsed.focusRequest !== null) {
                    const f = parsed.focusRequest;
                    traceLogSafe(
                        `omnitiler:world:trace ev=describe-op lane=focus gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                        `op=${traceDiagId(f.id)} target=${traceDiagId(f.target)} out=${traceDiagId(f.out)} ws=${traceDiagId(f.ws)} ` +
                        `cmdSeq=${f.cmdSeq !== null ? traceDiagStamp(f.cmdSeq) : "-"} ` +
                        `afterShownOp=${f.afterShown !== null ? traceDiagId(f.afterShown.op) : "-"}`,
                    );
                }
                if (parsed.dragPreview !== null) {
                    const d = parsed.dragPreview;
                    traceLogSafe(
                        `omnitiler:world:trace ev=describe-op lane=drag-preview gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                        `op=${traceDiagId(d.id)} win=${traceDiagId(d.win)} ` +
                        `domainOut=${traceDiagId(d.domainOut)} domainWs=${traceDiagId(d.domainWs)}`,
                    );
                }
            } catch (error) {
                void error;
            }
        };
        // Closed native-setter vocabulary (world-contract FrameSetter);
        // anything else collapses to "-".
        const traceDiagSetter = (value: unknown): string => (
            value === "accepted" || value === "refused" || value === "threw" ? value : "-"
        );
        // Closed membership-ref namespace (world-contract WorldMemberRef
        // kind); the out/ws arms ride traceDiagId.
        const traceDiagMemberRef = (value: unknown): string => {
            if (typeof value !== "object" || value === null) {
                return "-";
            }
            const rec = value as Record<string, unknown>;
            const kind = rec["kind"] === "logical" || rec["kind"] === "native" ?
                (rec["kind"] as string) : "-";
            if (kind === "-") {
                return "-";
            }
            return `${kind}/${traceDiagId(rec["out"])}/${traceDiagId(rec["ws"])}`;
        };
        // Six fields in wire sample order; null stays unknown.
        const traceArrivalSample = (sample: WorldVisibilitySample): string =>
            `${traceDiagStamp(sample.obs)}/${traceDiagBool(sample.lifetimeMatched)}/${traceDiagBool(sample.visible)}/` +
            `${traceDiagBool(sample.suppressionOwned)}/${traceDiagBool(sample.minimized)}/${traceDiagBool(sample.hostHidden)}`;
        // Join sanitized ids with an explicit omission count. Empty reads
        // "-" (never mistaken for one empty id); omission rides `+omit=N`
        // only when nonzero.
        const traceDiagJoinIds = (ids: string[], cap: number): { text: string; omitted: number } => {
            const shown = ids.slice(0, cap);
            const omitted = ids.length - shown.length;
            return { text: shown.length > 0 ? shown.join("|") : "-", omitted };
        };
        // Per-window observed homing: logical out/ws plus the native arm.
        // Single-homed names the sanitized native id; all-desktops reads
        // `all` (never unknown); other multi-homed rides `multi:N`;
        // zero/unknown reads `unknown`.
        const traceDiagObservedWins = (observation: TraceObservation): Array<{ win: string; out: string; ws: string; native: string }> => {
            const rows: Array<{ win: string; out: string; ws: string; native: string }> = [];
            try {
                const desktopsByWin = new Map<string, number>();
                const allByWin = new Set<string>();
                for (const fact of observation.windowFacts) {
                    if (typeof fact.win === "string") {
                        const known = desktopsByWin.get(fact.win) ?? 0;
                        const count = Array.isArray(fact.desktops) ? fact.desktops.length : 0;
                        if (count > known) {
                            desktopsByWin.set(fact.win, count);
                        }
                        if (fact.onAllDesktops === true) {
                            allByWin.add(fact.win);
                        }
                    }
                }
                const push = (win: string, out: string, ws: string, nativeWs: string | null): void => {
                    let native = "unknown";
                    if (allByWin.has(win)) {
                        native = "all";
                    } else if (typeof nativeWs === "string" && nativeWs !== "") {
                        native = traceDiagId(nativeWs);
                    } else {
                        const count = desktopsByWin.get(win) ?? 0;
                        if (count > 1) {
                            native = `multi:${count}`;
                        }
                    }
                    rows.push({ win: traceDiagId(win), out: traceDiagId(out), ws: traceDiagId(ws), native });
                };
                for (const domain of observation.domains) {
                    for (const entry of domain.windows) {
                        push(entry.win, entry.out, entry.ws, entry.nativeWs);
                    }
                }
                for (const entry of observation.minimized) {
                    push(entry.win, entry.out, entry.ws, entry.nativeWs);
                }
            } catch (error) {
                void error;
            }
            return rows;
        };
        // SENT snapshot receipt, emitted at the send boundary only.
        const traceDiagEmitSent = (observation: TraceObservation, sourceToken: string): void => {
            let watermark = "-";
            try {
                const live = state.inFlight;
                // Sources mint `src-...` (already token-safe), and noteSend
                // receives the tokenized form, so a direct compare binds
                // the live watermark without the later-declared helper.
                if (live !== null && live.source === sourceToken) {
                    watermark = traceDiagStamp(live.watermark);
                }
            } catch (error) {
                void error;
            }
            let cmds = 0;
            try {
                cmds = traceFlightCmds.get(sourceToken)?.length ?? 0;
            } catch (error) {
                void error;
            }
            const screens = traceDiagJoinIds(
                observation.screens.map((s) => traceDiagId(s.out)), OBSERVE_MAX_SCREENS,
            );
            const nativeOuts = observation.native.slice(0, OBSERVE_MAX_NATIVE_OUTS);
            const nativeOmit = observation.native.length - nativeOuts.length;
            const nativeParts: string[] = [];
            for (const entry of nativeOuts) {
                const order = traceDiagJoinIds(
                    entry.order.map((id) => traceDiagId(id)), OBSERVE_MAX_ORDER,
                );
                nativeParts.push(`${traceDiagId(entry.out)}:cur=${traceDiagId(entry.current)}` +
                    `/n=${entry.order.length}:order=${order.text}${order.omitted > 0 ? `+omit=${order.omitted}` : ""}`);
            }
            const wins = traceDiagObservedWins(observation);
            const shownWins = wins.slice(0, OBSERVE_MAX_WINS);
            log(`omnitiler:world:trace ev=observe-sent snap=sent src=${traceDiagId(sourceToken)} ` +
                `nwinv=${watermark} cmds=${cmds} focus=${traceDiagId(observation.focusedGlobal)} ` +
                `screens=${observation.screens.length}:${screens.text}${screens.omitted > 0 ? `+omit=${screens.omitted}` : ""} ` +
                `native=${observation.native.length}:${nativeParts.join("|") === "" ? "-" : nativeParts.join("|")}` +
                `${nativeOmit > 0 ? `+omitOuts=${nativeOmit}` : ""} ` +
                `wins=${shownWins.length}/${wins.length}${wins.length > shownWins.length ? `+omit=${wins.length - shownWins.length}` : ""} t=${Date.now()}`);
            for (const row of shownWins) {
                log(`omnitiler:world:trace ev=observe-sent-win snap=sent src=${traceDiagId(sourceToken)} ` +
                    `win=${row.win} out=${row.out} ws=${row.ws} native=${row.native} t=${Date.now()}`);
            }
        };
        // One membership-attempt row; snap names the evidence boundary.
        const traceDiagEmitMember = (
            snap: string, sourceToken: string, rev: string, attempt: {
                op: unknown; win: unknown; out: unknown; ws: unknown;
                disposition: { kind: "called"; setter: unknown } | { kind: "already-at-target" | "refused-before-call" };
                pre: unknown; post: unknown; attemptMs: unknown;
            },
        ): void => {
            const setter = attempt.disposition.kind === "called" ? attempt.disposition.setter : attempt.disposition.kind;
            log(`omnitiler:world:trace ev=member-attempt snap=${snap} src=${traceDiagId(sourceToken)} rev=${traceDiagStamp(rev)} ` +
                `op=${traceDiagId(attempt.op)} win=${traceDiagId(attempt.win)} ` +
                `out=${traceDiagId(attempt.out)} ws=${traceDiagId(attempt.ws)} ` +
                `setter=${traceDiagSetter(setter)} pre=${traceDiagMemberRef(attempt.pre)} ` +
                `post=${traceDiagMemberRef(attempt.post)} attemptMs=${traceDiagStamp(attempt.attemptMs)} t=${Date.now()}`);
        };
        // Fresh receipt plus reply evidence for one accepted apply. Runs
        // for commandless flights too, before the subject early-return.
        const traceDiagEmitObserveApplied = (
            flight: CaptureFlight, parsed: WorldReply, fresh: WorldObservation,
        ): void => {
            const src = traceDiagId(flight.source);
            const rev = traceDiagStamp(parsed.rev);
            const watermark = traceDiagStamp(flight.watermark);
            const replyInvalid = traceDiagStamp(parsed.nativeInvalid);
            let focusPost = "-";
            try {
                focusPost = traceDiagId(activeWindowId());
            } catch (error) {
                void error;
            }
            const wins = traceDiagObservedWins(fresh);
            const shownWins = wins.slice(0, OBSERVE_MAX_WINS);
            log(`omnitiler:world:trace ev=observe-applied snap=fresh src=${src} rev=${rev} ` +
                `nwinv=${watermark} nativeInvalid=${replyInvalid} ` +
                `focusFresh=${traceDiagId(fresh.focusedGlobal)} focusPost=${focusPost} ` +
                `wins=${shownWins.length}/${wins.length}${wins.length > shownWins.length ? `+omit=${wins.length - shownWins.length}` : ""} ` +
                `replyPlans=${parsed.windows.length} replyBinds=${parsed.workspaces.length} replyXfers=${parsed.transfers.length} t=${Date.now()}`);
            for (const row of shownWins) {
                log(`omnitiler:world:trace ev=observe-fresh-win snap=fresh src=${src} rev=${rev} ` +
                    `win=${row.win} out=${row.out} ws=${row.ws} native=${row.native} t=${Date.now()}`);
            }
            const plans = parsed.windows.slice(0, OBSERVE_MAX_PLAN);
            for (const row of plans) {
                log(`omnitiler:world:trace ev=observe-plan snap=reply src=${src} rev=${rev} ` +
                    `win=${traceDiagId(row.win)} out=${traceDiagId(row.out)} ws=${traceDiagId(row.ws)} ` +
                    `member=${traceDiagAuth(row.member_auth)}/${traceDiagHold(row.member_hold)} ` +
                    `frame=${traceDiagAuth(row.frame_auth)}/${traceDiagHold(row.frame_hold)} t=${Date.now()}`);
            }
            if (parsed.windows.length > plans.length) {
                log(`omnitiler:world:trace ev=observe-plan snap=reply src=${src} rev=${rev} ` +
                    `omit=${parsed.windows.length - plans.length} t=${Date.now()}`);
            }
            const shownPlanKeys = new Set<string>();
            for (const row of parsed.windows.slice(0, OBSERVE_MAX_PLAN)) {
                shownPlanKeys.add(`${row.out}\u0000${row.ws}`);
            }
            for (const transfer of parsed.transfers.slice(0, OBSERVE_MAX_XFERS)) {
                shownPlanKeys.add(`${transfer.out}\u0000${transfer.ws}`);
            }
            const relevantBinds: typeof parsed.workspaces = [];
            const otherBinds: typeof parsed.workspaces = [];
            for (const row of parsed.workspaces) {
                if (shownPlanKeys.has(`${row.out}\u0000${row.id}`)) {
                    relevantBinds.push(row);
                } else {
                    otherBinds.push(row);
                }
            }
            const binds = [...relevantBinds, ...otherBinds].slice(0, OBSERVE_MAX_BINDS);
            for (const row of binds) {
                const bind = typeof row.bind === "string" && row.bind !== "" ? traceDiagId(row.bind) : "-";
                log(`omnitiler:world:trace ev=observe-bind snap=reply src=${src} rev=${rev} ` +
                    `ws=${traceDiagId(row.id)} out=${traceDiagId(row.out)} bind=${bind} t=${Date.now()}`);
            }
            if (parsed.workspaces.length > binds.length) {
                log(`omnitiler:world:trace ev=observe-bind snap=reply src=${src} rev=${rev} ` +
                    `omit=${parsed.workspaces.length - binds.length} t=${Date.now()}`);
            }
            const xfers = parsed.transfers.slice(0, OBSERVE_MAX_XFERS);
            for (const transfer of xfers) {
                const cmdSeq = typeof transfer.cmdSeq === "string" && /^[0-9]+$/.test(transfer.cmdSeq) ?
                    transfer.cmdSeq : "-";
                const win = transfer.win !== "" ? traceDiagId(transfer.win) : "-";
                log(`omnitiler:world:trace ev=observe-transfer snap=reply src=${src} rev=${rev} ` +
                    `op=${traceDiagId(transfer.op)} kind=${traceDiagXferKind(transfer.kind)} win=${win} ` +
                    `out=${traceDiagId(transfer.out)} ws=${traceDiagId(transfer.ws)} ` +
                    `held=${transfer.held ? "1" : "0"} follow=${transfer.follow ? "1" : "0"} ` +
                    `cmdSeq=${cmdSeq} t=${Date.now()}`);
            }
            if (parsed.transfers.length > xfers.length) {
                log(`omnitiler:world:trace ev=observe-transfer snap=reply src=${src} rev=${rev} ` +
                    `omit=${parsed.transfers.length - xfers.length} t=${Date.now()}`);
            }
            // Delivered (SENT correlation) plus retained-at-apply rows; the
            // retained set may include unconsumed older rows.
            const sentMembers = flight.delivered.members.slice(0, OBSERVE_MAX_MEMBERS);
            for (const attempt of sentMembers) {
                traceDiagEmitMember("sent", flight.source, parsed.rev, attempt);
            }
            if (flight.delivered.members.length > sentMembers.length) {
                log(`omnitiler:world:trace ev=member-attempt snap=sent src=${src} rev=${rev} ` +
                    `omit=${flight.delivered.members.length - sentMembers.length} t=${Date.now()}`);
            }
            let retained: ReturnType<typeof state.memberAttemptsForReport> = [];
            try {
                retained = state.memberAttemptsForReport();
            } catch (error) {
                void error;
            }
            const shownRetained = retained.slice(0, OBSERVE_MAX_MEMBERS);
            for (const attempt of shownRetained) {
                traceDiagEmitMember("apply-retained", flight.source, parsed.rev, attempt);
            }
            if (retained.length > shownRetained.length) {
                log(`omnitiler:world:trace ev=member-attempt snap=apply-retained src=${src} rev=${rev} ` +
                    `omit=${retained.length - shownRetained.length} t=${Date.now()}`);
            }
        };
        // Serialize the currently retained frame/state attempt rows.
        // Trace-only and bounded by the existing latest-wins caps.
        const traceDiagCurrentRows = (): string[] => {
            const rows: string[] = [];
            try {
                for (const row of state.framesForReport()) {
                    rows.push(JSON.stringify(row));
                }
            } catch (error) {
                void error;
            }
            try {
                for (const row of state.statesForReport()) {
                    rows.push(JSON.stringify(row));
                }
            } catch (error) {
                void error;
            }
            return rows;
        };
        // Emit one attempt row. Caller bounds volume and attribution; the
        // label carries the delivery boundary (applySrc/flushSrc).
        const traceDiagEmitAttempt = (label: string, parsedRow: Record<string, unknown>): void => {
            const disposition = parsedRow["disposition"];
            const setter = typeof disposition === "object" && disposition !== null
                && (disposition as Record<string, unknown>)["kind"] === "called"
                ? (disposition as Record<string, unknown>)["setter"]
                : undefined;
            if (typeof parsedRow["target"] === "boolean" || typeof parsedRow["property"] === "string") {
                log(`omnitiler:world:trace ev=state-attempt ${label} win=${traceDiagId(parsedRow["win"])} ` +
                    `property=${traceDiagProperty(parsedRow["property"])} target=${traceDiagBool(parsedRow["target"])} ` +
                    `rev=${traceDiagId(parsedRow["rev"])} setter=${traceDiagId(setter)} ` +
                    `pre=${traceDiagBool(parsedRow["pre"])} post=${traceDiagBool(parsedRow["post"])} ` +
                    `attemptMs=${traceDiagAttemptMs(parsedRow["attemptMs"])}`);
            } else {
                const purpose = parsedRow["purpose"];
                const isFloat = typeof purpose === "object" && purpose !== null
                    && (purpose as Record<string, unknown>)["kind"] === "float-placement";
                const op = isFloat ? (purpose as Record<string, unknown>)["op"] : undefined;
                const pre = isFloat ? (purpose as Record<string, unknown>)["pre"] : undefined;
                log(`omnitiler:world:trace ev=frame-attempt ${label} win=${traceDiagId(parsedRow["win"])} ` +
                    `target=${traceDiagRect(parsedRow["target"])} setter=${traceDiagId(setter)} ` +
                    `readback=${traceDiagRect(parsedRow["readback"])} pre=${traceDiagRect(pre)} ` +
                    `op=${traceDiagId(op)} attemptMs=${traceDiagAttemptMs(parsedRow["attemptMs"])} ` +
                    `dpi=${traceDiagDpi(parsedRow["dpiBefore"])}/${traceDiagDpi(parsedRow["dpiAfter"])}`);
            }
        };
        // Emit rows that are new since the last snapshot, then advance the
        // snapshot to the current rows. The label names the delivery
        // boundary that first observed them (applySrc for rows proven
        // synchronous to one flight's apply, flushSrc for a send-time
        // flush or an apply-begin catch-up) - never an inferred flight of
        // origin. Every distinct row emits exactly once; beyond-cap rows
        // stay swallowed for their epoch (bounded trace volume).
        const traceDiagEmitNewAttempts = (label: string): void => {
            const current = traceDiagCurrentRows();
            const base = new Set(traceAttemptSnap);
            traceAttemptSnap = current;
            let emitted = 0;
            for (const serialized of current) {
                if (emitted >= 32) {
                    break;
                }
                if (base.has(serialized)) {
                    continue;
                }
                let parsedRow: Record<string, unknown> | null = null;
                try {
                    parsedRow = JSON.parse(serialized) as Record<string, unknown>;
                } catch (error) {
                    void error;
                    continue;
                }
                if (parsedRow === null || typeof parsedRow["win"] !== "string") {
                    continue;
                }
                emitted += 1;
                traceDiagEmitAttempt(label, parsedRow);
            }
        };
        const traceDiagEmitApplied = (
            flight: CaptureFlight,
            parsed: WorldReply,
            fresh: WorldObservation,
            takePairs: ReadonlyArray<InlineSettlement>,
        ): void => {
            // Receipt/plan/transfer evidence for every accepted apply,
            // including commandless flights (the subject path below exits
            // ev=no-subject for those).
            traceDiagEmitObserveApplied(flight, parsed, fresh);
            const src = traceDiagId(flight.source);
            const cmds = traceFlightCmds.get(flight.source) ??
                (flight.clientCmd !== null ? [flight.clientCmd] : []);
            // Map each positional outcome back to its local press id.
            // An implicit subject resolves only from its own result.
            const takeByCmd = new Map<string, InlineSettlement>();
            for (const pair of takePairs) {
                takeByCmd.set(pair.clientCmd, pair);
            }
            const subjects: Array<{ op: string; clientCmd: string; win: string; basis: string }> = [];
            const unassigned: Array<{ op: string; clientCmd: string; settlement: InlineSettlement | undefined }> = [];
            const pressCandidates: Array<{ op: string; clientCmd: string; win: string }> = [];
            for (const cmd of cmds.slice(0, 16)) {
                const sub = traceCmdSubjects.get(cmd);
                if (sub === undefined) {
                    continue;
                }
                const settlement = takeByCmd.get(cmd);
                const result = settlement?.result ?? null;
                const takeWin = result !== null && typeof result === "object" &&
                    typeof (result as unknown as Record<string, unknown>)["win"] === "string" ?
                    (result as unknown as Record<string, unknown>)["win"] as string : null;
                // Exact take-resolved acting subject wins over every basis:
                // a changed core focus can move the win away from the press
                // id, so the press id never masquerades as resolved.
                if (takeWin !== null) {
                    const op = sub.op !== "unknown" ? sub.op :
                        traceDiagOp((result as unknown as Record<string, unknown>)["op"]);
                    subjects.push({ op, clientCmd: cmd, win: takeWin, basis: "take" });
                    if (subjects.length >= 8) {
                        break;
                    }
                    continue;
                }
                // Explicitly submitted subject (keepSubject/Inner bypasses the
                // marker conversion, so press and submitted stay the id).
                // One resolved row per command, even for a repeated win.
                if (sub.submitted !== "" && sub.submitted !== "-" && sub.submitted !== "currentFocus") {
                    subjects.push({ op: sub.op, clientCmd: cmd, win: sub.submitted, basis: "submitted" });
                    if (subjects.length >= 8) {
                        break;
                    }
                    continue;
                }
                // Unresolved marker: no exact take win names the acting
                // window. Keep the marker evidence plus the press-window
                // plan/fact pair on an explicitly press-basis row - never a
                // guessed take/submitted resolution.
                unassigned.push({ op: sub.op, clientCmd: cmd, settlement });
                if (unassigned.length >= 8) {
                    break;
                }
                if (sub.press !== "" && sub.press !== "-" && sub.press !== "currentFocus" &&
                    !subjects.some((s) => s.win === sub.press) &&
                    !pressCandidates.some((s) => s.win === sub.press)) {
                    pressCandidates.push({ op: sub.op, clientCmd: cmd, win: sub.press });
                }
            }
            for (const press of pressCandidates) {
                if (subjects.length >= 8) {
                    break;
                }
                subjects.push({ ...press, basis: "press" });
            }
            let focusApply = "-";
            try {
                focusApply = traceDiagId(activeWindowId());
            } catch (error) {
                void error;
            }
            // Unresolved markers are logged as evidence, never guessed:
            // the take rendering shows the exact same-clientCmd result
            // (pending, or the op/rect/noSpace/kind/outcome/cause the lane
            // actually held, including rejections).
            for (const marker of unassigned) {
                const res = marker.settlement?.result ?? null;
                const failed = marker.settlement?.failedKind ?? null;
                let takeEvidence = "-";
                if (failed !== null) {
                    takeEvidence = `rejected@${traceDiagOp(failed)}`;
                } else if (res !== null && typeof res === "object") {
                    const rec = res as unknown as Record<string, unknown>;
                    takeEvidence = traceDiagOp(rec["op"]);
                    if (typeof rec["rect"] !== "undefined") {
                        takeEvidence = `${takeEvidence}@${traceDiagRect(rec["rect"])}`;
                    }
                    if (typeof rec["noSpace"] === "boolean") {
                        takeEvidence = `${takeEvidence}@noSpace=${rec["noSpace"] ? "1" : "0"}`;
                    }
                    if (typeof rec["kind"] === "string") {
                        takeEvidence = `${takeEvidence}@${traceDiagOp(rec["kind"])}`;
                    }
                    if (typeof rec["outcome"] === "string") {
                        takeEvidence = `${takeEvidence}@${traceDiagOp(rec["outcome"])}`;
                    }
                    if (typeof rec["cause"] === "string") {
                        takeEvidence = `${takeEvidence}@${traceDiagOp(rec["cause"])}`;
                    }
                } else {
                    takeEvidence = "pending";
                }
                const evidence = failed !== null ? "rejected" : res !== null && typeof res === "object" ?
                    traceDiagOp((res as unknown as Record<string, unknown>)["op"]) : "pending";
                log(`omnitiler:world:trace ev=marker-unassigned src=${src} op=${marker.op} ` +
                    `clientCmd=${traceDiagId(marker.clientCmd)} result=${evidence} take=${takeEvidence} t=${Date.now()}`);
            }
            if (subjects.length === 0) {
                const named = cmds.slice(0, 16).map((c) => traceDiagId(c)).join("|");
                log(`omnitiler:world:trace ev=no-subject src=${src} cmds=${named === "" ? "-" : named} t=${Date.now()}`);
                return;
            }
            const subjectWins = new Set(subjects.map((s) => s.win));
            // Affected windows come from the accepted plan rows outside
            // the command subjects (e.g. a converging sibling records no
            // attempt when already at its plan, but its plan/live pair
            // still locates the stuck subject by contrast).
            const affected: Array<{ op: string; clientCmd: string; win: string; basis: string }> = [];
            for (const candidate of parsed.windows) {
                if (subjectWins.has(candidate.win) || affected.some((s) => s.win === candidate.win)) {
                    continue;
                }
                if (subjects.length + affected.length >= 8) {
                    break;
                }
                affected.push({ op: "-", clientCmd: "-", win: candidate.win, basis: "affected" });
            }
            for (const subject of [...subjects, ...affected]) {
                let row: (typeof parsed.windows)[number] | null = null;
                for (const candidate of parsed.windows) {
                    if (candidate.win === subject.win) {
                        row = candidate;
                        break;
                    }
                }
                const cmdSeq = row !== null && typeof row.cmdSeq === "string" &&
                    /^[0-9]+$/.test(row.cmdSeq) ? row.cmdSeq : "-";
                let state = "-";
                if (row !== null && row.state.length > 0) {
                    const parts: string[] = [];
                    for (const target of row.state.slice(0, 4)) {
                        const auth = typeof target.auth === "string" && /^[a-z-]+$/.test(target.auth) ?
                            target.auth : "?";
                        const seq = typeof target.cmdSeq === "string" && /^[0-9]+$/.test(target.cmdSeq) ?
                            target.cmdSeq : "-";
                        const property = traceDiagProperty(target.property);
                        parts.push(`${property}=${target.value ? "1" : "0"}/${auth}/${seq}`);
                    }
                    state = parts.join("|");
                }
                let transfers = "-";
                {
                    const parts: string[] = [];
                    for (const transfer of parsed.transfers) {
                        if (transfer.win !== subject.win) {
                            continue;
                        }
                        const seq = typeof transfer.cmdSeq === "string" && /^[0-9]+$/.test(transfer.cmdSeq) ?
                            transfer.cmdSeq : "-";
                        parts.push(`${traceDiagOp(transfer.op)}:${seq}:${transfer.held ? "1" : "0"}`);
                        if (parts.length >= 4) {
                            break;
                        }
                    }
                    if (parts.length > 0) {
                        transfers = parts.join("|");
                    }
                }
                // Exact same-clientCmd take rendering: only this command's
                // own take result rides its line, op sanitized for display.
                // rect and noSpace ride independently (a toggle-float
                // refusal carries rect null plus noSpace true); rejected
                // kind and directional outcome/cause ride sanitized when
                // present.
                let take = "-";
                {
                    const settlement = takeByCmd.get(subject.clientCmd);
                    const res = settlement?.result ?? null;
                    const failed = settlement?.failedKind ?? null;
                    if (failed !== null) {
                        take = `rejected@${traceDiagOp(failed)}`;
                    } else if (res !== null && typeof res === "object") {
                        const rec = res as unknown as Record<string, unknown>;
                        take = traceDiagOp(rec["op"]);
                        if (typeof rec["rect"] !== "undefined") {
                            take = `${take}@${traceDiagRect(rec["rect"])}`;
                        }
                        if (typeof rec["noSpace"] === "boolean") {
                            take = `${take}@noSpace=${rec["noSpace"] ? "1" : "0"}`;
                        }
                        if (typeof rec["kind"] === "string") {
                            take = `${take}@${traceDiagOp(rec["kind"])}`;
                        }
                        if (typeof rec["outcome"] === "string") {
                            take = `${take}@${traceDiagOp(rec["outcome"])}`;
                        }
                        if (typeof rec["cause"] === "string") {
                            take = `${take}@${traceDiagOp(rec["cause"])}`;
                        }
                    }
                }
                let obs = "obs=-/-/-/- frame=- focused=-";
                for (const domain of fresh.domains) {
                    for (const entry of domain.windows) {
                        if (entry.win !== subject.win) {
                            continue;
                        }
                        const rect = entry.rect;
                        const frame = Number.isInteger(rect.x) && Number.isInteger(rect.y) &&
                            Number.isInteger(rect.w) && Number.isInteger(rect.h) ?
                            `${rect.x},${rect.y},${rect.w},${rect.h}` : "-";
                        obs = `obs=${traceDiagBool(entry.floating)}/${traceDiagBool(entry.maximized)}/` +
                            `${traceDiagBool(entry.fullscreen)}/${traceDiagBool(entry.sticky)} ` +
                            `frame=${frame} focused=${domain.focused === subject.win ? "1" : "0"}`;
                        break;
                    }
                }
                let fact = "fact=- max=- fs=- desks=- above=- below=-";
                for (const wf of fresh.windowFacts) {
                    if (wf.win !== subject.win) {
                        continue;
                    }
                    const g = wf.frameGeometry;
                    const frame = Number.isInteger(g.x) && Number.isInteger(g.y) &&
                        Number.isInteger(g.width) && Number.isInteger(g.height) ?
                        `${g.x},${g.y},${g.width},${g.height}` : "-";
                    const desks = `${wf.onAllDesktops ? "1" : "0"}/${wf.desktops.length}`;
                    fact = `fact=${frame} max=${Number.isInteger(wf.maximizeMode) ? String(wf.maximizeMode) : "-"} ` +
                        `fs=${traceDiagBool(wf.fullScreen)} desks=${desks} ` +
                        `above=${traceDiagBool(wf.above)} below=${traceDiagBool(wf.below)}`;
                    break;
                }
                const core = row === null ? "core=-/-/- frameOp=- autoClear=- cmdSeq=- frameAuth=- frameHold=- memberAuth=- memberHold=-" :
                    `core=${traceDiagBool(row.floating)}/${traceDiagRect(row.frame)}/${traceDiagRect(row.alloc)} ` +
                    `frameOp=${row.frame_op !== "" ? "1" : "0"} autoClear=${row.state.some((s) => s.automaticClear === true) ? "1" : "0"} ` +
                    `cmdSeq=${cmdSeq} frameAuth=${traceDiagAuth(row.frame_auth)} ` +
                    `frameHold=${traceDiagHold(row.frame_hold)} memberAuth=${traceDiagAuth(row.member_auth)} ` +
                    `memberHold=${traceDiagHold(row.member_hold)}`;
                log(`omnitiler:world:trace ev=subject src=${src} clientCmd=${traceDiagId(subject.clientCmd)} basis=${subject.basis} ` +
                    `op=${subject.op} win=${traceDiagId(subject.win)} focusApply=${focusApply} ${core} state=${state} ` +
                    `transfers=${transfers} take=${take} ${obs} ${fact} t=${Date.now()}`);
            }
            // Emit rows first observed during this flight's own apply, which
            // the apply-begin catch-up above proves synchronous: only this
            // flight's setters ran since the snapshot advanced.
            traceDiagEmitNewAttempts(`applySrc=${src}`);
        };
        worldTraceProbes.set(state, {
            noteFocusScope: (exit) => {
                const id = traceDiagId;
                const bool = traceDiagBool;
                const match = (actual: string | null | undefined, expected: string | null): string =>
                    actual === undefined ? "-" : bool(actual === expected);
                traceLogSafe(`omnitiler:world:trace ev=focus-scope-exit scope=${exit.kind} out=${id(exit.out)} ws=${id(exit.ws)} ` +
                    `view=${match(exit.liveView, exit.expectedView)} expectedView=${id(exit.expectedView)} liveView=${id(exit.liveView)} ` +
                    `membership=${bool(exit.membership)} homeOut=${id(exit.homeOut)} homeWs=${id(exit.homeWs)} ` +
                    `expectedWin=${id(exit.expectedWin)} refMatch=${match(exit.refId, exit.expectedWin)} refId=${id(exit.refId)} ` +
                    `liveMatch=${match(exit.liveId, exit.expectedWin)} liveId=${id(exit.liveId)} ` +
                    `invalidBefore=${id(exit.invalidBefore)} invalid=${id(exit.invalid)} ` +
                    `viewAt=${id(exit.viewSignal)} activationAt=${id(exit.activationSignal)} ` +
                    `viewInvalidMatch=${bool(exit.viewInvalid)} activationInvalidMatch=${bool(exit.activationInvalid)} ` +
                    `activationMatch=${bool(exit.activationMatches)} viewsReadable=${bool(exit.views === undefined ? undefined : exit.views !== null)} ` +
                    `viewsMatch=${bool(exit.viewsMatch)} viewCount=${exit.viewCount} activationCount=${exit.activationCount} ` +
                    `viewProved=${bool(exit.viewProved)} activationProved=${bool(exit.activationProved)}`);
                if (exit.viewsMatch === false && exit.views !== null && exit.views !== undefined) {
                    for (const view of exit.views) {
                        if (view.native !== exit.expectedView) {
                            traceLogSafe(`omnitiler:world:trace ev=focus-scope-view-mismatch out=${id(view.out)} ` +
                                `expectedView=${id(exit.expectedView)} liveView=${id(view.native)}`);
                        }
                    }
                }
            },
            noteFocusActivation: (branch, scope, serial, argc, win) => {
                traceLogSafe(`omnitiler:world:trace ev=focus-activation branch=${branch} scope=${scope ?? "-"} ` +
                    `serial=${serial} argc=${argc} win=${traceDiagId(win)}`);
            },
            noteFocusChangesSent: (flight, replay) => {
                const interval = flight.focusChangesCut?.interval;
                const events = interval?.events;
                const source = traceDiagId(flight.source);
                const send = replay ? "replay" : "fresh";
                traceLogSafe(`omnitiler:world:trace ev=focus-changes-sent src=${source} send=${send} ` +
                    `nwinv=${traceDiagId(flight.watermark)} interval=${interval === undefined ? "null" : "present"} ` +
                    `after=${interval?.after === null ? "null" : traceDiagId(interval?.after)} ` +
                    `gap=${traceDiagBool(events === undefined ? undefined : events === null)} ` +
                    `count=${events?.length ?? "-"}`);
                if (events != null) {
                    events.forEach((event, index) => {
                        const detail = event.kind === "foreground"
                            ? `win=${traceDiagId(event.win)} winNull=${traceDiagBool(event.win === null)}`
                            : `out=${traceDiagId(event.out)} native=${traceDiagId(event.native)}`;
                        traceLogSafe(`omnitiler:world:trace ev=focus-change-sent src=${source} send=${send} ` +
                            `index=${index} kind=${event.kind} ${detail}`);
                    });
                }
            },
            noteAdded: (added) => {
                try {
                    const id = normalizeNativeId(readProp(added, "internalId"));
                    if (id === null) {
                        return;
                    }
                    if (tracePending.indexOf(id) < 0) {
                        tracePending.push(id);
                        while (tracePending.length > 16) {
                            const evicted = tracePending.shift();
                            if (evicted !== undefined) {
                                traceDetachRequested(evicted);
                            }
                        }
                    }
                    log(`omnitiler:world:trace win=${id} ev=added t=${Date.now()}`);
                } catch (error) {
                    void error;
                }
            },
            noteDebounceStart: () => {
                try {
                    traceEmitPending("debounce-start", "");
                } catch (error) {
                    void error;
                }
            },
            noteDebounceFire: () => {
                try {
                    traceEmitPending("debounce-fire", "");
                } catch (error) {
                    void error;
                }
            },
            noteSend: (sourceToken, observation) => {
                try {
                    let wins: string[];
                    if (observation !== null) {
                        // Actual flight truth: only the pending ids carried
                        // by the transmitted report snapshot correlate to
                        // this source. The retry path reuses the stored
                        // snapshot for its source and never falls back to
                        // live pending.
                        const inReport = new Set<string>();
                        for (const fact of observation.windowFacts) {
                            inReport.add(fact.win);
                        }
                        wins = tracePending.filter((id) => inReport.has(id));
                        traceRememberSent(sourceToken, [...wins]);
                        // SENT-snapshot receipt (never fresh readbacks).
                        traceDiagEmitSent(observation, sourceToken);
                    } else {
                        wins = [...(traceSentBySrc.get(sourceToken) ?? [])];
                        log(`omnitiler:world:trace ev=observe-retry src=${traceDiagId(sourceToken)} t=${Date.now()}`);
                    }
                    for (const win of wins) {
                        log(`omnitiler:world:trace win=${win} ev=send t=${Date.now()} src=${sourceToken}`);
                    }
                } catch (error) {
                    void error;
                }
            },
            noteReply: (sourceToken) => {
                try {
                    // One-shot per flight: only windows in the matching sent
                    // snapshot are attributed, never a window added while
                    // the flight was outstanding.
                    const wins = traceSentBySrc.get(sourceToken) ?? [];
                    for (const win of [...wins]) {
                        log(`omnitiler:world:trace win=${win} ev=reply t=${Date.now()} src=${sourceToken}`);
                    }
                } catch (error) {
                    void error;
                }
            },
            noteTraceCommand: (info) => {
                try {
                    const op = typeof info.op === "string" && info.op.length > 0 &&
                        info.op.length <= 32 && /^[a-z-]+$/.test(info.op) ? info.op : "unknown";
                    const clientCmd = typeof info.clientCmd === "string" && info.clientCmd.length > 0 &&
                        info.clientCmd.length <= 32 && /^[0-9]+$/.test(info.clientCmd) ? info.clientCmd : "-";
                    const press = traceDiagId(info.press);
                    const submitted = traceDiagId(info.submitted);
                    if (clientCmd !== "-") {
                        traceCmdSubjects.delete(clientCmd);
                        while (traceCmdSubjects.size >= 64) {
                            const oldest = traceCmdSubjects.keys().next();
                            if (oldest.done) {
                                break;
                            }
                            traceCmdSubjects.delete(oldest.value as string);
                        }
                        traceCmdSubjects.set(clientCmd, { op, press, submitted });
                    }
                    log(`omnitiler:world:trace ev=cmd op=${op} clientCmd=${clientCmd} press=${press} win=${submitted} focusPress=${traceDiagId(info.focusPress)} rect=${traceDiagRect(info.rect)} t=${Date.now()}`);
                } catch (error) {
                    void error;
                }
            },
            noteTraceSent: (sourceToken, clientCmds) => {
                try {
                    // Flush attempts the previous flights' post-apply
                    // executor work recorded after their applied
                    // diagnostics (persist-before-write setters run on a
                    // later store ack). Rows carry their own win
                    // attribution plus in-row provenance; the flushSrc
                    // label names this send as the delivery boundary,
                    // never an inferred flight of origin. The snapshot
                    // advances so later diffs never re-emit them.
                    traceDiagEmitNewAttempts(`flushSrc=${traceDiagId(sourceToken)}`);
                    traceFlightCmds.delete(sourceToken);
                    while (traceFlightCmds.size >= 16) {
                        const oldest = traceFlightCmds.keys().next();
                        if (oldest.done) {
                            break;
                        }
                        traceFlightCmds.delete(oldest.value as string);
                    }
                    traceFlightCmds.set(sourceToken, [...clientCmds].slice(0, 16));
                } catch (error) {
                    void error;
                }
            },
            noteTraceApplyBegin: (flight) => {
                try {
                    // Catch up rows that landed after the last flush (late
                    // persist acks during take round-trips run between the
                    // send and the apply): they are delivered here, labeled
                    // by this boundary, so the post-apply diff below only
                    // ever sees rows this flight's own setters recorded
                    // synchronously.
                    traceDiagEmitNewAttempts(`flushSrc=${traceDiagId(flight.source)}`);
                } catch (error) {
                    void error;
                }
            },
            noteTraceApplied: (flight, parsed, fresh, takePairs) => {
                try {
                    traceDiagEmitApplied(flight, parsed, fresh, takePairs);
                } catch (error) {
                    void error;
                } finally {
                    try {
                        // Attempt rows are already isolated per delivery
                        // boundary by the single snapshot (begin catch-up
                        // plus this apply's diff), so only the per-flight
                        // command batch needs cleanup here.
                        traceFlightCmds.delete(flight.source);
                    } catch (error) {
                        void error;
                    }
                }
            },
            setGeometryFor: (fresh, base, sourceToken) => {
                try {
                    // Write truth rides the send snapshot: a window added
                    // after the flight sent is not yet correlated to this
                    // source, so its writes wait for its own flight.
                    const snap = traceSentBySrc.get(sourceToken) ?? [];
                    const winByRef = new Map<object, string>();
                    for (const domain of fresh.domains) {
                        for (const w of domain.windows) {
                            if (!winByRef.has(w.ref)) {
                                winByRef.set(w.ref, w.win);
                            }
                        }
                    }
                    for (const m of fresh.minimized) {
                        if (!winByRef.has(m.ref)) {
                            winByRef.set(m.ref, m.win);
                        }
                    }
                    return (ref: object, rect: { x: number; y: number; w: number; h: number }): boolean => {
                        // Armed before the production write so a synchronous
                        // native signal during the setter still finds its
                        // generation. Cleaned below on explicit false or
                        // throw so a refused write never misattributes a
                        // later unrelated frame change.
                        let probeWin: string | null = null;
                        try {
                            const win = winByRef.get(ref) ?? null;
                            if (win !== null && snap.indexOf(win) >= 0) {
                                const req = `${rect.x},${rect.y},${rect.w},${rect.h}`;
                                log(`omnitiler:world:trace win=${win} ev=write t=${Date.now()} src=${sourceToken} req=${req}`);
                                traceGeneration += 1;
                                const gen = traceGeneration;
                                traceDetachRequested(win);
                                while (traceRequested.size >= 16) {
                                    const oldest = traceRequested.keys().next();
                                    if (oldest.done) {
                                        break;
                                    }
                                    traceDetachRequested(oldest.value as string);
                                }
                                const entry = { req, ref, gen, src: sourceToken, detach: null as (() => void) | null };
                                entry.detach = connectSignal(readSignal(ref, "frameGeometryChanged"), () => {
                                    try {
                                        const want = traceRequested.get(win) ?? null;
                                        if (want === null || want.gen !== gen) {
                                            return;
                                        }
                                        traceRequested.delete(win);
                                        const done = want.detach;
                                        want.detach = null;
                                        if (done !== null) {
                                            done();
                                        }
                                        let seen = "null";
                                        let match = 0;
                                        const live = base.readLiveRect(ref);
                                        if (live !== null) {
                                            seen = `${live.x},${live.y},${live.w},${live.h}`;
                                            match = seen === want.req ? 1 : 0;
                                        }
                                        log(`omnitiler:world:trace win=${win} ev=observed t=${Date.now()} src=${want.src} req=${want.req} seen=${seen} match=${match}`);
                                        const at = tracePending.indexOf(win);
                                        if (at >= 0) {
                                            tracePending.splice(at, 1);
                                        }
                                    } catch (error) {
                                        void error;
                                    }
                                });
                                // A window without a connectable signal
                                // keeps its write line but holds no pending
                                // expectation: nothing could ever observe it.
                                if (entry.detach !== null) {
                                    traceRequested.set(win, entry);
                                    probeWin = win;
                                }
                            }
                        } catch (error) {
                            void error;
                        }
                        let outcome: boolean;
                        try {
                            outcome = base.setGeometry(ref, rect);
                        } catch (error) {
                            if (probeWin !== null) {
                                try {
                                    traceDetachRequested(probeWin);
                                } catch (cleanup) {
                                    void cleanup;
                                }
                            }
                            throw error;
                        }
                        if (!outcome && probeWin !== null) {
                            try {
                                traceDetachRequested(probeWin);
                            } catch (cleanup) {
                                void cleanup;
                            }
                        }
                        return outcome;
                    };
                } catch (error) {
                    void error;
                    return base.setGeometry;
                }
            },
            noteSettlementReceipt: (parsed) => {
                traceEmitSettlementSnapshot("receipt", parsed);
            },
            noteFixtureDescribeReceipt: (parsed) => {
                traceEmitFixtureDescribeReceipt(parsed);
                const focus = parsed.focusRequest;
                if (focus?.afterShown && traceFixtureProven.has(focus.target)) {
                    if (!traceFixtureFocusParents.has(focus.id) && traceFixtureFocusParents.size >= TRACE_FIXTURE_PROVEN_MAX) {
                        const oldest = traceFixtureFocusParents.keys().next();
                        if (!oldest.done) {
                            traceFixtureFocusParents.delete(oldest.value);
                        }
                    }
                    traceFixtureFocusParents.set(focus.id, focus.afterShown.op);
                }
            },
            noteFixtureClosedSent: (sourceToken, gen, seq, observation) => {
                try {
                    // Intersection BEFORE admitting this capture's live
                    // facts: only previously proven fixture ids emit.
                    // observation.closed is the final serialized lane
                    // (the call site runs only after serialization
                    // succeeded); no titles or other payload ride here.
                    const proven: string[] = [];
                    const seen = new Set<string>();
                    for (const id of observation.closed) {
                        if (typeof id === "string" && isOpaqueId(id) && traceFixtureProven.has(id) && !seen.has(id)) {
                            seen.add(id);
                            proven.push(traceDiagId(id));
                        }
                    }
                    traceLogSafe(
                        `omnitiler:world:trace ev=fixture-closed-sent gen=${traceDiagId(gen)} src=${traceDiagId(sourceToken)} seq=${traceDiagStamp(seq)} closed=${proven.length > 0 ? proven.join("|") : "-"}`,
                    );
                    for (const fact of observation.windowFacts) {
                        const win = fact.win;
                        if (typeof win === "string" && isOpaqueId(win)) {
                            if (!traceFixtureProven.has(win)) {
                                while (traceFixtureProven.size >= TRACE_FIXTURE_PROVEN_MAX) {
                                    const oldest = traceFixtureProven.values().next();
                                    if (oldest.done) {
                                        break;
                                    }
                                    traceFixtureProven.delete(oldest.value as string);
                                }
                                traceFixtureProven.add(win);
                            }
                        }
                    }
                } catch (error) {
                    void error;
                }
            },
            noteFixtureArrivalSent: (source, gen, seq, focus, views) => {
                const capture = `gen=${traceDiagId(gen)} src=${traceDiagId(source)} seq=${traceDiagStamp(seq)}`;
                let remaining = OBSERVE_MAX_MEMBERS;
                for (const f of focus) {
                    if (remaining === 0) break;
                    if (!traceFixtureProven.has(f.target)) continue;
                    remaining--;
                    const key = `${capture} id=${traceDiagId(f.id)} op=${traceDiagId(traceFixtureFocusParents.get(f.id))} ` +
                        `target=${traceDiagId(f.target)} issuingRev=${traceDiagStamp(f.rev)}`;
                    const pre = f.pre !== null && traceFixtureProven.has(f.pre) ? traceDiagId(f.pre) : "-";
                    const post = f.post !== null && traceFixtureProven.has(f.post) ? traceDiagId(f.post) : "-";
                    const focusSetter = f.disposition.kind === "called" ? f.disposition.setter : "not-called";
                    const focusReason = "reason" in f
                        ? f.reason
                        : f.disposition.reason === "focus-no-reason"
                            ? ""
                            : f.disposition.reason === "focus-foreground-unproven"
                                ? "focus-unproven"
                                : f.disposition.reason.slice(6);
                    traceLogSafe(
                        `omnitiler:world:trace ev=fixture-focus-feedback-sent ${key} setter=${focusSetter} ` +
                        `reason=${traceDiagId(focusReason)} pre=${pre} post=${post} ` +
                        `proven=${traceDiagBool(f.foregroundProven)} attemptMs=${traceDiagStamp(f.attemptMs)}`,
                    );
                    for (const b of f.arrival) {
                        if (remaining === 0) break;
                        if (!traceFixtureProven.has(b.win)) continue;
                        remaining--;
                        const home = b.home === null ? "-" : `${traceDiagId(b.home.out)}/${traceDiagId(b.home.ws)}`;
                        traceLogSafe(
                            `omnitiler:world:trace ev=fixture-arrival-sent ${key} win=${traceDiagId(b.win)} ` +
                            `obs=${traceDiagStamp(b.obs)} before=${traceArrivalSample(b.before)} ` +
                            `home=${home} frame=${traceDiagRect(b.frame)} after=${traceArrivalSample(b.after)}`,
                        );
                    }
                }
                // View attempts have no window subject; log only within
                // the exact fixture scope after proving a fixture lifetime.
                if (traceFixtureProven.size > 0) {
                    for (const v of views.slice(0, OBSERVE_MAX_MEMBERS)) {
                        traceLogSafe(
                            `omnitiler:world:trace ev=fixture-view-attempt-sent ${capture} op=${traceDiagId(v.op)} ` +
                            `out=${traceDiagId(v.out)} ws=${traceDiagId(v.ws)} setter=${traceDiagSetter(v.disposition.setter)} ` +
                            `pre=${traceDiagMemberRef(v.pre)} post=${traceDiagMemberRef(v.post)} ` +
                            `base=${traceDiagMemberRef(v.base)} attemptMs=${traceDiagStamp(v.attemptMs)}`,
                        );
                    }
                }
            },
            noteCreationReadback: (parsed, op, ws, native) => {
                traceLogSafe(
                    `omnitiler:world:trace ev=creation-readback gen=${traceDiagId(parsed.gen)} req=${traceDiagId(parsed.req)} ` +
                    `rev=${traceDiagStamp(parsed.rev)} obs=${traceDiagStamp(parsed.obs)} op=${traceDiagId(op)} ` +
                    `ws=${traceDiagId(ws)} native=${traceDiagId(native)} basis=same-turn`,
                );
            },
            noteSettlementApplied: (parsed) => {
                traceEmitSettlementSnapshot("apply", parsed);
            },
            noteGestureSettlementDecision: (path, parsed, flight, pending, ackPending, boundGen, adapter) => {
                if (parsed.gestureSettled === null && pending === null) {
                    return;
                }
                const settled = parsed.gestureSettled;
                const settledAssoc = parsed.gestureSettledAssoc;
                let decision: string;
                let reason: string;
                if (boundGen === null || parsed.gen !== boundGen) {
                    decision = "fenced";
                    reason = "gen";
                } else if (parsed.adapter !== adapter) {
                    decision = "fenced";
                    reason = "adapter";
                } else if (parsed.req !== flight.source) {
                    decision = "fenced";
                    reason = "req";
                } else if (parsed.source !== flight.source) {
                    decision = "fenced";
                    reason = "source";
                } else if (parsed.nativeInvalid !== flight.watermark) {
                    decision = "fenced";
                    reason = "nativeInvalid";
                } else if (settled === null) {
                    decision = "no-settled";
                    reason = "no-settled";
                } else if (pending === null) {
                    if (
                        settledAssoc !== null &&
                        traceLastRetiredGesture !== null &&
                        traceLastRetiredGesture.gen === parsed.gen &&
                        traceLastRetiredGesture.instance === settledAssoc.instance &&
                        traceLastRetiredGesture.serial === settledAssoc.serial &&
                        traceLastRetiredGesture.coreId === settledAssoc.coreId &&
                        settled.id === settledAssoc.coreId
                    ) {
                        decision = "inert-already-retired";
                        reason = "already-retired";
                    } else {
                        decision = "no-pending-head";
                        reason = "no-pending-head";
                    }
                } else if (settledAssoc === null) {
                    decision = "fenced";
                    reason = "missing-association";
                } else if (typeof settled.id !== "string" || settled.id === "" || settled.id !== settledAssoc.coreId) {
                    decision = "fenced";
                    reason = "coreId";
                } else if (settledAssoc.instance !== pending.instance || settledAssoc.serial !== pending.serial) {
                    decision = "fenced";
                    reason = "native-identity";
                } else if (ackPending !== null) {
                    if (ackPending.instance === pending.instance && ackPending.serial === pending.serial) {
                        decision = "ack-already-underway";
                        reason = "already-underway";
                    } else {
                        decision = "fenced";
                        reason = "ack-busy";
                    }
                } else {
                    decision = "ack-armed";
                    reason = "matched";
                }
                const fg = flight.gesture !== null
                    ? `${traceDiagId(flight.gesture.instance)}:${traceDiagId(flight.gesture.serial)}:${traceDiagId(flight.gesture.win)}`
                    : "null";
                traceLogSafe(
                    `omnitiler:world:trace ev=gesture-settlement-decision path=${path} ` +
                    `gen=${traceDiagId(parsed.gen)} req=${traceDiagId(parsed.req)} rev=${traceDiagId(parsed.rev)} obs=${traceDiagId(parsed.obs)} ` +
                    `decision=${decision} reason=${reason} ` +
                    `settledId=${settled !== null ? traceDiagId(settled.id) : "-"} ` +
                    `assocInstance=${settledAssoc !== null ? traceDiagId(settledAssoc.instance) : "-"} ` +
                    `assocSerial=${settledAssoc !== null ? traceDiagId(settledAssoc.serial) : "-"} ` +
                    `assocCoreId=${settledAssoc !== null ? traceDiagId(settledAssoc.coreId) : "-"} ` +
                    `pendingInstance=${pending !== null ? traceDiagId(pending.instance) : "-"} ` +
                    `pendingSerial=${pending !== null ? traceDiagId(pending.serial) : "-"} ` +
                    `pendingWin=${pending !== null ? traceDiagId(pending.win) : "-"} ` +
                    `flightGesture=${fg}`,
                );
            },
            noteGestureAckArmed: (ack, parsed, matched) => {
                const key = `${ack.gen}\u0000${ack.instance}\u0000${ack.serial}`;
                traceAckByPending.delete(key);
                while (traceAckByPending.size >= 8) {
                    const oldest = traceAckByPending.keys().next();
                    if (oldest.done) {
                        break;
                    }
                    traceAckByPending.delete(oldest.value as string);
                }
                traceAckByPending.set(key, {
                    ackRef: ack,
                    gen: parsed.gen,
                    req: parsed.req,
                    rev: parsed.rev,
                    obs: parsed.obs,
                    instance: matched.instance,
                    serial: matched.serial,
                    coreId: matched.coreId,
                });
            },
            noteGestureAckSend: (ack, nonce) => {
                const key = `${ack.gen}\u0000${ack.instance}\u0000${ack.serial}`;
                const corr = traceAckByPending.get(key);
                if (corr === undefined || corr.ackRef !== ack) {
                    return;
                }
                traceAckCorrelations.delete(nonce);
                while (traceAckCorrelations.size >= 8) {
                    const oldest = traceAckCorrelations.keys().next();
                    if (oldest.done) {
                        break;
                    }
                    traceAckCorrelations.delete(oldest.value as number);
                }
                traceAckCorrelations.set(nonce, {
                    gen: corr.gen,
                    req: corr.req,
                    rev: corr.rev,
                    obs: corr.obs,
                    instance: corr.instance,
                    serial: corr.serial,
                    coreId: corr.coreId,
                });
            },
            noteGestureAckResponse: (nonce, status, reason, ack, parsed) => {
                const corr = traceAckCorrelations.get(nonce) ?? null;
                if (status === "retired" && ack !== null && corr !== null) {
                    traceLastRetiredGesture = {
                        gen: corr.gen,
                        instance: corr.instance,
                        serial: corr.serial,
                        coreId: corr.coreId,
                    };
                }
                traceLogSafe(
                    `omnitiler:world:trace ev=gesture-ack-response ` +
                    `gen=${corr !== null ? traceDiagId(corr.gen) : "-"} ` +
                    `req=${corr !== null ? traceDiagId(corr.req) : "-"} ` +
                    `rev=${corr !== null ? traceDiagId(corr.rev) : "-"} ` +
                    `obs=${corr !== null ? traceDiagId(corr.obs) : "-"} ` +
                    `instance=${corr !== null ? traceDiagId(corr.instance) : "-"} ` +
                    `serial=${corr !== null ? traceDiagId(corr.serial) : "-"} ` +
                    `coreId=${corr !== null ? traceDiagId(corr.coreId) : "-"} ` +
                    `status=${status} reason=${reason} ` +
                    `nextPhase=${parsed !== null ? traceDiagId(parsed.phase) : "-"} ` +
                    `nextInstance=${parsed !== null ? traceDiagId(parsed.instance) : "-"} ` +
                    `nextSerial=${parsed !== null ? traceDiagId(parsed.serial) : "-"}`,
                );
            },
            noteGestureReset: () => {
                traceLastRetiredGesture = null;
                traceAckByPending.clear();
                traceAckCorrelations.clear();
                // Fixture provenance never crosses a generation rotation:
                // a new broker lifetime re-proves membership from scratch,
                // so a reused native identity from a dead lifetime can
                // never inherit fixture standing.
                traceFixtureProven.clear();
                traceFixtureFocusParents.clear();
            },
            noteReplySkipped: (stage, gen, req, rev, obs, reason) => {
                traceLogSafe(
                    `omnitiler:world:trace ev=reply-skipped stage=${stage} ` +
                    `gen=${traceDiagId(gen)} req=${traceDiagId(req)} rev=${traceDiagId(rev)} obs=${traceDiagId(obs)} ` +
                    `reason=${reason}`,
                );
            },
            noteIntentHeld: (next, prev, parsed) => {
                if (prev !== null) {
                    const prevKey = `${prev.gen}\u0000${prev.rev}`;
                    const prevMeta = traceIntentMeta.get(prevKey);
                    if (prevMeta !== undefined && prevMeta.ref === prev) {
                        traceLogSafe(
                            `omnitiler:world:trace ev=reply-skipped stage=intent-hold ` +
                            `gen=${traceDiagId(prevMeta.gen)} req=${traceDiagId(prevMeta.req)} ` +
                            `rev=${traceDiagId(prevMeta.rev)} obs=${traceDiagId(prevMeta.obs)} ` +
                            `reason=replaced-by-newer-reply`,
                        );
                        traceIntentMeta.delete(prevKey);
                    }
                }
                const nextKey = `${next.gen}\u0000${next.rev}`;
                traceIntentMeta.delete(nextKey);
                while (traceIntentMeta.size >= 8) {
                    const oldest = traceIntentMeta.keys().next();
                    if (oldest.done) {
                        break;
                    }
                    traceIntentMeta.delete(oldest.value as string);
                }
                traceIntentMeta.set(nextKey, {
                    ref: next,
                    gen: parsed.gen,
                    req: parsed.req,
                    rev: parsed.rev,
                    obs: parsed.obs,
                });
            },
            noteIntentCleared: (prev, stage, reason) => {
                if (prev === null) {
                    return;
                }
                const prevKey = `${prev.gen}\u0000${prev.rev}`;
                const prevMeta = traceIntentMeta.get(prevKey);
                if (prevMeta === undefined || prevMeta.ref !== prev) {
                    return;
                }
                traceIntentMeta.delete(prevKey);
                traceLogSafe(
                    `omnitiler:world:trace ev=reply-skipped stage=${stage} ` +
                    `gen=${traceDiagId(prevMeta.gen)} req=${traceDiagId(prevMeta.req)} ` +
                    `rev=${traceDiagId(prevMeta.rev)} obs=${traceDiagId(prevMeta.obs)} ` +
                    `reason=${reason}`,
                );
            },
            noteIntentGateSkipped: (next, reason) => {
                const nextKey = `${next.gen}\u0000${next.rev}`;
                const meta = traceIntentMeta.get(nextKey);
                if (meta === undefined || meta.ref !== next) {
                    return;
                }
                traceIntentMeta.delete(nextKey);
                traceLogSafe(
                    `omnitiler:world:trace ev=reply-skipped stage=intent-gate ` +
                    `gen=${traceDiagId(meta.gen)} req=${traceDiagId(meta.req)} ` +
                    `rev=${traceDiagId(meta.rev)} obs=${traceDiagId(meta.obs)} ` +
                    `reason=${reason}`,
                );
            },
            stop: () => {
                try {
                    for (const win of [...traceRequested.keys()]) {
                        traceDetachRequested(win);
                    }
                    tracePending.length = 0;
                    traceSentBySrc.clear();
                    traceCmdSubjects.clear();
                    traceFlightCmds.clear();
                    traceAttemptSnap = [];
                    traceLastRetiredGesture = null;
                    traceAckByPending.clear();
                    traceAckCorrelations.clear();
                    traceIntentMeta.clear();
                } catch (error) {
                    void error;
                }
            },
        });
    }
    // Explicit close tracking (D5): canonical live-id cache plus
    // event-gated difference (see world-close-tracker). The removal payload
    // is never read; core treats bare absence as minimize, never close.
    const closeTracker = createWorldCloseTracker();
    const optionsSource: unknown = overrides.options !== undefined ? overrides.options : (() => {
        try {
            return options;
        } catch (error) {
            void error;
            return null;
        }
    })();
    let offeredNativePerOutput: boolean | null = null;
    let boundNativePerOutput = false;
    const sharedNativeRoster = overrides.sharedNativeRoster !== false;
    let rosterSpend = createWorldRosterSpendState();
    let rosterFeedback: WorldRosterFeedback | undefined;
    let lastPerOutputWarnKey = "";
    // Adapter-owned intentional-float membership (observation input only):
    // converged from accepted Planner exception rows, pruned to live ids.
    // Opaque core intent rides the intent store below; these sets never
    // touch the store.
    const floatingIds = new Set<string>();
    // Tile-override membership (native only): fixed-window tile intent,
    // disjoint from floats. Observation input only, like floats.
    const tileIds = new Set<string>();
    // Authoritative native gesture lifecycle (effect-owned, read-only):
    // the latest versioned snapshot the held gesture waiter delivered for
    // the bound generation, or null when unknown (effect absent, stale,
    // malformed, or explicitly unavailable). The script carries it raw;
    // the broker owns ALL mapping to the core ingress lane, so no
    // script-side identity map exists here. Read-only identity exposure
    // for presentation/preview rides `gestureIdentityForPresentation`
    // below (broker-settled truth only); no freshness enforcement.
    let gestureSnapshot: NativeGestureSnapshot | null = null;
    // Content-gated changed-line diagnostics (never timers): the gesture
    // lane logs only identity/phase transitions and the facts lane only
    // regime transitions, so continuous pointer/mover motion and
    // per-frame invalidation bumps stay silent while opens, phase
    // changes, new serials, chord/style regimes, and generation rotations
    // remain diagnosable.
    let lastGestureChangedLog = "";
    let lastEffectChangedLog = "";
    let gestureWaiterOutstanding = false;
    let gestureWaiterNonce = 0;
    let gestureWaiterGen: string | null = null;
    let gestureWatchdogCancel: (() => void) | null = null;
    let gestureRetryCancel: (() => void) | null = null;
    // Unacked terminal fence: while a terminal snapshot is incorporated
    // but not yet acked, the waiter stays down (no re-arm) so the same
    // terminal never hot-loops. Set at waiter adoption; cleared on ack
    // completion, rotation, or stop. Never abandoned while core-settled:
    // the exact pending ack persists and retries at the host-deadline
    // cadence until the native FIFO retires it.
    let gestureTerminalPending: { instance: string; serial: string; win: string } | null = null;
    // Single outstanding ack (exact pending ack): the native identity plus
    // the bound generation and nonce fencing the callback. At most one ack
    // flies at a time; transport loss retries on a bounded fast cadence
    // then at the host-deadline cadence. Re-emitted matching outcomes cannot
    // arm another ack while this exact native retirement is pending.
    let gestureAckPending: {
        instance: string; serial: string; gen: string; nonce: number; attempts: number;
    } | null = null;
    let gestureAckNonce = 0;
    let gestureAckTimeoutCancel: (() => void) | null = null;
    // Proven bound actuator association (broker truth, refreshed on every
    // accepted capture carrying one): the exact core id the broker mapped
    // for one native identity. Read-only presentation seam only; generation
    // fenced, snapshot matched. Set from accepted replies (open or
    // terminal), never terminal-only, so the NEXT package can expose the
    // current native identity with its proven core id while open.
    let gestureBoundAssoc: { instance: string; serial: string; coreId: string; gen: string } | null = null;
    // Two pending post-actuation follow-up observations (single slot,
    // overwritten by newer settlement, pruned on generation rotation and
    // stop). Two captures cover the pre-apply and next-reply boundaries,
    // NOT a completion/settling guarantee. No new captures or timing.
    let dropFollowup: { serial: string; instance: string; win: string; remaining: number } | null = null;
    // Exact pending ack retries: initial send plus this many fast attempts
    // total, 2 s apart, then the exact pending ack persists and retries at
    // the existing 25 s host-deadline cadence (no hot loop, no new
    // capture, no new core terminal). The native ack is idempotent
    // (exact-identity retire), so retries are side-effect free; the FIFO
    // head is never abandoned while core-settled.
    const GESTURE_ACK_MAX_ATTEMPTS = 3;
    const gestureIdentityForPresentation = (): { instance: string; serial: string; coreId: string } | null => {
        if (gestureSnapshot === null || !gestureSnapshot.available || gestureSnapshot.phase === "idle") {
            return null;
        }
        const assoc = gestureBoundAssoc;
        if (assoc === null || assoc.gen !== state.boundGen) {
            return null;
        }
        if (assoc.instance !== gestureSnapshot.instance || assoc.serial !== gestureSnapshot.serial) {
            return null;
        }
        return { instance: assoc.instance, serial: assoc.serial, coreId: assoc.coreId };
    };
    // Authoritative native gesture lifecycle (effect-owned): preview,
    // drop, resize, and hover routing all run through the core
    // GestureIngress lane. No script-side verdict route remains.

    // Dev/test admission scope, resolved once at startup: explicit
    // override, test seam, baked define, `scopeClass` script config, else
    // whole world. Invalid input or a throwing reader fails closed
    // (inert script). Only the absent script-config global in offline
    // tests falls back to whole world.
    const scopeClass: readonly string[] | null = ((): readonly string[] | null => {
        if (overrides.scopeClass !== undefined) {
            return normalizeScopeClassList(overrides.scopeClass);
        }
        if (overrides.readScopeClassFn !== undefined) {
            try {
                return normalizeScopeClassList(overrides.readScopeClassFn());
            } catch (error) {
                void error;
                return null;
            }
        }
        const baked = readBakedScopeClass();
        if (baked !== undefined) {
            return normalizeScopeClassList(baked);
        }
        if (typeof readConfig !== "function") {
            return [];
        }
        try {
            return normalizeScopeClassList(readConfig("scopeClass", ""));
        } catch (error) {
            void error;
            return null;
        }
    })();
    if (scopeClass === null) {
        log("omnitiler:world:scope-invalid recovery=refuse-start");
        return null;
    }
    log(`omnitiler:world:scope class=${scopeClass.length === 0 ? "-" : scopeClass.join(",")}`);

    const devFixtureControlsEnabled =
        typeof __OMNITILER_TRACE__ === "string" &&
        __OMNITILER_TRACE__ === "1" &&
        scopeClass.length === 1 &&
        scopeClass[0] === "OmniTilerTestWindow";

    let isolatedSettings: IsolatedSettingsSnapshot | null = null;
    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
        const rawDevSettings =
            overrides.devSettingsJson !== undefined
                ? overrides.devSettingsJson
                : readBakedDevSettings();
        if (typeof rawDevSettings === "string" && rawDevSettings.length > 0) {
            if (!devFixtureControlsEnabled) {
                log("omnitiler:world:dev-settings-invalid reason=scope-or-trace recovery=refuse-start");
                return null;
            }
            const parsedDevSettings = parseIsolatedSettingsSnapshot(rawDevSettings);
            if (parsedDevSettings === null) {
                log("omnitiler:world:dev-settings-invalid reason=malformed recovery=refuse-start");
                return null;
            }
            isolatedSettings = parsedDevSettings;
        }
    }

    // Native effect presentation-facts snapshot (Stage 3 ingress): the
    // latest versioned snapshot the held effect waiter delivered for the
    // bound generation, or null when unknown (effect absent, stale, or
    // malformed). Every capture carries it verbatim; the observer hides
    // presentation on null instead of guessing defaults. It also supplies
    // the six live Appearance settings values; null omits them all.
    let effectSnapshot: PresentationSnapshot | null = null;
    // Live settings seams (startup snapshots plus per-dispatch
    // re-reads) live in world-settings-live; the entry only consumes
    // them here. Behavior identical to the previous inline closures.
    const settings = createWorldSettingsLive({
        ...overrides,
        readAppearanceFn: () => effectSnapshot === null ? null : {
            borderEnabled: effectSnapshot.borderEnabled,
            underlayEnabled: effectSnapshot.underlayEnabled,
            borderWidth: effectSnapshot.borderWidth,
            borderGap: effectSnapshot.borderGap,
            borderRadius: effectSnapshot.borderRadius,
            underlayExtension: effectSnapshot.underlayExtension,
        },
    }, isolatedSettings);
    const token = (value: unknown): string => {
        if (typeof value === "string" && value.length > 0 && value.length <= 64 && /^[a-z0-9-]+$/.test(value)) {
            return value;
        }
        return "unknown";
    };
    // Preserve the user's startup preference for core settings. Observation
    // uses the scope that was accepted for this connection.
    const readRequestedMode = (): unknown => {
        try {
            return settings.readMode();
        } catch (error) {
            void error;
            return "per-output-local";
        }
    };
    const notePerOutputStatus = (status: PerOutputDesktopStatus): void => {
        const requested = readRequestedMode();
        const key = status === "disabled" && isSeparateWorkspaceMode(requested) ? requested as string : "";
        if (key !== "" && key !== lastPerOutputWarnKey) {
            log(`omnitiler:world:per-output-unavailable mode=${token(key)} reason=kwin-per-output-off`);
        }
        lastPerOutputWarnKey = key;
    };
    let devOmitNextGestureIngress = false;
    let devSkipNextPreviewReply = false;
    let devSkipNextWorldReply = false;
    let devHoldNextCaptureAck = false;
    let devHeldCaptureAck: {
        gen: string | null;
        source: string;
        flight: CaptureFlight;
        resume: () => void;
    } | null = null;
    const diagOpaqueId = (value: unknown): string => (
        isOpaqueId(value) ? value as string : "-"
    );
    const clearDevFixtureControls = (reason: "generation-reset" | "stop"): void => {
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            if (devOmitNextGestureIngress) {
                devOmitNextGestureIngress = false;
                log(`omnitiler:world:trace ev=dev-omit-gesture-ingress state=cleared reason=${reason}`);
            }
            if (devSkipNextPreviewReply) {
                devSkipNextPreviewReply = false;
                log(`omnitiler:world:trace ev=dev-skip-preview-reply state=cleared reason=${reason}`);
            }
            if (devSkipNextWorldReply) {
                devSkipNextWorldReply = false;
                log(`omnitiler:world:trace ev=dev-skip-world-reply state=cleared reason=${reason}`);
            }
            if (devHoldNextCaptureAck) {
                devHoldNextCaptureAck = false;
                log(`omnitiler:world:trace ev=dev-hold-capture-ack state=cleared reason=${reason}`);
            }
            if (devHeldCaptureAck !== null) {
                devHeldCaptureAck = null;
                log(`omnitiler:world:trace ev=dev-hold-capture-ack state=cleared reason=${reason}`);
            }
        }
    };

    const gestureActive = (): boolean => {
        if (overrides.gestureActive !== undefined) {
            try {
                return overrides.gestureActive();
            } catch (error) {
                void error;
                return false;
            }
        }
        // Authoritative barrier follows the native open only: script
        // interactive signals never mint a lifecycle.
        return gestureSnapshot !== null && gestureSnapshot.available &&
            (gestureSnapshot.phase === "started" || gestureSnapshot.phase === "updated");
    };

    // Observation-derived local command context (workspace refs,
    // retention, resize signature) lives in world-command-context; the
    // core owns all topology selection, so no target derivation lives
    // here. Lifecycle state stays here.
    const route = createWorldCommandContext({
        observe: () => capture(),
        isDirection,
        isCreationBound: (nativeId) => {
            // A fresh native id named by an outstanding local creation
            // receipt (causal created id, a same-turn after-image delta,
            // or a deferred receipt completed at the next capture)
            // carries adapter-retained intent against core cleanup until the
            // core incorporates the binding. Never a logical mapping.
            for (const attempt of state.creationAttempts.values()) {
                if (attempt.created !== null && attempt.created === nativeId) {
                    return true;
                }
                if (attempt.created === null && !attempt.before.includes(nativeId) && attempt.after.includes(nativeId)) {
                    return true;
                }
            }
            return false;
        },
        // Retention sees every unsent queued intent (union, press order
        // irrelevant): direction-only commands name no workspace, sends
        // and migrations name their workspace refs.
        activeCommands: () => state.observationOnlyCatchup ? [] : pendingInline.map((q) => q.command),
    });

    // The raw native snapshot rides the capture verbatim: the broker maps
    // it (plus the same-capture script cursor/windowAt facts the observer
    // reads live) to the core ingress lane. Script signals never mint
    // here; terminal snapshots freeze the native finish cursor upstream.
    function capture(): WorldObservation | null {
        // Witness fence: the local watermark is namespaced apart from the
        // native effect counter and the broker obs. Native getters can
        // reenter synchronously, so the retained start mark fails closed
        // unless start/end generation, effect source, and watermark agree;
        // send-time state.currentInvalid may already have advanced past it.
        const startInvalid = state.currentInvalid;
        const startGen = state.boundGen;
        const nativePerOutput = boundNativePerOutput;
        const startEffectInstance = effectSnapshot?.instance ?? null;
        const startEffectInvalid = effectSnapshot?.invalidation ?? null;
        try {
            closeTracker.syncLive(surface);
        } catch (error) {
            void error;
        }
        const focus = state.lastReply?.focusRequest;
        const afterShown = focus?.afterShown;
        let visibilityWindows: Set<string> | undefined;
        if (focus != null && afterShown != null) {
            visibilityWindows = new Set([focus.target]);
            for (const member of afterShown.members) visibilityWindows.add(member.win);
        }
        const observation = captureWorldObservation({
        workspace: surface,
        readMode: readRequestedMode,
        nativePerOutput,
        readGap: () => settings.readGapLive(),
        readOuterGap: () => settings.readOuterGapLive(),
        gestureActive,
        knownClosed: () => closeTracker.snapshotClosed(),
        ...(visibilityWindows === undefined ? {} : { visibilityWindows }),
        scopeClass: scopeClass as readonly string[],
        logicalBindingOf: (nativeId, out) => {
            // Core-owned bindings only: the converged core mapping published
            // through accepted replies is authoritative. The adapter keeps
            // live native-id/handle lookups, never a native-to-logical
            // table of its own. Outstanding local creation receipts prove
            // nothing until the core publishes the bind.
            let base: { logical: string; out: string } | undefined;
            if (out !== undefined) {
                base = logicalOfNative.get(bindingKey(out, nativeId));
            } else {
                for (const [key, value] of logicalOfNative) {
                    if (key.endsWith(`\u0000${nativeId}`)) {
                        base = value;
                        break;
                    }
                }
            }
            if (base === undefined) {
                return null;
            }
            return {
                logical: base.logical, out: base.out,
                pin: route.pinRetained(nativeId), disp: false, managed: true,
            };
        },
        isFloating: (win) => floatingIds.has(win),
        isTileOverride: (win) => tileIds.has(win),
        // Latest observed effect facts; the effect still independently
        // fences stale coverage on the renderer side.
        presentationFacts: effectSnapshot,
        ...(isolatedSettings !== null
            ? { readFixedPredicate: settings.readPredicateLive }
            : (overrides.readFixedPredicateFn !== undefined ? { readFixedPredicate: overrides.readFixedPredicateFn } : {})),
        ...(overrides.fixedOriginOf !== undefined ? { fixedOriginOf: overrides.fixedOriginOf } : {}),
        nativeGesture: (
            typeof __OMNITILER_TRACE__ === "string" &&
            __OMNITILER_TRACE__ === "1" &&
            devFixtureControlsEnabled &&
            devOmitNextGestureIngress &&
            gestureSnapshot !== null
        ) ? null : gestureSnapshot,
    });
        if (observation === null) {
            return null;
        }
        if (
            typeof __OMNITILER_TRACE__ === "string" &&
            __OMNITILER_TRACE__ === "1" &&
            devFixtureControlsEnabled &&
            devOmitNextGestureIngress &&
            gestureSnapshot !== null
        ) {
            devOmitNextGestureIngress = false;
            log(
                `omnitiler:world:trace ev=dev-omit-gesture-ingress state=consumed ` +
                `gen=${diagOpaqueId(startGen)} ` +
                `instance=${diagOpaqueId(gestureSnapshot.instance)} ` +
                `serial=${diagOpaqueId(gestureSnapshot.serial)} ` +
                `rev=${diagOpaqueId(gestureSnapshot.revision)} ` +
                `phase=${gestureSnapshot.phase} ` +
                `win=${diagOpaqueId(gestureSnapshot.win)}`,
            );
        }
        const endInvalid = state.currentInvalid;
        const endGen = state.boundGen;
        if (startGen !== endGen) return null;
        const endEffectInstance = effectSnapshot?.instance ?? null;
        const endEffectInvalid = effectSnapshot?.invalidation ?? null;
        let watermark: string | null = startInvalid;
        if (
            endInvalid !== startInvalid ||
            startGen === null ||
            startEffectInstance !== endEffectInstance || startEffectInvalid !== endEffectInvalid
        ) {
            watermark = null;
        }
        observation.localInvalidWatermark = watermark;
        return observation;
    }

    // Bound generation-mismatch in the connection-error shape on the
    // report route: the broker binds every rejection (including
    // generation mismatches) with source/watermark/clock, which the
    // report-route reply parser refuses. Recognize exactly that case
    // so a rotated broker still reconnects the entry; every other
    // unexpected shape stays malformed-class.
    const isGenerationMismatch = (reply: string): boolean => {
        const failure = parseConnectionError(reply);
        return failure !== null && failure.kind === "generation-mismatch";
    };

    const applyHostBase = createWorldApplyHost(surface, readProp, optionsSource, log);
    const desktopIdOf = (value: unknown): string | null => {
        try {
            if (typeof value === "object" && value !== null) {
                const id = readProp(value as object, "id");
                return isOpaqueId(id) ? (id as string) : null;
            }
            if (typeof value === "string" && isOpaqueId(value)) {
                return value;
            }
        } catch (error) {
            void error;
        }
        return null;
    };
    const outputNameOf = (value: unknown): string | null => {
        try {
            if (typeof value === "object" && value !== null) {
                const name = readProp(value as object, "name");
                return isOpaqueId(name) ? (name as string) : null;
            }
            if (typeof value === "string" && isOpaqueId(value)) {
                return value;
            }
        } catch (error) {
            void error;
        }
        return null;
    };

    const provesCrossingArrival = (ref: object, arrival: AwaitingCrossingArrival): boolean => {
        try {
            if (!applyHostBase.isStillListed(ref) || applyHostBase.readWindowId?.(ref) !== arrival.win) return false;
            const desktops = decodeList(readProp(ref, "desktops"), 1);
            if (desktops?.length !== 1 || desktopIdOf(desktops[0]) !== arrival.native ||
                outputNameOf(readProp(ref, "output")) !== arrival.out) return false;
            const safety = applyHostBase.readLiveSafety(ref);
            return safety?.minimized === false && safety.fullscreen === false &&
                safety.maximized === false && safety.sticky === false;
        } catch (error) {
            void error;
            // An unreadable hint never interferes with ordinary invalidation.
            return false;
        }
    };

    const readyCrossing = (): CrossingArrival | undefined => {
        if (pendingInline.length > 0) return undefined;
        let ready: CrossingArrival | undefined;
        for (const [win, arrival] of crossingArrivals) {
            if (arrival.readyRef === null) continue;
            if (gestureActive() || !provesCrossingArrival(arrival.readyRef, arrival)) crossingArrivals.delete(win);
            else ready ??= arrival;
        }
        return ready;
    };

    const captureForDispatch = (): WorldObservation | null => {
        // The one expedited opportunity is spent on the next live capture,
        // even if a filed command drained it first. A normal capture that
        // already saw exact arrival also leaves nothing to expedite.
        for (const [win, arrival] of crossingArrivals) {
            if (arrival.readyRef !== null) crossingArrivals.delete(win);
        }
        const observation = capture();
        if (observation !== null && crossingArrivals.size > 0) {
            for (const domain of observation.domains) {
                for (const win of domain.windows) {
                    const arrival = crossingArrivals.get(win.win);
                    if (arrival !== undefined && arrival.out === win.out && arrival.native === win.nativeWs) {
                        crossingArrivals.delete(win.win);
                    }
                }
            }
        }
        return observation;
    };

    // Proven scoped arrivals and presentation refreshes can preempt the
    // ordinary native-event debounce, but never the existing capture flight.
    const scheduleDispatch = (arrivalCatchupReady?: () => boolean): void => {
        if (stopped || debounceArmed) {
            return;
        }
        const expedited = arrivalCatchupReady !== undefined || presentationDispatchReady || readyCrossing() !== undefined;
        if (expedited && state.inFlight !== null) return;
        debounceArmed = true;
        const epoch = (debounceEpoch += 1);
        if (!expedited && typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteDebounceStart();
        }
        dispatchTimerCancel = scheduleOnce(expedited ? 0 : WORLD_DEBOUNCE_MS, () => {
            if (epoch !== debounceEpoch) {
                return;
            }
            debounceArmed = false;
            dispatchTimerCancel = null;
            const crossing = expedited && arrivalCatchupReady === undefined ? readyCrossing() : undefined;
            if (expedited && !presentationDispatchReady && crossing === undefined && !arrivalCatchupReady?.()) {
                scheduleDispatch();
                return;
            }
            if (!expedited && typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteDebounceFire();
            }
            void dispatch(false, crossing);
        });
    };

    // A filed command or proven scoped refresh can preempt the native
    // debounce. Epoch-retire the timer even if cancellation fails.
    const cancelScheduledDispatch = (): void => {
        if (!debounceArmed) {
            return;
        }
        debounceArmed = false;
        debounceEpoch += 1;
        const cancel = dispatchTimerCancel;
        dispatchTimerCancel = null;
        try {
            cancel?.();
        } catch (error) {
            void error;
        }
    };

    // Zero-delay queue drain, armed after an accepted reply with queued
    // tails still waiting, or by a filed command preempting an armed
    // native debounce. Sync native effects already ran inside apply, so
    // capturing on the next tick is fresh without waiting out the
    // observation debounce. Preemption cancels the armed native timer
    // first: the pending tails (or the preempting filing) own the next
    // dispatch, never a commandless debounce trailing behind them.
    let drainTimerCancel: (() => void) | null = null;
    const scheduleDrain = (): void => {
        if (stopped || drainTimerCancel !== null) {
            return;
        }
        cancelScheduledDispatch();
        drainTimerCancel = scheduleOnce(0, () => {
            drainTimerCancel = null;
            void dispatch(false);
        });
    };
    const cancelScheduledDrain = (): void => {
        if (drainTimerCancel === null) return;
        const cancel = drainTimerCancel;
        drainTimerCancel = null;
        try {
            cancel();
        } catch (error) {
            void error;
        }
    };
    // One bounded catchup drain after a terminal failure that consumed a
    // command-carrying flight with queued tails still waiting. The next
    // dispatch files the next batch (or observes commandless when the queue
    // emptied), so tails drain only after the failure settles. A failed
    // commandless flight schedules nothing: no retry loop. The waiting
    // tails preempt an armed native debounce like every other command
    // drain, so a burst racing the failure adds no 120 ms wait.
    const drainAfterFailure = (consumed: boolean): void => {
        if (consumed && pendingInline.length > 0) {
            scheduleDrain();
        }
    };
    const onNativeInvalidation = (): void => {
        if (stopped) {
            return;
        }
        // Advance CURRENT obs synchronously, including during flight and
        // gestures, BEFORE any debounce.
        state.invalidate();
        scheduleDispatch();
    };
    const isHoverEnabledInValues = (values: ReadonlyArray<readonly [string, unknown]>): boolean => {
        for (let i = 0; i < values.length; i += 1) {
            const entry = values[i];
            if (entry !== undefined && entry[0] === "focusFollowsCursor") {
                return entry[1] === true;
            }
        }
        return false;
    };
    let cursorMotionDetach: (() => void) | null = null;
    let hoverMotionEnabled = false;
    let hoverForeground: object | null = null;
    let hoverFullscreenDetach: (() => void) | null = null;
    const detachCursorMotion = (): void => {
        const detach = cursorMotionDetach;
        cursorMotionDetach = null;
        if (detach === null) {
            return;
        }
        try {
            detach();
        } catch (error) {
            void error;
        }
    };
    const syncCursorMotionSubscription = (): void => {
        // Inspect only the native foreground, including a fullscreen window
        // outside the tiler's managed scope. Motion itself never reads it.
        let allowMotion = false;
        let foreground: object | null = null;
        if (!stopped && hoverMotionEnabled) {
            try {
                const active = readProp(surface, "activeWindow");
                if (active === null) {
                    allowMotion = true;
                } else if (typeof active === "object") {
                    foreground = active;
                    allowMotion = readProp(active, "fullScreen") === false;
                }
            } catch (error) {
                void error;
            }
        }
        if (foreground !== hoverForeground) {
            const detach = hoverFullscreenDetach;
            hoverFullscreenDetach = null;
            hoverForeground = foreground;
            try {
                detach?.();
            } catch (error) {
                void error;
            }
        }
        if (foreground !== null && hoverFullscreenDetach === null) {
            try {
                const watched = foreground;
                hoverFullscreenDetach = connectSignal(readSignal(watched, "fullScreenChanged"), () => {
                    if (hoverForeground === watched && hoverMotionEnabled && !stopped) {
                        syncCursorMotionSubscription();
                        onNativeInvalidation();
                    }
                });
            } catch (error) {
                void error;
            }
        }
        if (!allowMotion || (foreground !== null && hoverFullscreenDetach === null)) {
            detachCursorMotion();
            return;
        }
        if (cursorMotionDetach !== null) {
            return;
        }
        try {
            cursorMotionDetach = connectSignal(readSignal(surface, "cursorPosChanged"), onNativeInvalidation);
        } catch (error) {
            void error;
            cursorMotionDetach = null;
        }
    };
    const setHoverMotionEnabled = (enabled: boolean): void => {
        hoverMotionEnabled = enabled;
        syncCursorMotionSubscription();
    };

    // Shortcut/command failure line: one bounded log, native state untouched.
    const shortcutFailed = (action: string): void => {
        log(`omnitiler:world:shortcut-failed action=${token(action)}`);
    };


    const activeOutputName = (): string | null => {
        try {
            const screen = readProp(surface, "activeScreen");
            if (typeof screen === "object" && screen !== null) {
                const name = readProp(screen as object, "name");
                return isOpaqueId(name) ? (name as string) : null;
            }
        } catch (error) {
            void error;
        }
        return null;
    };

    function activeWindowId(): string | null {
        try {
            const active = readProp(surface, "activeWindow");
            if (typeof active === "object" && active !== null) {
                // Canonical native-id form (braced UUIDs unwrap): the raw
                // live internalId is never compared unnormalized. A foreign
                // focus reads as no active window under a scope, so no
                // command or effect path can target it.
                const id = normalizeNativeId(readProp(active as object, "internalId"));
                if (id === null) {
                    return null;
                }
                if (scopeClass!.length !== 0 && !windowMatchesScopeClass(readProp, active as object, scopeClass!)) {
                    return null;
                }
                return id;
            }
        } catch (error) {
            void error;
        }
        return null;
    }

    const liveRefById = (id: string): object | null => {
        // Window-list cap mirrors the observer bound.
        const MAX_LIVE_WINDOWS = 10000;
        try {
            const fn = readProp(surface, "windowList");
            if (typeof fn !== "function") {
                return null;
            }
            // QML array-like on the live host, never a JS array: decode
            // before iterating. Identity is matched by stable internalId
            // (fresh wrappers per enumeration), as before.
            const list = decodeList(Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, []), MAX_LIVE_WINDOWS);
            if (list === null) {
                return null;
            }
            for (const item of list) {
                if (typeof item === "object" && item !== null) {
                    let native: string | null = null;
                    try {
                        // Canonical form (braced UUIDs unwrap) so live
                        // wrappers join the normalized observation ids.
                        native = normalizeNativeId(readProp(item as object, "internalId"));
                    } catch (error) {
                        void error;
                        continue;
                    }
                    if (native === id) {
                        return item as object;
                    }
                }
            }
            return null;
        } catch (error) {
            void error;
            return null;
        }
    };

    // Per-window homing echo suppression (approach2/5 native
    // drag/send adoption): the synchronous `outputChanged` /
    // `desktopsChanged` / `frameGeometryChanged` echo of our own
    // output/membership/geometry setters must not invalidate mid-apply
    // (that would wedge the flight and can resurrect stalled
    // migrations). While a wrapped setter runs,
    // `homingSuppressDepth` is nonzero with the actuated ref; that
    // window's own echo defers to one post-apply observation, while any
    // other window's signal, and closure/unsafe/disappearance of the
    // actuated window itself, still invalidates immediately.
    let homingSuppressDepth = 0;
    let homingSuppressRef: object | null = null;
    let deferredOwnHoming = false;
    let ownRosterChange: { before: readonly string[]; remove: string | null } | null = null;
    const ownRosterEcho = (): boolean => {
        if (ownRosterChange === null) return false;
        const order = applyHostBase.listDesktops?.()?.map((desktop) => desktop.id);
        if (order === undefined) return false;
        const { before, remove } = ownRosterChange;
        if (remove !== null) {
            const expected = before.filter((native) => native !== remove);
            return order.length === expected.length && expected.every((native, i) => native === order[i]);
        }
        const tail = order[before.length];
        return order.length === before.length + 1 && tail !== undefined && !before.includes(tail) &&
            before.every((native, i) => native === order[i]);
    };
    const changeRosterOrder = (remove: string | null): boolean => {
        const before = applyHostBase.listDesktops?.()?.map((desktop) => desktop.id);
        if (before === undefined || (remove !== null && !before.includes(remove))) return false;
        ownRosterChange = { before, remove };
        try {
            if (remove !== null) return applyHostBase.removeDesktop(remove);
            applyHostBase.createDesktop(before.length, `Desktop ${before.length + 1}`);
            return true;
        } finally {
            ownRosterChange = null;
        }
    };
    // Scoped view/focus echo guard (healthy KDE populated switch): the
    // synchronous `windowActivated` then `currentDesktopChanged` echoes of
    // our own `switchView`/`focusWindow` setters defer to one post-apply
    // observation when they name exactly the requested native view/focus.
    // View activation may name any live member homed on the requested view
    // (native focus-chain choice); focus activation must name the exact
    // requested lifetime with the view unchanged. Any unexpected, foreign,
    // or unreadable signal invalidates immediately, never silently. A
    // single active scope handles nesting by save/restore; each scope
    // records its own deferred echoes (a second nested setter never
    // inherits the first setter's record), and post-setter read-back
    // re-invalidates when the final state left the target even if an
    // early echo matched. An unexpected signal that already advanced the
    // fence is preserved as-is, never re-invalidated.
    type ViewFocusScope =
        | { kind: "view"; out: string; ws: string; before: string; legacyEcho: boolean; viewAt: string | null; viewEvidence: number[]; activatedRef: object | null; activatedId: string | null; activationAt: string | null; activationEvidence: number | null }
        | { kind: "focus"; win: string; ref: object; out: string; ws: string; viewBefore: string; activationAt: string | null; activationEvidence: number | null };
    let viewFocusScope: ViewFocusScope | null = null;
    let deferredOwnViewFocus = false;
    const readNativeViews = (): Array<{ out: string; native: string }> | null => {
        try {
            const screens = decodeList(readProp(surface, "screens"), 64);
            if (screens === null || screens.length === 0) {
                return null;
            }
            const views: Array<{ out: string; native: string }> = [];
            for (const screen of screens) {
                const out = outputNameOf(screen);
                const native = out === null ? null : applyHostBase.readLiveView(out);
                if (out === null || native === null) {
                    return null;
                }
                views.push({ out, native });
            }
            return views;
        } catch (error) {
            void error;
            return null;
        }
    };
    const focusEvidenceId = (ref: unknown): string | null => {
        if (ref === null) {
            return "";
        }
        try {
            if (typeof ref === "object" && applyHostBase.isStillListed(ref) &&
                windowMatchesScopeClass(readProp, ref, scopeClass)) {
                return applyHostBase.readWindowId?.(ref) ?? null;
            }
        } catch (error) {
            void error;
        }
        return null;
    };
    let focusSignalSerial = 0;
    const isOwnViewEcho = (args: ReadonlyArray<unknown>): boolean => {
        if (viewFocusScope === null || viewFocusScope.kind !== "view") {
            return false;
        }
        const exp = viewFocusScope;
        try {
            if (args.length === 3) {
                // Pinned 6.8.1 shape: (previous, current, output).
                const oldId = desktopIdOf(args[0]);
                const newId = desktopIdOf(args[1]);
                const outName = outputNameOf(args[2]);
                if (oldId === null || newId === null || outName === null) {
                    return false;
                }
                if (newId !== exp.ws || oldId !== exp.before || outName !== exp.out) {
                    return false;
                }
            } else if (args.length === 1) {
                // Pinned 6.6 shape: (previous) only; the new desktop is
                // proven by live read-back below. A two-arg shape matches
                // neither pin and fails closed.
                const oldId = desktopIdOf(args[0]);
                if (oldId === null || oldId !== exp.before) {
                    return false;
                }
            } else {
                return false;
            }
            const live = applyHostBase.readLiveView(exp.out);
            if (live === null || live !== exp.ws) {
                return false;
            }
            exp.viewAt = state.currentInvalid;
            exp.legacyEcho = args.length === 1;
            return true;
        } catch (error) {
            void error;
            return false;
        }
    };
    const isOwnViewActivation = (args: ReadonlyArray<unknown>): boolean => {
        if (viewFocusScope === null || viewFocusScope.kind !== "view") {
            return false;
        }
        const exp = viewFocusScope;
        if (args.length < 1) {
            return false;
        }
        const ref = args[0];
        if (typeof ref !== "object" || ref === null) {
            return false;
        }
        // Stable-id liveness (not wrapper identity): isStillListed matches
        // the ref's canonical internalId against the live windowList, so a
        // same-id clone is intentionally listed while a replaced lifetime
        // (changed canonical id, or none listed) fails here.
        try {
            const id = focusEvidenceId(ref);
            if (id === null) {
                return false;
            }
            if (exp.activatedId !== null && exp.activatedId !== id) {
                return false;
            }
            const home = applyHostBase.readLiveMembership(ref as object);
            if (home === null || home.out !== exp.out || home.ws !== exp.ws) {
                return false;
            }
            const live = applyHostBase.readLiveView(exp.out);
            if (live === null || live !== exp.ws) {
                return false;
            }
            const fg = applyHostBase.readActiveWindowId?.() ?? null;
            if (fg === null || fg !== id) {
                return false;
            }
            exp.activatedRef = ref as object;
            exp.activatedId = id;
            exp.activationAt = state.currentInvalid;
            return true;
        } catch (error) {
            void error;
            return false;
        }
    };
    const isOwnFocusActivation = (args: ReadonlyArray<unknown>): boolean => {
        if (viewFocusScope === null || viewFocusScope.kind !== "focus") {
            return false;
        }
        const exp = viewFocusScope;
        if (args.length < 1) {
            return false;
        }
        const ref = args[0];
        if (typeof ref !== "object" || ref === null) {
            return false;
        }
        try {
            if (!applyHostBase.isStillListed(ref as object)) {
                return false;
            }
            const got = applyHostBase.readWindowId?.(ref as object) ?? null;
            if (got !== exp.win) {
                return false;
            }
            const expId = applyHostBase.readWindowId?.(exp.ref) ?? null;
            if (expId !== exp.win || !applyHostBase.isStillListed(exp.ref)) {
                return false;
            }
            const home = applyHostBase.readLiveMembership(ref as object);
            if (home === null || home.out !== exp.out || home.ws !== exp.ws) {
                return false;
            }
            const liveView = applyHostBase.readLiveView(exp.out);
            if (liveView === null || liveView !== exp.viewBefore) {
                return false;
            }
            const fg = applyHostBase.readActiveWindowId?.() ?? null;
            if (fg === null || fg !== exp.win) {
                return false;
            }
            exp.activationAt = state.currentInvalid;
            return true;
        } catch (error) {
            void error;
            return false;
        }
    };
    // QV4 in Qt 6.12.0 can resume a pending return, break or continue early
    // inside finally after a nested try/catch or for-of; pending throws are
    // unaffected. Return after the scope cleanup.
    const withHomingSuppression = (ref: object, run: () => boolean): boolean => {
        homingSuppressDepth += 1;
        homingSuppressRef = ref;
        let result: boolean;
        try {
            result = run();
        } finally {
            homingSuppressDepth -= 1;
            if (homingSuppressDepth <= 0) {
                homingSuppressDepth = 0;
                homingSuppressRef = null;
                if (pendingInline.length > 0) scheduleDrain();
            }
        }
        return result;
    };
    const finishOwnScope = (): void => {
        ownScopeDepth -= 1;
        if (ownScopeDepth === 0 && pendingInline.length > 0) {
            cancelScheduledDispatch();
            scheduleDrain();
        }
    };
    const withViewSuppression = (desktopRef: object, outRef: object, run: () => boolean): boolean => {
        let scope: Extract<ViewFocusScope, { kind: "view" }> | null = null;
        try {
            const out = outputNameOf(outRef);
            const ws = desktopIdOf(desktopRef);
            const before = out === null ? null : applyHostBase.readLiveView(out);
            if (out !== null && ws !== null && before !== null) {
                scope = {
                    kind: "view", out, ws, before, legacyEcho: false, viewAt: null, viewEvidence: [],
                    activatedRef: null, activatedId: null, activationAt: null, activationEvidence: null,
                };
            }
        } catch (error) {
            void error;
            scope = null;
        }
        if (scope === null) {
            return run();
        }
        const prev = viewFocusScope;
        viewFocusScope = scope;
        ownScopeDepth += 1;
        const invalidBefore = state.currentInvalid;
        let result: boolean;
        try {
            result = run();
        } finally {
            viewFocusScope = prev;
            let liveView: string | null | undefined;
            let homeOut: string | undefined;
            let homeWs: string | undefined;
            let membership: boolean | undefined;
            let refId: string | null | undefined;
            let liveId: string | null | undefined;
            let invalid: string | undefined;
            let viewInvalid: boolean | undefined;
            let activationInvalid: boolean | undefined;
            let viewsMatch: boolean | undefined;
            let views: Array<{ out: string; native: string }> | null | undefined;
            let activationMatches: boolean | undefined;
            let viewProved = false;
            let activationProved = false;
            if (scope.viewAt !== null || scope.activationAt !== null) {
                views = null;
                let viewMatches = false;
                activationMatches = false;
                try {
                    views = scope.legacyEcho ? readNativeViews() : [{ out: scope.out, native: scope.ws }];
                    viewMatches = (liveView = applyHostBase.readLiveView(scope.out)) === scope.ws;
                    if (viewMatches && scope.activatedRef !== null) {
                        const home = applyHostBase.readLiveMembership(scope.activatedRef);
                        activationMatches = (membership = (homeOut = home?.out) === scope.out && (homeWs = home?.ws) === scope.ws) &&
                            (refId = focusEvidenceId(scope.activatedRef)) === scope.activatedId &&
                            (liveId = focusEvidenceId(readProp(surface, "activeWindow"))) === scope.activatedId;
                    }
                } catch (error) {
                    void error;
                }
                invalid = state.currentInvalid;
                let unproved = false;
                if (scope.viewAt !== null) {
                    if ((viewInvalid = invalid === scope.viewAt) && viewMatches && views !== null &&
                        (viewsMatch = views.every(({ native }) => native === scope.ws))) {
                        viewProved = true;
                        for (const evidence of scope.viewEvidence) {
                            state.focusChanges.prove(evidence);
                        }
                    } else {
                        unproved = true;
                    }
                }
                if (scope.activationAt !== null) {
                    if ((activationInvalid = invalid === scope.activationAt) && activationMatches && scope.activationEvidence !== null) {
                        activationProved = true;
                        state.focusChanges.prove(scope.activationEvidence);
                    } else {
                        unproved = true;
                    }
                }
                if (unproved && invalid === invalidBefore) {
                    onNativeInvalidation();
                }
            }
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteFocusScope({
                    kind: scope.kind, out: scope.out, ws: scope.ws, expectedView: scope.ws, expectedWin: scope.activatedId,
                    liveView, homeOut, homeWs, membership, refId, liveId,
                    viewSignal: scope.viewAt, activationSignal: scope.activationAt, invalidBefore, invalid,
                    viewInvalid, activationInvalid, activationMatches, views, viewsMatch, viewCount: scope.viewEvidence.length,
                    activationCount: scope.activationEvidence === null ? 0 : 1, viewProved, activationProved,
                });
            }
            for (const serial of scope.viewEvidence) state.focusChanges.leaveUnproved(serial);
            if (scope.activationEvidence !== null) state.focusChanges.leaveUnproved(scope.activationEvidence);
            finishOwnScope();
        }
        return result;
    };
    const withFocusSuppression = (
        ref: object, win: string, out: string, ws: string, viewBefore: string, run: () => boolean,
    ): boolean => {
        const scope: Extract<ViewFocusScope, { kind: "focus" }> = {
            kind: "focus", win, ref, out, ws, viewBefore, activationAt: null, activationEvidence: null,
        };
        const prev = viewFocusScope;
        viewFocusScope = scope;
        ownScopeDepth += 1;
        const invalidBefore = state.currentInvalid;
        let result: boolean;
        try {
            result = run();
        } finally {
            viewFocusScope = prev;
            let liveView: string | null | undefined;
            let homeOut: string | undefined;
            let homeWs: string | undefined;
            let membership: boolean | undefined;
            let refId: string | null | undefined;
            let liveId: string | null | undefined;
            let invalid: string | undefined;
            let activationInvalid: boolean | undefined;
            let ok: boolean | undefined;
            let activationProved = false;
            if (scope.activationAt !== null) {
                ok = false;
                try {
                    const home = applyHostBase.readLiveMembership(ref);
                    ok = (membership = (homeOut = home?.out) === out && (homeWs = home?.ws) === ws) &&
                        (liveView = applyHostBase.readLiveView(out)) === viewBefore &&
                        (refId = focusEvidenceId(ref)) === win &&
                        (liveId = focusEvidenceId(readProp(surface, "activeWindow"))) === win;
                } catch (error) {
                    void error;
                }
                if (ok && (activationInvalid = (invalid = state.currentInvalid) === scope.activationAt) && scope.activationEvidence !== null) {
                    activationProved = true;
                    state.focusChanges.prove(scope.activationEvidence);
                } else if ((invalid = state.currentInvalid) === invalidBefore) {
                    onNativeInvalidation();
                }
            }
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteFocusScope({
                    kind: scope.kind, out, ws, expectedView: viewBefore, expectedWin: win,
                    liveView, homeOut, homeWs, membership, refId, liveId,
                    viewSignal: null, activationSignal: scope.activationAt, invalidBefore, invalid,
                    viewInvalid: undefined, activationInvalid, activationMatches: ok,
                    views: undefined, viewsMatch: undefined, viewCount: 0,
                    activationCount: scope.activationEvidence === null ? 0 : 1, viewProved: false, activationProved,
                });
            }
            if (scope.activationEvidence !== null) state.focusChanges.leaveUnproved(scope.activationEvidence);
            finishOwnScope();
        }
        return result;
    }

    // Scoped command fence: a window-carrying command whose live subject
    // is provably foreign never rides the wire (observation filtering
    // already drops foreign subjects at dispatch, but the command itself
    // must never name them). An unresolvable subject passes through:
    // dispatch drops it narrowly as vanished and apply holds unknown
    // targets without writes.
    const commandWindowTarget = (command: WorldCommand): string | null => {
        const rec = command as unknown as Record<string, unknown>;
        if (typeof rec["win"] === "string") {
            return rec["win"] as string;
        }
        return null;
    };
    const windowInScope = (win: string): boolean => {
        if (scopeClass.length === 0) {
            return true;
        }
        let ref: object | null = null;
        try {
            ref = liveRefById(win);
        } catch (error) {
            void error;
            ref = null;
        }
        if (ref === null) {
            return true;
        }
        try {
            return windowMatchesScopeClass(readProp, ref, scopeClass);
        } catch (error) {
            void error;
            return false;
        }
    };
    // Fail-fast single-flight submit: a queued intent or a capture flight
    // in progress refuses as busy with one bounded line (the caller fails
    // closed and retries after the flight settles). Settled by-id
    // continuations plus drag-verdict and B9-continuation traffic route
    // here with explicit identity (never the implicit marker). Dispatch
    // sends the intent in the next capture.
    const submitCommandInner = (command: WorldCommand, label: string, keepSubject = false): boolean => {
        if (stopped) {
            return false;
        }
        if (state.boundGen === null) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=undiscovered`);
            return false;
        }
        const target = commandWindowTarget(command);
        if (target !== null && !windowInScope(target)) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=scope-class`);
            return false;
        }
        if (pendingInline.length > 0 || state.inFlight !== null || captureReplay !== null || queueFullDrain !== null ||
            ownScopeDepth !== 0 || homingSuppressDepth !== 0 || registeredPress !== null || sealResetRequired) {
            // Distinct commands never silently coalesce: fail fast as busy.
            log(`omnitiler:world:command-busy op=${token((command as { op?: unknown }).op)}`);
            return false;
        }
        const gen = state.boundGen;
        if (gen === null) {
            return false;
        }
        const clientCmd = state.mintClientCmd();
        if (clientCmd === null) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=cmd-exhausted`);
            return false;
        }
        if (utf8ByteLength(JSON.stringify([command])) > WORLD_MAX_REQUEST_BYTES) {
            log("omnitiler:world:request-oversize recovery=on-next-event");
            state.noteRejectedOrTransportError();
            killPending("rejected");
            return false;
        }
        pendingInline.push({ command, keepSubject, clientCmd, gen, sent: false });
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            const innerRec = command as unknown as Record<string, unknown>;
            const innerWin = innerRec["win"];
            const innerSubject = commandWindowTarget(command) ?? (typeof innerWin === "object" && innerWin !== null &&
                (innerWin as Record<string, unknown>)["currentFocus"] === true ? "currentFocus" : "-");
            worldTraceProbes.get(state)?.noteTraceCommand({
                op: (command as { op?: unknown }).op,
                clientCmd,
                press: innerSubject,
                submitted: innerSubject,
                focusPress: activeWindowId(),
                rect: (command as { rect?: unknown }).rect,
            });
        }
        log(`omnitiler:world:command op=${token((command as { op?: unknown }).op)} label=${token(label)} nwinv=${state.currentInvalid}`);
        // Settled-continuation commands preempt an armed native debounce:
        // the busy refusal above is unchanged, only the 120 ms wait is gone.
        cancelScheduledDispatch();
        void dispatch(false);
        return true;
    };
    // Newer explicit input supersedes a deferred B9 unfloat immediately:
    // every command routed here cancels the pending attempt (which ends
    // narrowly with no retry) before the new command routes. The B9
    // continuation itself submits through submitCommandInner so it
    // cannot cancel itself. Assigned after the native toggles exist;
    // calls before that are no-ops.
    let cancelPendingForNewerInput: (() => void) | null = null;
    // Ordinary keyboard windowed intents resolve implicit at core current
    // focus: a non-empty string win converts to the exact closed marker
    // win:{currentFocus:true} (core resolves at execution; the marker is
    // never a literal native id so no native lookup runs). keepSubject
    // (float-origin fallback), empty directional nofocus win:"", and all
    // windowless commands pass through untouched; null stays invalid.
    const WINDOWED_IMPLICIT_OPS = new Set([
        "focus", "send", "send-relative", "send-numbered",
        "toggle-maximize", "toggle-sticky", "toggle-fullscreen",
        "toggle-orientation", "resize", "toggle-float",
        "focus-directional", "move-directional", "send-directional",
    ]);
    const toImplicitSubject = (command: WorldCommand, keepSubject: boolean): WorldCommand => {
        if (keepSubject) {
            return command;
        }
        const rec = command as unknown as Record<string, unknown>;
        if (!WINDOWED_IMPLICIT_OPS.has(rec["op"] as string)) {
            return command;
        }
        if (typeof rec["win"] !== "string" || (rec["win"] as string) === "") {
            return command;
        }
        return { ...(command as object), win: { currentFocus: true } } as WorldCommand;
    };
    const pressIsCurrent = (): boolean => registeredPress === null ||
        (registeredPress.guard === subjectGuard && registeredPress.gen === state.boundGen && signalDepth === 0);
    const runRegisteredPress = (callback: () => void): void => {
        const previous = registeredPress;
        const depth = pendingInline.length;
        registeredPress = { guard: subjectGuard, gen: state.boundGen };
        // Reserve the older press's FIFO position before a nested
        // callback can mint its own command identity.
        if (previous !== null && previous.clientCmd === undefined && previous.gen === state.boundGen) {
            previous.clientCmd = state.mintClientCmd();
        }
        try {
            callback();
        } finally {
            registeredPress = previous;
            if (previous === null && pendingInline.length > depth && ownScopeDepth === 0 && homingSuppressDepth === 0) {
                cancelScheduledDispatch();
                dispatch(false);
            }
        }
    };

    // Registered presses carry a press-time report, not a press-time target.
    // The core still resolves implicit subjects in its FIFO cursor.
    const submitCommand = (command: WorldCommand, label: string, keepSubject = false): boolean => {
        try {
            cancelPendingForNewerInput?.();
        } catch (error) {
            void error;
        }
        if (stopped || sealResetRequired || !pressIsCurrent()) {
            return false;
        }
        if (state.boundGen === null) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=undiscovered`);
            return false;
        }
        // Authorize the press target before replacing its native id with
        // the core-resolved marker. Explicit continuations keep their id.
        const originalTarget = commandWindowTarget(command);
        if (originalTarget !== null && !windowInScope(originalTarget)) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=scope-class`);
            return false;
        }
        const expected = !keepSubject && WINDOWED_IMPLICIT_OPS.has(command.op)
            ? originalTarget ?? (command.op === "focus-directional" && command.win === "" ? "" : undefined)
            : undefined;
        const seal = registeredPress === null ? undefined : sealRegisteredPress(expected);
        if (registeredPress !== null && (seal === undefined || !pressIsCurrent())) {
            log("omnitiler:world:command-refused reason=unproven-shortcut-cut");
            return false;
        }
        let converted = toImplicitSubject(command, keepSubject);
        if (seal !== undefined && converted.op === "toggle-float" && !keepSubject) {
            converted = { ...converted, rect: null };
        }
        const gen = state.boundGen;
        if (gen === null) {
            return false;
        }
        const clientCmd = registeredPress?.clientCmd === undefined
            ? state.mintClientCmd() : registeredPress.clientCmd;
        if (registeredPress !== null) registeredPress.clientCmd = clientCmd;
        if (clientCmd === null) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=cmd-exhausted`);
            return false;
        }
        if (pendingInline.length >= MAX_INLINE_COMMANDS) {
            log(`omnitiler:world:command-refused op=${token((command as { op?: unknown }).op)} reason=inline-cap`);
            return false;
        }
        if (utf8ByteLength(JSON.stringify([converted])) > WORLD_MAX_REQUEST_BYTES) {
            log("omnitiler:world:request-oversize recovery=on-next-event");
            state.noteRejectedOrTransportError();
            killPending("rejected");
            return false;
        }
        const entry: InlineIntent = {
            command: converted, keepSubject, clientCmd, gen, sent: false,
            ...(seal === undefined ? {} : { seal }),
        };
        let position = pendingInline.length;
        while (position > 0 && compareU64(pendingInline[position - 1]!.clientCmd, clientCmd) > 0) position -= 1;
        pendingInline.splice(position, 0, entry);
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            const convertedRec = converted as unknown as Record<string, unknown>;
            const convertedWin = convertedRec["win"];
            const submitted = typeof convertedWin === "object" && convertedWin !== null &&
                (convertedWin as Record<string, unknown>)["currentFocus"] === true ? "currentFocus" :
                commandWindowTarget(converted) ?? "-";
            worldTraceProbes.get(state)?.noteTraceCommand({
                op: (converted as { op?: unknown }).op,
                clientCmd,
                press: originalTarget ?? (typeof convertedWin === "object" && convertedWin !== null &&
                    (convertedWin as Record<string, unknown>)["currentFocus"] === true ? "currentFocus" : "-"),
                submitted,
                focusPress: seal?.foreground ?? activeWindowId(),
                rect: (converted as { rect?: unknown }).rect,
            });
        }
        log(`omnitiler:world:command op=${token((command as { op?: unknown }).op)} label=${token(label)} nwinv=${state.currentInvalid} depth=${pendingInline.length}`);
        if (registeredPress === null) {
            // Direct settled submission preempts the observation debounce;
            // registered presses dispatch once when the outermost press ends.
            cancelScheduledDispatch();
            void dispatch(false);
        }
        return true;
    };

    // Explicit output send by direction: the adapter names the window and
    // direction only (no endpoint, no cross flag); the core resolves the
    // strict target plus its current desktop and owns the membership
    // decision. No adapter topology check happens here.
    const submitOutputSend = (direction: string, follow: boolean): boolean => {
        const w = activeWindowId();
        if (w === null || !isDirection(direction)) {
            return false;
        }
        const cmd = cmdSendDirectional(w, direction, follow);
        if (cmd === null) {
            return false;
        }
        return submitCommand(cmd, `send-output-${direction}`);
    };

    // Whole-workspace migration by direction: the adapter names the source
    // output plus its current workspace and the direction only (never the
    // target, even with no active window); the core resolves the strict
    // target and owns the scope decision. No adapter topology check.
    const submitMigration = (direction: string): boolean => {
        const obs = route.observeForCommand();
        const out = activeOutputName();
        if (obs === null || out === null || !isDirection(direction)) {
            return false;
        }
        const topo = obs.topology.find((t) => t.out === out);
        if (topo === undefined || topo.current === "") {
            return false;
        }
        const cmd = cmdMigrateDirectional(direction);
        if (cmd === null) {
            return false;
        }
        return submitCommand(cmd, `migrate-${direction}`);
    };

    // Numbered workspace moves (follow/stay): positional send-numbered
    // 0..9 straight to core (D2/D3) with the keyboard implicit source
    // (retained home, else cached-live, else first live). Index 0 is the
    // trailing path: core reuses the live trailing empty or mints a stable
    // pending token and pends the send until the binding is reported.
    // Resolution is all core; this path never maps positions locally and
    // never view-switches: stays (follow=false) keep the origin view
    // because sends never switch views.
    const submitCatalogMove = (action: string, index: number, follow: boolean): void => {
        const w = activeWindowId();
        if (w === null || !Number.isInteger(index) || index < 0 || index > 9) {
            shortcutFailed(action);
            return;
        }
        const cmd = cmdSendNumbered(w, implicitSource("home-then-action"), index, follow);
        if (cmd === null || !submitCommand(cmd, action)) {
            shortcutFailed(action);
        }
    };

    // Opaque retained-intent persistence (native membership transport only,
    // never policy): one bounded ReadFloatIntent per generation hydrates the
    // verified durable map before the first admissible report; every accepted
    // core `intentDesired` row replaces that window's latest target (string
    // means exact bytes, null means explicit absence, missing rows carry no
    // authority). The reconciler persists the converged snapshot via
    // WriteFloatIntent only on desired-versus-durable difference. Enabled
    // only when floatIntent is set; offline harnesses bypass with an empty
    // hydrated map. Same Planner service, intent methods.
    const intentStore = createWorldIntentStore(
        {
            route: {
                service: WORLD_DBUS_SERVICE,
                object: WORLD_DBUS_OBJECT,
                iface: WORLD_DBUS_INTERFACE,
            },
            callDbus: (service, path, iface, method, payload, callback) => {
                try {
                    (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                        service, path, iface, method, payload, callback,
                    );
                } catch (error) {
                    void error;
                }
            },
            scheduleOnce,
            log,
            isStopped: () => stopped,
            getGeneration: () => state.boundGen,
            // Single hydration kick: one redispatch, never a poll or retry.
            // A parked command drains on the zero-delay path (never the
            // native 120 ms wait); nothing parked keeps native pacing.
            onHydrated: () => {
                if (!stopped) {
                    if (pendingInline.length > 0) {
                        scheduleDrain();
                    } else {
                        scheduleDispatch();
                    }
                }
            },
        },
        overrides.floatIntent === true,
    );

    // Native preimage store plus recovery coordinator: the dispatch
    // gate seeds the store per generation (ordinary tiling never gates
    // on it), restorePending runs persist-gated inside every runApply,
    // and fresh readbacks complete durable clears. A degraded store
    // disables only the native lanes.
    const nativePreimageStore = createNativePreimageStore(
        {
            route: {
                service: WORLD_DBUS_SERVICE,
                object: WORLD_DBUS_OBJECT,
                iface: WORLD_DBUS_INTERFACE,
            },
            callDbus: (service, path, iface, method, payload, callback) => {
                try {
                    (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                        service, path, iface, method, payload, callback,
                    );
                } catch (error) {
                    void error;
                }
            },
            scheduleOnce: (delay, cb) => {
                // Tag store timers so lane-isolating harnesses can skip
                // them exactly like the presentation watchdog (same
                // precedent: world-presentation.ts marks its watchdog).
                // The seed/flush timeout is a genuine product timer;
                // the tag only lets effect-lane sweeps exclude it.
                try {
                    (cb as unknown as Record<string, unknown>).preimageStoreTimer = true;
                } catch (error) {
                    void error;
                }
                return scheduleOnce(delay, cb);
            },
            log,
            isStopped: () => stopped,
            getGeneration: () => state.boundGen,
            // Single hydration kick: one redispatch, never a poll or retry.
            // A parked command drains on the zero-delay path (never the
            // native 120 ms wait); nothing parked keeps native pacing.
            onHydrated: () => {
                if (!stopped) {
                    if (pendingInline.length > 0) {
                        scheduleDrain();
                    } else {
                        scheduleDispatch();
                    }
                }
            },
        },
        true,
    );

    // Revisioned connection settings (strict v4, same discovery method):
    // the independent per-lifetime settings revision, starting at "1" per
    // producer lifetime and never reset except on generation rotation. The
    // settings message precedes the first report on the wire AND the first
    // report waits for the accepted settings reply, so initial reports are
    // authoritative: accepted settings (correlated by generation, request,
    // and revision) gate dispatch; the core owns revision rules
    // (stale/revision-reused never reset here). Steady-state resends ride
    // configChanged edges only, never polling. A send already outstanding
    // for the bound generation owns the wire: overlapping changes coalesce
    // into one dirty retry after it settles. Equal content never bumps the
    // revision: a lost send retries the same revision, and only changed
    // content advances it.
    let settingsRev = "0";
    let lastSettingsValuesKey: string | null = null;
    let settingsDirty = false;
    let settingsCounter = 0;
    // Outstanding settings send for the bound generation (fences every
    // callback and timeout: a stale completion never clears newer state,
    // never marks a replacement generation dirty, and never triggers a
    // duplicate handshake), plus the generation whose settings the broker
    // accepted (dispatch stays gated until this equals the bound
    // generation). Both reset on generation rotation and on stop.
    let pendingSettings: { gen: string; req: string; rev: string } | null = null;
    let settingsAcceptedGen: string | null = null;
    let settingsAcceptedRev: string | null = null;
    let settingsTimeoutCancel: (() => void) | null = null;
    const nativeRecovery = createNativeRecoveryCoordinator({
        store: nativePreimageStore,
        getFences: () => ({
            generation: state.boundGen,
            settingsRev,
            acceptedRev: state.lastAcceptedRev,
            watermark: state.currentInvalid,
            clock: state.lastClock,
            stopped,
        }),
        // Fresh capture after a restore run (real invalidate plus
        // dispatch, never fabricated evidence). Fires after every
        // restore batch with >=1 attempt and after each durable
        // recovery completion.
        requestObservation: () => {
            state.invalidate();
            scheduleDispatch();
        },
        log,
    });
    // Scoped native StateTarget hosts plus the production executor: the
    // roster joins the exact live UUID namespace and drops scope-foreign
    // windows when a scope class is built (ordinary tiling stays usable:
    // unreadable scope fails the lane closed, never the report).
    const nativeStateBase = createNativeStateHost(surface, readProp, log);
    const inStateScope = (ref: object): boolean | null => {
        if (scopeClass.length === 0) {
            return true;
        }
        try {
            return windowMatchesScopeClass(readProp, ref, scopeClass);
        } catch (error) {
            void error;
            return null;
        }
    };
    const scopedRoster = (): ReturnType<typeof nativeStateBase.roster> => {
        let list: ReturnType<typeof nativeStateBase.roster>;
        try {
            list = nativeStateBase.roster();
        } catch (error) {
            void error;
            return null;
        }
        if (list === null || scopeClass.length === 0) {
            return list;
        }
        const out: NonNullable<typeof list> = [];
        for (const entry of list) {
            let ok: boolean | null = null;
            try {
                ok = windowMatchesScopeClass(readProp, entry.ref, scopeClass);
            } catch (error) {
                void error;
                return null;
            }
            if (ok === null) {
                return null;
            }
            if (ok) {
                out.push(entry);
            }
        }
        return out;
    };
    const scopedIsStillListed = (ref: object): boolean => {
        try {
            if (!nativeStateBase.isStillListed(ref)) {
                return false;
            }
        } catch (error) {
            void error;
            return false;
        }
        const scoped = inStateScope(ref);
        return scoped === true;
    };
    const scopedStateHost = {
        ...nativeStateBase,
        roster: scopedRoster,
        isStillListed: scopedIsStillListed,
    };
    const listRecoveryDesktops = (): ReturnType<NativeRecoveryHost["listDesktops"]> => {
        try {
            const all = decodeList(readProp(surface, "desktops"), 4096);
            if (all === null || all.length === 0) {
                return null;
            }
            const out: Array<{ id: string | null; ref: object }> = [];
            const seen = new Set<string>();
            for (const d of all) {
                if (typeof d !== "object" || d === null) {
                    return null;
                }
                let id: unknown = null;
                try {
                    id = readProp(d as object, "id");
                } catch (error) {
                    void error;
                    return null;
                }
                if (typeof id !== "string" || !isOpaqueId(id) || seen.has(id)) {
                    return null;
                }
                seen.add(id);
                out.push({ id, ref: d as object });
            }
            return out;
        } catch (error) {
            void error;
            return null;
        }
    };
    const nativeRecoveryHost: NativeRecoveryHost = {
        readProp,
        log,
        roster: scopedRoster,
        isStillListed: scopedIsStillListed,
        readWindowId: (ref) => nativeStateBase.readWindowId(ref),
        readMaximizeMode: (ref) => nativeStateBase.readMaximizeMode(ref),
        readFullscreen: (ref) => nativeStateBase.readFullscreen(ref),
        readDesktops: (ref) => nativeStateBase.readDesktops(ref),
        readStacking: (ref) => nativeStateBase.readStacking(ref),
        listDesktops: listRecoveryDesktops,
        setMaximize: (ref, vertical, horizontal) => nativeStateBase.setMaximize(ref, vertical, horizontal),
        setFullscreen: (ref, value) => nativeStateBase.setFullscreen(ref, value),
        setDesktops: (ref, desktops) => {
            try {
                if (readProp(ref, "desktops") === undefined) {
                    return false;
                }
                return Reflect.set(ref, "desktops", [...desktops]);
            } catch (error) {
                void error;
                return false;
            }
        },
        setKeepAbove: (ref, value) => nativeStateBase.setKeepAbove(ref, value),
        setKeepBelow: (ref, value) => nativeStateBase.setKeepBelow(ref, value),
    };
    // Latest accepted reply for executor authority rechecks: the exact
    // current Controlled property lane plus lifetime/current reply plus
    // recovery/store gates. Set on every accepted capture before run.
    let lastAcceptedReply: WorldReply | null = null;
    const statePropertyToRecoverySlot = (property: string): string => {
        if (
            property === "maximized" || property === "fullscreen" ||
            property === "sticky" || property === "above"
        ) {
            return mapWorldStatePropertyToPreimage(
                property as "maximized" | "fullscreen" | "sticky" | "above",
            );
        }
        return property;
    };
    const nativeExecutor = createNativeStateExecutor({
        state,
        store: nativePreimageStore,
        host: scopedStateHost,
        requestFollowup: () => {
            if (!stopped && state.dirty) {
                scheduleDispatch();
            }
        },
        getFences: () => ({
            generation: state.boundGen,
            settingsRev,
            acceptedRev: state.lastAcceptedRev,
            watermark: state.currentInvalid,
            clock: state.lastClock,
            stopped,
        }),
        isStillAuthorized: (win, property) => {
            try {
                if (stopped || state.boundGen === null) {
                    return false;
                }
                const reply = lastAcceptedReply;
                if (reply === null || reply.gen !== state.boundGen) {
                    return false;
                }
                if (reply.rev !== state.lastAcceptedRev) {
                    return false;
                }
                // Settings must be accepted for this generation with no
                // send outstanding and no drift since acceptance: the
                // per-call fences alone reuse the captured settingsRev,
                // so the live accepted tuple is rechecked here.
                if (settingsAcceptedGen !== state.boundGen) {
                    return false;
                }
                if (pendingSettings !== null && pendingSettings.gen === state.boundGen) {
                    return false;
                }
                if (settingsRev === null || settingsAcceptedRev === null ||
                    settingsRev !== settingsAcceptedRev) {
                    return false;
                }
                // Fresh watermark + lifetime: no newer native input since
                // the armed lane, adapter still live on this generation.
                if (!isCanonicalU64(state.currentInvalid) || !isCanonicalU64(state.lastClock)) {
                    return false;
                }
                let gesture = false;
                try {
                    gesture = gestureActive();
                } catch (error) {
                    void error;
                    return false;
                }
                if (gesture) {
                    return false;
                }
                let row: WorldReply["windows"][number] | null = null;
                for (const r of reply.windows) {
                    if (r.win === win) {
                        row = r;
                        break;
                    }
                }
                if (row === null) {
                    return false;
                }
                let lane: { auth: string; reason: string; value: unknown; cmdSeq: unknown } | null = null;
                for (const t of row.state) {
                    if (t.property === property) {
                        lane = t;
                        break;
                    }
                }
                // Same-property target identity: the current reply must
                // still carry this exact property Controlled with a bound
                // boolean target and a canonical (or null) correlation.
                if (lane === null || lane.auth !== "controlled" || lane.reason !== "") {
                    return false;
                }
                if (typeof lane.value !== "boolean") {
                    return false;
                }
                if (lane.cmdSeq !== null && !isCanonicalU64(lane.cmdSeq as string)) {
                    return false;
                }
                const slot = statePropertyToRecoverySlot(property);
                try {
                    if (nativeRecovery.isBlocked(win, slot, state.boundGen)) {
                        return false;
                    }
                } catch (error) {
                    void error;
                    return false;
                }
                try {
                    if (!nativePreimageStore.isAvailable(state.boundGen)) {
                        return false;
                    }
                } catch (error) {
                    void error;
                    return false;
                }
                let ref: object | null = null;
                try {
                    ref = liveRefById(win);
                } catch (error) {
                    void error;
                    return false;
                }
                if (ref === null) {
                    return false;
                }
                const scoped = inStateScope(ref);
                if (scoped !== true) {
                    return false;
                }
                try {
                    if (!scopedIsStillListed(ref)) {
                        return false;
                    }
                } catch (error) {
                    void error;
                    return false;
                }
                return true;
            } catch (error) {
                void error;
                return false;
            }
        },
    });

    // Native effect renderer calls (never workspace policy): the presentation
    // subscriber paints accepted core shapes only (border, underlay, drop
    // preview); the effect remains the renderer with native anchoring plus
    // immediate hide-only vetoes. Fail-closed false/void when the bus is
    // unavailable.
    const highlightCall = (
        method: string, ...args: ReadonlyArray<unknown>
    ): boolean => {
        try {
            const call = overrides.highlightCallDbus !== undefined
                ? overrides.highlightCallDbus
                : (() => {
                    try {
                        const native: unknown = callDBus;
                        return typeof native === "function"
                            ? (native as (...callArgs: ReadonlyArray<unknown>) => void)
                            : null;
                    } catch (error) {
                        void error;
                        return null;
                    }
                })();
            if (call === null) {
                return false;
            }
            (call as (service: string, path: string, iface: string, method: string, ...rest: ReadonlyArray<unknown>) => void)(
                PRESENTATION_EFFECT_SERVICE,
                PRESENTATION_EFFECT_OBJECT,
                PRESENTATION_EFFECT_INTERFACE,
                method,
                ...args,
            );
            return true;
        } catch (error) {
            void error;
            return false;
        }
    };

    // Read-only presentation subscriber (Stage 5): event-driven consumer of
    // the broker ReadWorldPresentation projection (same-UID read-only,
    // separate from capture/actuation). Paints accepted core shapes only
    // (border, underlay, drop preview) through the native effect renderer;
    // never derives geometry or eligibility, never touches one-shot lanes.
    // Reads trigger on generation bind/rotation (reconnect seed), on
    // accepted captures, on wait wakes (a foreign accepted capture may
    // have advanced the projection), and on effect resets; a lost reply
    // retries on the shared host deadline. No polling, no self re-arm.
    // Preview gating is causal, not epoch-based: the producing native
    // identity must match the live open gesture identity, and every paint
    // must cover the latest native-invalidation witness. Read-only
    // observation for the presentation subscriber.
    const presentationSubscriber: WorldPresentationSubscriber = createWorldPresentationSubscriber({
        callDbus: (service, path, iface, method, payload, callback) => {
            try {
                (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                    service, path, iface, method, payload, callback,
                );
            } catch (error) {
                void error;
                throw error;
            }
        },
        getGeneration: () => state.boundGen,
        // Latest known causal witness for the subscriber's coverage gate:
        // the native-invalidation instance plus counter from the latest
        // fetched effect facts, or null when unknown (fail closed: no
        // drawable coverage without proof).
        getInvalidation: () => effectSnapshot === null || !rendererSealCurrent()
            ? null
            : { instance: effectSnapshot.instance, counter: effectSnapshot.invalidation },
        // Live open native gesture identity for the subscriber's preview
        // gate: the mapped native lifecycle identity behind the current
        // snapshot, or null when no gesture is open (a terminal is not
        // open). Exact identity match, never epoch or geometry inference.
        getGestureIdentity: () => rendererSealCurrent() ? gestureIdentityForPresentation() : null,
        isStopped: () => stopped,
        log,
        token,
        scheduleOnce,
        renderer: {
            renderPresentation: (payload) => rendererSealCurrent() && highlightCall(PRESENTATION_EFFECT_SET_METHOD, payload),
            hidePresentation: () => {
                highlightCall(PRESENTATION_EFFECT_HIDE_METHOD);
            },
            clearPresentation: () => {
                highlightCall(PRESENTATION_EFFECT_CLEAR_METHOD);
            },
        },
    });

    // External-command wait lifecycle (B1): one outstanding long-held
    // WaitWorldWake per generation. waitCursor is the last delivered wake
    // cursor ("0" before the first wake): it advances only on a delivered
    // wake, persists across same-generation rediscovery, and resets on a
    // new generation, so a lost reply re-armed with the old cursor can
    // never skip unseen work. waitHoldForDiscovery blocks re-arming while
    // a generation-mismatch recovery is outstanding. wakePendingCapture
    // marks a wake owed a capture when it arrived mid-flight; sendCapture
    // consumes it on start and wakeFollowup drains it at flight end, so no
    // wake is lost to single-flight contention.
    let waitCursor = "0";
    let waitNonceCounter = 0;
    let waitNonce = "";
    let waitGen: string | null = null;
    let waitOutstanding = false;
    let waitWatchdogCancel: (() => void) | null = null;
    let waitRetryCancel: (() => void) | null = null;
    let discoverHostCancel: (() => void) | null = null;
    // Host-deadline discovery chain: set on every discover send, cleared
    // only when a handshake binds, on a local invariant build failure, or
    // on stop.
    let discoverChainActive = false;
    let waitHoldForDiscovery = false;
    let wakePendingCapture = false;
    let effectWaiterOutstanding = false;
    let effectWaiterNonce = 0;
    let effectWaiterGen: string | null = null;
    let effectWatchdogCancel: (() => void) | null = null;
    let effectRetryCancel: (() => void) | null = null;
    let presentationProof: "none" | "queued" | "sampling" | "resample" = "none";
    let presentationProbeCancel: (() => void) | null = null;
    // Presentation renderer reset/reseed event (finding H, Stage 5): the
    // raw presentation-facts instance/availability is already read every
    // generation; an instance change (effect restart) or loss (teardown)
    // means the native paint is gone, so the subscriber forgets its painted
    // projection (clear first, then reseed read on the ordered channel) and
    // re-reads. The fire-and-forget renderer call succeeds vacuously while
    // the endpoint is down and the same-projection dedupe would otherwise
    // never resend: without this explicit event a restarted effect stays
    // blank. Silence is handled by the subscriber watchdog deadline. No
    // polling; the identity folds instance only (rev bumps already flow
    // through capture invalidation).
    let lastEffectIdentityForPresentation = "unknown";
    // Last proven non-null facts instance. Unknown intervals never clear
    // this: only a proven different instance is a stream replacement.
    // Reset on generation rotation and stop.
    let lastKnownEffectInstance: string | null = null;
    interface IntentPendingApply {
        readonly run: () => void;
        readonly gen: string;
        readonly watermark: string;
        readonly rev: string;
        readonly settingsRev: string | null;
        readonly drain: DrainState | null;
    }
    let intentPendingApply: IntentPendingApply | null = null;
    let terminalCaptureRetry: {
        envelope: string; source: string; watermark: string;
        gesture: { instance: string; serial: string; win: string };
        closedToken: ClosedEvidenceToken | null;
        focusChangesCut: FocusChangesCut | null;
        delivered: WorldAttemptLanes;
        attempts: number;
        timerCancel: (() => void) | null;
    } | null = null;
    const TERMINAL_CAPTURE_MAX_RETRIES = 2;
    // Last envelope source resolved by a VALID definitive broker reply
    // (accepted, stale-but-parsed, or in-band rejection). Transport loss
    // and invalid data (non-string, oversize, malformed) never resolve
    // the replay obligation: the same terminal stays pending and the
    // bounded cadence above still recovers it. Reset on generation
    // rotation and stop.
    let lastResolvedCaptureSource: string | null = null;

    const cancelGestureAckTimer = (): void => {
        try {
            gestureAckTimeoutCancel?.();
        } catch (error) {
            void error;
        }
        gestureAckTimeoutCancel = null;
    };
    const clearGestureAck = (): void => {
        cancelGestureAckTimer();
        gestureAckPending = null;
    };
    const cancelDiscoverChain = (): void => {
        discoverChainActive = false;
        try {
            discoverHostCancel?.();
        } catch (error) {
            void error;
        }
        discoverHostCancel = null;
    };
    const cancelEffectRecovery = (): void => {
        try {
            effectRetryCancel?.();
        } catch (error) {
            void error;
        }
        effectRetryCancel = null;
    };
    const cancelGestureRecovery = (): void => {
        try {
            gestureRetryCancel?.();
        } catch (error) {
            void error;
        }
        gestureRetryCancel = null;
    };
    const cancelWaitRecovery = (): void => {
        try {
            waitRetryCancel?.();
        } catch (error) {
            void error;
        }
        waitRetryCancel = null;
    };
    const clearTerminalCaptureRetry = (): void => {
        try {
            terminalCaptureRetry?.timerCancel?.();
        } catch (error) {
            void error;
        }
        terminalCaptureRetry = null;
    };
    const setEffectSnapshot = (next: PresentationSnapshot | null): void => {
        effectSnapshot = next;
        if (next === null) {
            presentationProof = "none";
            presentationDispatchReady = false;
            presentationProbeCancel?.();
            presentationProbeCancel = null;
            // Unknown facts (unavailable/malformed/timeout/teardown, or a
            // generation rotation whose reset rides the generation lane):
            // hide display-only. Unknown is not a proven stream
            // replacement, so the painted point and the last known
            // instance are retained.
            const identity = "unknown";
            if (identity !== lastEffectIdentityForPresentation) {
                lastEffectIdentityForPresentation = identity;
                try {
                    presentationSubscriber.notifyEffectUnknown();
                } catch (error) {
                    void error;
                }
            }
            return;
        }
        const identity = `known:${next.instance}`;
        if (identity !== lastEffectIdentityForPresentation) {
            lastEffectIdentityForPresentation = identity;
        }
        // Only a proven different instance resets the stream (effect
        // restart with a new instance). A same-instance return after an
        // unknown interval recovers without reset.
        if (lastKnownEffectInstance !== null && next.instance !== lastKnownEffectInstance) {
            try {
                presentationSubscriber.notifyEffectReset();
            } catch (error) {
                void error;
            }
        }
        lastKnownEffectInstance = next.instance;
    };
    // Dead-generation intent drop: pending inline intents, the held
    // capacity-drain segment, and every flight batch belong to the
    // superseded generation and drop with one diagnostic, never reminted
    // into the replacement namespace. The presentation paint belongs to
    // the dead generation too: unbind the subscriber now (immediate hide,
    // in-flight reads fenced off) so no stale paint survives into the
    // replacement; the successful rediscovery re-seeds it. Callers
    // rediscover (or continue, for discovery itself).
    const dropDeadGenerationIntents = (): void => {
        // The held drain intents already belong to pendingInline.
        const dropped = pendingInline.length;
        pendingInline.length = 0;
        queueFullDrain = null;
        cancelScheduledDrain();
        flightBatches.clear();
        captureReplay = null;
        intentPendingApply = null;
        sealResetRequired = false;
        rendererSealFence = null;
        subjectGuard += 1;
        if (dropped > 0) {
            log(`omnitiler:world:inline-dropped reason=generation-mismatch depth=${dropped}`);
        }
        try {
            presentationSubscriber.notifyGeneration(null);
        } catch (error) {
            void error;
        }
    };

    // Authenticated discovery (strict v4 handshake): the handshake binds
    // the sole adapter producer lifetime and the serving core generation.
    // A changed generation cancels flights, ordering, the queue-client
    // namespace, and desired caches (never native wins); the adapter
    // re-observes and command issuers re-establish with fresh per-client
    // command ids. The handshake and the settings snapshot share the
    // discovery method, dispatched by type server-side; no second route.
    const discover = (status = perOutputDesktopStatus(surface, optionsSource)): void => {
        if (stopped) {
            return;
        }
        const round = ++discCounter;
        const reqId = `disc-${round}`;
        const nativePerOutput = status === "enabled";
        if (state.boundGen !== null && boundNativePerOutput !== nativePerOutput) {
            // Fence the old contract before offering a different selector
            // scope, regardless of what triggered this discovery.
            state.boundGen = null;
            boundNativePerOutput = false;
            state.inFlight = null;
            state.invalidate();
            intentPendingApply = null;
            clearTerminalCaptureRetry();
            dropDeadGenerationIntents();
            killPending("native-selector-changed");
            waitHoldForDiscovery = true;
            wakePendingCapture = false;
            waitOutstanding = false;
            waitNonce = "";
            try {
                waitWatchdogCancel?.();
            } catch (error) {
                void error;
            }
            waitWatchdogCancel = null;
            cancelWaitRecovery();
            log("omnitiler:world:stale reason=native-selector-changed recovery=rediscover");
        }
        offeredNativePerOutput = nativePerOutput;
        notePerOutputStatus(status);
        const payload = buildHandshakeRequest(adapter, reqId, ownApplicationIdentity(), {
            ...defaultKwinCapabilities(nativePerOutput), sharedNativeRoster,
        });
        if (payload === null) {
            log("omnitiler:world:discover-invalid recovery=rearm");
            cancelDiscoverChain();
            armWait();
            return;
        }
        let settled = false;
        discoverOutstanding = true;
        discoverChainActive = true;
        const timeoutCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            if (!settled && !stopped && round === discCounter) {
                settled = true;
                discoverOutstanding = false;
                log("omnitiler:world:discover-timeout recovery=on-next-event");
            }
        });
        // Host-deadline discovery recovery: when the host kills the call
        // without a callback (errors never call back), the 2 s timer above
        // already gave up waiting on a native event that may never come.
        // Retry once per host deadline until a handshake binds: host-chained,
        // never idle polling. A bound generation is not proof of liveness
        // (the wait watchdog proved silence), so the chain persists while
        // no binding answer arrived. Sending cancels any previous host timer
        // so exactly one chain stays live across overlapping discovers. A
        // sent round that fails to bind (transport, oversize, malformed or
        // refused reply, inadmissible identity, or a synchronous send
        // throw) leaves this chain live: it is the sole recovery owner, and
        // the failed round never revives a wait.
        try {
            discoverHostCancel?.();
        } catch (error) {
            void error;
        }
        discoverHostCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            if (stopped || round !== discCounter || !discoverChainActive) {
                return;
            }
            discoverHostCancel = null;
            log("omnitiler:world:discover-host-timeout recovery=rediscover");
            discover();
        });
        try {
            (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                WORLD_DBUS_SERVICE, WORLD_DBUS_OBJECT, WORLD_DBUS_INTERFACE,
                WORLD_DISCOVERY_METHOD, payload, (reply: unknown) => {
                    if (settled) {
                        return;
                    }
                    settled = true;
                    timeoutCancel();
                    if (stopped || round !== discCounter) {
                        return;
                    }
                    discoverOutstanding = false;
                    if (typeof reply !== "string") {
                        log("omnitiler:world:discover-transport recovery=host-deadline");
                        return;
                    }
                    if (utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
                        log("omnitiler:world:discover-oversize recovery=host-deadline");
                        return;
                    }
                    const parsed = parseHandshakeReply(reply);
                    if (parsed === null) {
                        const failure = parseSetupError(reply);
                        if (failure !== null) {
                            log(`omnitiler:world:discover-rejected kind=${token(failure.kind)} recovery=host-deadline`);
                        } else {
                            log("omnitiler:world:discover-malformed recovery=host-deadline");
                        }
                        return;
                    }
                    // Authenticated discovery: the handshake reply must be
                    // an accepted (ready:false, empty kind) generation grant
                    // echoing this adapter lifetime plus the exact
                    // outstanding handshake req. Anything else binds nothing
                    // and resets nothing.
                    if (
                        parsed.ready !== false || parsed.kind !== "" ||
                        parsed.gen === null || parsed.adapter !== adapter || parsed.req !== reqId
                    ) {
                        log("omnitiler:world:discover-rejected recovery=host-deadline");
                        return;
                    }
                    const changed = state.onDiscovery(parsed.gen, adapter, parsed.req, reqId);
                    boundNativePerOutput = nativePerOutput;
                    if (changed) {
                        rosterSpend = createWorldRosterSpendState();
                        rosterFeedback = undefined;
                        // New generation owns a fresh intent snapshot: reseed
                        // the map before the post-discovery dispatch so the
                        // first admissible report carries it. The superseded
                        // round (if any) fences on its nonce.
                        intentStore.seed(parsed.gen);
                        // Native preimage seed alongside intent: one bounded
                        // read per generation; degraded Store disables only
                        // native lanes, never ordinary tiling.
                        try {
                            nativePreimageStore.seed(parsed.gen);
                        } catch (error) {
                            void error;
                        }
                        nativeRecovery.seed(parsed.gen);
                        nativeRecovery.reset(parsed.gen);
                        try {
                            nativeExecutor.reset(parsed.gen);
                        } catch (error) {
                            void error;
                        }
                        lastAcceptedReply = null;
                        crossingArrivals.clear();
                        // New generation: queued intents belong to the dead
                        // generation and drop with one diagnostic; the
                        // binding snapshot and one-shot native effects
                        // reset with the backend that owned them. The
                        // presentation subscriber clears its paint for the
                        // dead generation and seeds one read for the new one
                        // (reconnect seed, never a stale repaint).
                        dropDeadGenerationIntents();
                        logicalOfNative.clear();
                        // Fresh generation owns a fresh settings revision
                        // namespace: the post-discovery snapshot below
                        // re-proves every setting from rev 1. The outstanding
                        // send (if any) belongs to the dead generation and
                        // its fenced callbacks can no longer settle or dirty
                        // the replacement.
                        settingsRev = "0";
                        lastSettingsValuesKey = null;
                        settingsDirty = false;
                        pendingSettings = null;
                        settingsAcceptedGen = null;
                        settingsAcceptedRev = null;
                        setHoverMotionEnabled(false);
                        try {
                            settingsTimeoutCancel?.();
                        } catch (error) {
                            void error;
                        }
                        settingsTimeoutCancel = null;
                        try {
                            presentationSubscriber.notifyGeneration(parsed.gen);
                        } catch (error) {
                            void error;
                        }
                    } else {
                        // Same-generation rediscovery (service owner change or
                        // rebind): force one fresh presentation read so a
                        // restarted service with an empty cache hides instead
                        // of holding a pre-restart paint.
                        try {
                            presentationSubscriber.notifyGeneration(parsed.gen);
                        } catch (error) {
                            void error;
                        }
                    }
                    if (changed) {
                        try {
                            overrides.onTraySnapshotResync?.();
                        } catch (error) {
                            void error;
                        }
                    }
                    log(`omnitiler:world:discovered gen=${token(parsed.gen)}`);
                    cancelDiscoverChain();
                    waitHoldForDiscovery = false;
                    if (changed) {
                        waitCursor = "0";
                        wakePendingCapture = false;
                        // A fresh generation re-observes from a new
                        // watermark: the post-discovery dispatch below
                        // re-proves every native fact. A same-generation
                        // rebind is transport-only (the broker map persists),
                        // so it must not fabricate a native invalidation: the
                        // bump would supersede an in-flight terminal envelope
                        // and suppress its exact same-envelope recovery while
                        // the terminal is factually unchanged.
                        state.invalidate();
                    }
                    // A fresh generation drops the old effect identity
                    // before the post-discovery observation: stale snapshots
                    // and replaced waiters never cross the rotation. The
                    // proven new instance arrives with fresh facts; the
                    // unknown gap itself never resets the stream.
                    lastKnownEffectInstance = null;
                    setEffectSnapshot(null);
                    effectWaiterOutstanding = false;
                    effectWaiterGen = null;
                    try {
                        effectWatchdogCancel?.();
                    } catch (error) {
                        void error;
                    }
                    effectWatchdogCancel = null;
                    cancelEffectRecovery();
                    // A fresh generation also drops the old gesture identity:
                    // the broker map reset with the engine, so stale core
                    // ids and replaced waiters never cross the rotation. An
                    // unavailable interval inside a generation recovers
                    // without reset (broker mapping persists there). A
                    // same-generation rebind keeps the pending terminal, its
                    // proven association, and its exact same-envelope retry:
                    // the broker remembers the settlement under this generation.
                    if (changed) {
                        gestureSnapshot = null;
                        gestureTerminalPending = null;
                        gestureBoundAssoc = null;
                        dropFollowup = null;
                        clearGestureAck();
                        clearTerminalCaptureRetry();
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            worldTraceProbes.get(state)?.noteGestureReset();
                            clearDevFixtureControls("generation-reset");
                        }
                        lastResolvedCaptureSource = null;
                        gestureWaiterOutstanding = false;
                        gestureWaiterGen = null;
                        try {
                            gestureWatchdogCancel?.();
                        } catch (error) {
                            void error;
                        }
                        gestureWatchdogCancel = null;
                        cancelGestureRecovery();
                    }
                    void sendSettings("discover", true);
                    void dispatch(false);
                    armEffectWaiter();
                    armGestureWaiter();
                    armWait();
                },
            );
        } catch (error) {
            void error;
            timeoutCancel();
            if (stopped || round !== discCounter) {
                return;
            }
            discoverOutstanding = false;
            log("omnitiler:world:discover-transport recovery=host-deadline");
        }
    };

    // Send one revisioned settings snapshot on the discovery method
    // (same method as the handshake, dispatched by type server-side). The
    // message precedes the first report on the wire AND the first report
    // waits for the accepted reply (dispatch stays gated until the broker
    // accepts this generation's settings), so initial reports become
    // authoritative. Equal content reuses the revision (idempotent across
    // same-generation rebinds and lost-send retries, which resend the same
    // revision); only changed content bumps it. A send already outstanding
    // for the bound generation owns the wire: overlapping changes coalesce
    // into one dirty retry after it settles. Every callback and timeout is
    // fenced by the pending (generation, request, revision) identity: a
    // stale completion never clears newer state, never dirties a
    // replacement generation, and never triggers a duplicate handshake. A
    // generation-mismatch refusal re-enters discovery only when still
    // bound to that generation (the sole bound-handshake trigger). Never
    // sends while unbound; never resets the revision except on generation
    // rotation; a revision-exhausted counter only marks retry (same safe
    // failure convention as every other settings loss), never a handshake.
    function sendSettings(reason: string, force: boolean): void {
        if (stopped || state.boundGen === null) {
            return;
        }
        const gen = state.boundGen;
        let values: Array<[string, unknown]>;
        try {
            values = settings.snapshotConnectionValues();
        } catch (error) {
            void error;
            return;
        }
        const hoverEnabled = isHoverEnabledInValues(values);
        if (!hoverEnabled) {
            setHoverMotionEnabled(false);
        }
        let valuesKey = "";
        try {
            valuesKey = JSON.stringify(values);
        } catch (error) {
            void error;
            return;
        }
        if (!force && valuesKey === lastSettingsValuesKey) {
            return;
        }
        // An outstanding send for this generation owns the wire: changed
        // content coalesces into one dirty retry after it settles, while
        // equal content is already covered by the flight.
        if (pendingSettings !== null && pendingSettings.gen === gen) {
            if (valuesKey !== lastSettingsValuesKey) {
                settingsDirty = true;
            }
            return;
        }
        if (valuesKey !== lastSettingsValuesKey) {
            const next = incrementU64(settingsRev);
            if (next === null) {
                log("omnitiler:world:settings-rev-exhausted recovery=on-next-event");
                settingsDirty = true;
                return;
            }
            settingsRev = next;
            lastSettingsValuesKey = valuesKey;
        }
        const sentRev = settingsRev;
        settingsCounter += 1;
        const reqId = `set-${settingsCounter}`;
        const payload = buildSettingsRequest(adapter!, gen, reqId, sentRev, values);
        if (payload === null) {
            log("omnitiler:world:settings-invalid recovery=on-next-event");
            settingsDirty = true;
            return;
        }
        let settled = false;
        pendingSettings = { gen, req: reqId, rev: sentRev };
        try {
            settingsTimeoutCancel?.();
        } catch (error) {
            void error;
        }
        settingsTimeoutCancel = null;
        const timeoutCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            if (!settled) {
                settled = true;
                // Fenced: only the still-current send marks retry; a
                // superseded timeout never clears newer content or rev.
                if (
                    pendingSettings !== null && pendingSettings.gen === gen &&
                    pendingSettings.req === reqId && state.boundGen === gen
                ) {
                    pendingSettings = null;
                    settingsTimeoutCancel = null;
                    log("omnitiler:world:settings-timeout recovery=on-next-event");
                    settingsDirty = true;
                }
            }
        });
        settingsTimeoutCancel = timeoutCancel;
        try {
            (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                WORLD_DBUS_SERVICE, WORLD_DBUS_OBJECT, WORLD_DBUS_INTERFACE,
                WORLD_DISCOVERY_METHOD, payload, (reply: unknown) => {
                    if (settled) {
                        return;
                    }
                    // Fenced: a superseded or replaced send's late reply is
                    // a no-op that never settles a newer flight, never
                    // dirties the replacement, and never rediscovers.
                    if (
                        pendingSettings === null || pendingSettings.gen !== gen ||
                        pendingSettings.req !== reqId || pendingSettings.rev !== sentRev ||
                        state.boundGen !== gen
                    ) {
                        log("omnitiler:world:settings-stale recovery=ignore");
                        return;
                    }
                    // Correlation precedes settlement: a well-formed reply
                    // for another request must not consume this flight. The
                    // timeout stays armed and the correlated accept still
                    // lands; transport-level failures below still settle
                    // with retry as before.
                    if (typeof reply === "string" && utf8ByteLength(reply) <= WORLD_MAX_REPLY_BYTES) {
                        const probe = parseSettingsReply(reply);
                        if (
                            probe !== null &&
                            (probe.adapter !== adapter || probe.gen !== gen ||
                                probe.req !== reqId || probe.rev !== sentRev)
                        ) {
                            log("omnitiler:world:settings-stale recovery=ignore");
                            return;
                        }
                    }
                    settled = true;
                    timeoutCancel();
                    settingsTimeoutCancel = null;
                    if (typeof reply !== "string") {
                        log("omnitiler:world:settings-transport recovery=on-next-event");
                        pendingSettings = null;
                        settingsDirty = true;
                        return;
                    }
                    if (utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
                        log("omnitiler:world:settings-oversize recovery=on-next-event");
                        pendingSettings = null;
                        settingsDirty = true;
                        return;
                    }
                    const parsed = parseSettingsReply(reply);
                    if (parsed === null) {
                        const failure = parseSetupError(reply);
                        if (failure !== null && failure.kind === "generation-mismatch") {
                            pendingSettings = null;
                            if (state.boundGen === gen) {
                                dropDeadGenerationIntents();
                                killPending("generation-mismatch");
                                waitHoldForDiscovery = true;
                                wakePendingCapture = false;
                                log("omnitiler:world:generation-mismatch recovery=rediscover");
                                discover();
                            } else {
                                log("omnitiler:world:settings-stale recovery=on-next-event");
                            }
                            return;
                        }
                        log("omnitiler:world:settings-malformed recovery=on-next-event");
                        pendingSettings = null;
                        settingsDirty = true;
                        return;
                    }
                    if (
                        parsed.adapter !== adapter || parsed.gen !== gen ||
                        parsed.req !== reqId || parsed.rev !== sentRev
                    ) {
                        log("omnitiler:world:settings-stale recovery=ignore");
                        return;
                    }
                    // Correlated definitive reply: this generation's settings
                    // are accepted (or definitively disposed as stale /
                    // revision-reused), so dispatch is authoritative from
                    // here. The content key and revision are retained: an
                    // equal-content retry resends the same revision.
                    pendingSettings = null;
                    settingsAcceptedGen = gen;
                    settingsAcceptedRev = sentRev;
                    if (!hoverEnabled || !settingsDirty) {
                        setHoverMotionEnabled(hoverEnabled);
                    }
                    const diag = parsed.diagnostics
                        .map((d) => `${d.key}:${d.kind}`)
                        .join(",");
                    log(`omnitiler:world:settings status=${token(parsed.status)} rev=${token(parsed.rev)} reason=${token(reason)}` +
                        (diag === "" ? "" : ` diagnostics=${token(diag)}`));
                    if (!stopped) {
                        void dispatch(false);
                    }
                },
            );
        } catch (error) {
            void error;
            timeoutCancel();
            settingsTimeoutCancel = null;
            // A synchronous transport throw owns no flight: only clear a
            // still-current pending so the next event retries the same rev.
            if (
                pendingSettings !== null && pendingSettings.gen === gen &&
                pendingSettings.req === reqId && state.boundGen === gen
            ) {
                pendingSettings = null;
                log("omnitiler:world:settings-transport recovery=on-next-event");
                settingsDirty = true;
            }
        }
    }

    // Fresh per-capture source correlation (opaque, bounded): every
    // capture mints a new source; byte-identical redelivery replays exactly
    // server-side while a changed same-source body refuses. Never reused,
    // never empty, never a sequence. The per-lifetime capture sequence
    // mints alongside: 1-based, monotonic, never reset on rediscovery under
    // the same producer lifetime.
    const mintSource = (): string => {
        sourceCounter += 1;
        let rand = "0";
        try {
            rand = Math.floor(Math.random() * 0x100000000).toString(36);
        } catch (error) {
            void error;
            rand = "0";
        }
        return `src-${sourceCounter.toString(36)}-${rand}`;
    };
    const mintSourceSeq = (): string | null => {
        const next = incrementU64(sourceSeq);
        if (next === null) {
            return null;
        }
        sourceSeq = next;
        return next;
    };

    const queuePresentationProof = (): void => {
        presentationProof = "queued";
        presentationProbeCancel = scheduleOnce(0, () => {
            presentationProbeCancel = null;
            if (stopped || presentationProof !== "queued") return;
            if (discoverOutstanding) {
                presentationProof = "none";
                return;
            }
            presentationProof = "sampling";
            // Retire the old held callback: its reply may have been sent
            // before this native event, even if delivered after it. The
            // empty cursor samples the effect in the next native turn,
            // after all slots for this event have run.
            effectWaiterOutstanding = false;
            effectWaiterGen = null;
            cancelEffectRecovery();
            effectWatchdogCancel?.();
            effectWatchdogCancel = null;
            armEffectWaiter(true);
        });
    };

    const requestPresentationProof = (): void => {
        if (effectSnapshot === null || state.boundGen === null || discoverOutstanding) return;
        presentationDispatchReady = false;
        if (presentationProof === "none") queuePresentationProof();
        else if (presentationProof === "sampling") presentationProof = "resample";
    };

    // Strict versioned parse of one effect facts reply: v:1 with an
    // opaque instance/rev, 0/1 chord lanes, finite style doubles, an
    // explicit changed/superseded lane pair and an availability lane.
    // Oversize payloads refuse like malformed ones (bounded ingress: the
    // genuine reply is tiny). A contradictory chord (held without known)
    // refuses too, and the chord folds to false whenever unknown: the
    // script never reports a level it cannot prove. Any other shape is
    // unknown (never a partial snapshot: a half-parsed chord with guessed
    // style would mix sources).
    const parseEffectFacts = (reply: unknown): (PresentationSnapshot & { changed: boolean; superseded: boolean; available: boolean }) | null => {
        if (typeof reply !== "string") {
            return null;
        }
        if (utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
            return null;
        }
        let value: unknown;
        try {
            value = JSON.parse(reply);
        } catch (error) {
            void error;
            return null;
        }
        if (typeof value !== "object" || value === null || Array.isArray(value)) {
            return null;
        }
        const r = value as Record<string, unknown>;
        if (r["v"] !== 1) {
            return null;
        }
        const instance = r["instance"];
        const rev = r["rev"];
        const invalidation = r["invalidation"];
        const chord = r["chord"];
        const chordKnown = r["chordKnown"];
        const gap = r["gap"];
        const width = r["width"];
        const extension = r["extension"];
        const radius = r["radius"];
        const borderEnabledRaw = r["borderEnabled"];
        const underlayEnabledRaw = r["underlayEnabled"];
        const changed = r["changed"];
        const superseded = r["superseded"];
        const available = r["available"];
        if (
            typeof instance !== "string" || instance === "" || instance.length > 128 ||
            typeof rev !== "string" || rev === "" || rev.length > 128 ||
            typeof invalidation !== "string" || !isCanonicalU64(invalidation) ||
            (chord !== 0 && chord !== 1) || (chordKnown !== 0 && chordKnown !== 1) ||
            (chord === 1 && chordKnown !== 1) ||
            typeof gap !== "number" || !Number.isFinite(gap) ||
            typeof width !== "number" || !Number.isFinite(width) ||
            typeof extension !== "number" || !Number.isFinite(extension) ||
            typeof radius !== "number" || !Number.isFinite(radius) ||
            (borderEnabledRaw !== 0 && borderEnabledRaw !== 1) ||
            (underlayEnabledRaw !== 0 && underlayEnabledRaw !== 1) ||
            (changed !== 0 && changed !== 1) ||
            (superseded !== 0 && superseded !== 1) ||
            (available !== 0 && available !== 1)
        ) {
            return null;
        }
        return {
            instance, rev, invalidation, chord: chord === 1 && chordKnown === 1,
            borderGap: gap, borderWidth: width, underlayExtension: extension,
            borderRadius: radius, borderEnabled: borderEnabledRaw === 1,
            underlayEnabled: underlayEnabledRaw === 1,
            changed: changed === 1, superseded: superseded === 1, available: available === 1,
        };
    };

    // Single held effect-facts waiter for the bound generation. Re-arm
    // FIRST on every terminal waiter reply (the effect parks the new
    // waiter immediately), then invalidate on changed snapshots so the
    // fresh facts precede their observation. The 25 s host watchdog drops
    // a killed call to unknown (hide) and re-arms with the same identity,
    // so an enabled-later effect is adopted without polling and a
    // removed effect hides without wedging the capture lane.
    // Single host-bound effect-facts recovery chain: at most one live 25 s
    // timer; arming while one lives keeps the original deadline (never
    // overwritten). On fire the waiter re-arms if the generation still
    // holds it; an unbound generation waits for discovery, which arms
    // directly. Superseded and malformed lanes converge here, so neither
    // can hot-loop: at most one waiter flight per host deadline.
    const scheduleEffectRecovery = (): void => {
        if (stopped || effectRetryCancel !== null) {
            return;
        }
        effectRetryCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            effectRetryCancel = null;
            if (stopped || effectWaiterOutstanding) {
                return;
            }
            if (state.boundGen === null || discoverOutstanding) {
                return;
            }
            armEffectWaiter();
        });
    };
    // Terminal reply of one held effect-facts call. The nonce plus
    // generation fence stale completions first (a retried waiter owns the
    // slot; a late callback neither clears it nor re-arms beside it).
    // Every valid reply re-arms for the current generation; only changed
    // snapshots invalidate (a lease expiry is not work and never dispatches
    // by itself). A superseded waiter stands down to the host deadline
    // instead of ping-ponging an immediate re-arm against its replacement.
    // A malformed reply hides presentation (unknown snapshot plus one
    // follow-up capture) and then stands down the same way: a persistently
    // malformed effect yields one call per host deadline, never a hot
    // re-arm loop over a stale snapshot.
    const onEffectFactsReply = (nonce: number, gen: string, reply: unknown, samplePresentation: boolean): void => {
        if (stopped) {
            return;
        }
        if (nonce !== effectWaiterNonce || gen !== effectWaiterGen) {
            log("omnitiler:world:effect-facts-stale recovery=ignore");
            return;
        }
        effectWaiterOutstanding = false;
        effectWaiterGen = null;
        if (gen !== state.boundGen) {
            log("omnitiler:world:effect-facts-stale recovery=ignore");
            return;
        }
        const parsed = parseEffectFacts(reply);
        if (parsed === null) {
            // Malformed/oversize/invalid: unknown supersedes any retained
            // snapshot (a stale chord or style must never ride another
            // capture). Content-gated publish: only a known->unknown
            // transition dispatches; an already-unknown lane stands down
            // silently to the single host-deadline recovery chain.
            const hadEffectFacts = effectSnapshot !== null;
            if (hadEffectFacts) {
                log("omnitiler:world:effect-facts-malformed recovery=host-deadline-unknown");
            }
            setEffectSnapshot(null);
            if (hadEffectFacts) {
                state.invalidate();
                scheduleDispatch();
            }
            scheduleEffectRecovery();
            return;
        }
        if (!parsed.available) {
            // Explicit endpoint teardown: same unknown treatment as
            // malformed, with its own reason. Content-gated publish: only
            // a known->unknown transition dispatches. The next waiter
            // (after a restart) re-binds a fresh instance; a stale one
            // never applies here because generation fencing already
            // dropped it.
            const hadEffectFacts = effectSnapshot !== null;
            if (hadEffectFacts) {
                log("omnitiler:world:effect-facts-unavailable recovery=host-deadline-unknown");
            }
            setEffectSnapshot(null);
            if (hadEffectFacts) {
                state.invalidate();
                scheduleDispatch();
            }
            scheduleEffectRecovery();
            return;
        }
        if (parsed.superseded) {
            if (samplePresentation) {
                // The immediate sample cannot be parked or superseded by
                // a waiter. An unexpected reply cannot prove current facts.
                setEffectSnapshot(null);
                state.invalidate();
                scheduleDispatch();
            }
            // Replaced by a newer waiter: stand down to the host deadline
            // instead of ping-ponging an immediate re-arm. The snapshot is
            // kept: supersession is transport, never newer facts.
            log("omnitiler:world:effect-facts-superseded recovery=host-deadline");
            scheduleEffectRecovery();
            return;
        }
        const previousAppearance = effectSnapshot;
        setEffectSnapshot({
            instance: parsed.instance, rev: parsed.rev, invalidation: parsed.invalidation,
            chord: parsed.chord,
            borderGap: parsed.borderGap, borderWidth: parsed.borderWidth,
            underlayExtension: parsed.underlayExtension,
            borderRadius: parsed.borderRadius, borderEnabled: parsed.borderEnabled,
            underlayEnabled: parsed.underlayEnabled,
        });
        // The six native Appearance values are effect-sourced. Compare the
        // primitives against the previous snapshot before touching the
        // settings lane: invalidation bumps arrive per native frame, and a
        // full snapshot allocation per frame is unnecessary. First complete
        // facts and real style/enable changes send; a change during an
        // outstanding send coalesces through the existing dirty retry.
        if (
            previousAppearance === null ||
            previousAppearance.borderGap !== parsed.borderGap ||
            previousAppearance.borderWidth !== parsed.borderWidth ||
            previousAppearance.underlayExtension !== parsed.underlayExtension ||
            previousAppearance.borderRadius !== parsed.borderRadius ||
            previousAppearance.borderEnabled !== parsed.borderEnabled ||
            previousAppearance.underlayEnabled !== parsed.underlayEnabled
        ) {
            sendSettings("effect-appearance", false);
        }
        if (samplePresentation && presentationProof === "resample") {
            queuePresentationProof();
        } else {
            if (samplePresentation) {
                presentationProof = "none";
                presentationDispatchReady = true;
                cancelScheduledDispatch();
            }
            armEffectWaiter();
        }
        if (parsed.changed) {
            // Content-gated like the gesture lane: per-frame invalidation
            // bumps stay silent while regime transitions (effect restart,
            // chord toggle, style change) stay diagnosable. The facts
            // revision advances on every bump, so it must not key the
            // gate; chord plus style numbers identify the regime.
            const effectChangeKey =
                `${state.boundGen ?? ""}\u0000${parsed.instance}\u0000${parsed.chord ? 1 : 0}\u0000${parsed.borderGap}\u0000${parsed.borderWidth}\u0000${parsed.underlayExtension}\u0000${parsed.borderRadius}\u0000${parsed.borderEnabled}\u0000${parsed.underlayEnabled}`;
            if (effectChangeKey !== lastEffectChangedLog) {
                lastEffectChangedLog = effectChangeKey;
                log(`omnitiler:world:effect-facts-changed instance=${token(parsed.instance)} rev=${token(parsed.rev)}`);
            }
        }
        if (parsed.changed || samplePresentation) {
            state.invalidate();
            scheduleDispatch();
        }
    };

    function armEffectWaiter(samplePresentation = false): void {
        if (stopped || effectWaiterOutstanding) {
            return;
        }
        if (state.boundGen === null || discoverOutstanding) {
            return;
        }
        // The facts lane is opt-in transport: without the effect seam the
        // lane stays unknown (hide) and nothing is armed, so offline
        // doubles without an effect service observe zero lane impact.
        const effectCall = overrides.effectCallDbus;
        if (effectCall === undefined) {
            return;
        }
        const gen = state.boundGen;
        effectWaiterNonce += 1;
        const nonce = effectWaiterNonce;
        effectWaiterGen = gen;
        effectWaiterOutstanding = true;
        const request = JSON.stringify({
            instance: samplePresentation ? "" : effectSnapshot?.instance ?? "",
            rev: samplePresentation ? "" : effectSnapshot?.rev ?? "",
            leaseMs: EFFECT_FACTS_LEASE_MS,
        });
        let settled = false;
        effectWatchdogCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            if (settled || stopped || nonce !== effectWaiterNonce) {
                return;
            }
            settled = true;
            effectWaiterOutstanding = false;
            effectWaiterGen = null;
            effectWatchdogCancel = null;
            // Content-gated unknown transition: the snapshot clear is
            // mandatory (stale facts must never ride another capture) but
            // the follow-up capture publishes only a known->unknown
            // transition. An already-unknown watchdog re-arms silently for
            // enabled-later recovery at the same host cadence.
            const hadEffectFacts = effectSnapshot !== null;
            if (hadEffectFacts) {
                log("omnitiler:world:effect-facts-host-timeout recovery=rearm-unknown");
            }
            setEffectSnapshot(null);
            if (hadEffectFacts) {
                state.invalidate();
                scheduleDispatch();
            }
            armEffectWaiter();
        });
        try {
            (effectCall as NonNullable<WorldEntryOverrides["effectCallDbus"]>)(
                EFFECT_FACTS_SERVICE, EFFECT_FACTS_OBJECT, EFFECT_FACTS_INTERFACE,
                EFFECT_FACTS_WAIT_METHOD, request, (reply: unknown) => {
                    if (settled) {
                        return;
                    }
                    if (nonce !== effectWaiterNonce || gen !== effectWaiterGen) {
                        // Stale completion (superseded arm or rotated
                        // generation): never clears the current slot and
                        // never cancels its watchdog. The orphaned waiter
                        // is terminal here; the live arm keeps its timeout.
                        settled = true;
                        log("omnitiler:world:effect-facts-stale recovery=ignore");
                        return;
                    }
                    settled = true;
                    const cancel = effectWatchdogCancel;
                    effectWatchdogCancel = null;
                    try {
                        cancel?.();
                    } catch (error) {
                        void error;
                    }
                    onEffectFactsReply(nonce, gen, reply, samplePresentation);
                },
            );
        } catch (error) {
            void error;
            settled = true;
            effectWaiterOutstanding = false;
            effectWaiterGen = null;
            try {
                effectWatchdogCancel?.();
            } catch (discardError) {
                void discardError;
            }
            effectWatchdogCancel = null;
            // Synchronous transport throw: drop any retained snapshot (a
            // stale chord or style must never ride another capture) with one
            // follow-up capture only when something was known, then stand
            // down to the single host-deadline recovery chain: no hot loop
            // on a synchronously throwing transport.
            if (effectSnapshot !== null) {
                setEffectSnapshot(null);
                state.invalidate();
                scheduleDispatch();
            }
            log("omnitiler:world:effect-facts-transport recovery=host-deadline-unknown");
            scheduleEffectRecovery();
        }
    }
    // Gesture-facts transport: the explicit override first, else the
    // production default wrapper around the global callDBus (same
    // service/path/iface/method plus one JSON payload string shape as every
    // other route). Null when neither exists: the lane stays unknown and
    // nothing is armed, so offline doubles without a gesture service
    // observe zero lane impact.
    const resolveGestureCallDbus = (): ((
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void) | null => {
        if (overrides.gestureCallDbus !== undefined) {
            return overrides.gestureCallDbus;
        }
        try {
            if (typeof callDBus !== "function") {
                return null;
            }
            const native = callDBus;
            return (service, path, iface, method, payload, callback) => {
                try {
                    (native as (...a: ReadonlyArray<unknown>) => void)(
                        service, path, iface, method, payload, callback,
                    );
                } catch (error) {
                    void error;
                }
            };
        } catch (error) {
            void error;
            return null;
        }
    };

    // Single held gesture-facts waiter for the bound generation. Terminal
    // snapshots stay down (no re-arm) until the exact core settlement acks
    // them: a terminal completes every waiter immediately, so re-arming
    // would hot-loop the same unacked terminal. Open/idle snapshots re-arm
    // immediately; only changed snapshots invalidate. The 25 s host
    // watchdog drops a killed call to unknown (omit) and re-arms, so an
    // unavailable interval recovers without reset (mapping persists, the
    // broker owns it).
    const scheduleGestureRecovery = (): void => {
        if (stopped || gestureRetryCancel !== null) {
            return;
        }
        gestureRetryCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            gestureRetryCancel = null;
            if (stopped || gestureWaiterOutstanding || gestureTerminalPending !== null) {
                return;
            }
            if (state.boundGen === null || discoverOutstanding) {
                return;
            }
            armGestureWaiter();
        });
    };
    const onGestureFactsReply = (nonce: number, gen: string, reply: unknown): void => {
        if (stopped) {
            return;
        }
        if (nonce !== gestureWaiterNonce || gen !== gestureWaiterGen) {
            log("omnitiler:world:gesture-facts-stale recovery=ignore");
            return;
        }
        gestureWaiterOutstanding = false;
        gestureWaiterGen = null;
        if (gen !== state.boundGen) {
            log("omnitiler:world:gesture-facts-stale recovery=ignore");
            return;
        }
        const parsed = parseNativeGesture(reply);
        if (parsed === null) {
            const hadGestureFacts = gestureSnapshot !== null;
            if (hadGestureFacts) {
                log("omnitiler:world:gesture-facts-malformed recovery=host-deadline-unknown");
            }
            gestureSnapshot = null;
            if (hadGestureFacts) {
                state.invalidate();
                scheduleDispatch();
            }
            scheduleGestureRecovery();
            return;
        }
        if (!parsed.available) {
            // Terminal bookkeeping clears unconditionally; publish only a
            // known->unknown (or pending-terminal->unknown) transition.
            const hadGestureFacts = gestureSnapshot !== null || gestureTerminalPending !== null;
            gestureSnapshot = null;
            gestureTerminalPending = null;
            clearTerminalCaptureRetry();
            if (hadGestureFacts) {
                log("omnitiler:world:gesture-facts-unavailable recovery=host-deadline-unknown");
                state.invalidate();
                scheduleDispatch();
            }
            scheduleGestureRecovery();
            return;
        }
        if (parsed.superseded) {
            log("omnitiler:world:gesture-facts-superseded recovery=host-deadline");
            scheduleGestureRecovery();
            return;
        }
        // Every gesture update advances the watermark and dispatches a
        // capture with the fresh cursor so the core owns the next preview.
        // No entry-side motion classification: the native witness
        // distinguishes motion from structure (the facts lane carries each
        // bump), and a superseded in-flight reply may still drive a
        // preview read while the native per-surface gates decide.
        gestureSnapshot = parsed;
        const terminal = parsed.phase === "released" || parsed.phase === "cancelled";
        if (terminal) {
            gestureTerminalPending = { instance: parsed.instance, serial: parsed.serial, win: parsed.win };
            // Terminals always dispatch (even with changed:0): the waiter
            // never holds past an unacked terminal, so no hot loop is
            // possible and no terminal is ever lost to a quiet flag. The
            // exact pending ack is never abandoned while core-settled: fast
            // retries yield to the host-deadline cadence instead.
            log(`omnitiler:world:gesture-facts-terminal phase=${parsed.phase} serial=${parsed.serial} cursor=${parsed.cursor === null ? "-" : `${parsed.cursor[0]},${parsed.cursor[1]}`}`);
            state.invalidate();
            scheduleDispatch();
            return;
        }
        gestureTerminalPending = null;
        armGestureWaiter();
        if (parsed.changed) {
            // Per-motion changed lines would flood the log on every
            // pointer move: log only identity/phase transitions (open,
            // phase change, new serial), never pure cursor progress. The
            // generation prefix keeps rotations diagnosable.
            const gestureChangeKey =
                `${state.boundGen ?? ""}\u0000${parsed.instance}\u0000${parsed.serial}\u0000${parsed.phase}`;
            if (gestureChangeKey !== lastGestureChangedLog) {
                lastGestureChangedLog = gestureChangeKey;
                log(`omnitiler:world:gesture-facts-changed phase=${parsed.phase} serial=${parsed.serial}`);
            }
            state.invalidate();
            scheduleDispatch();
        }
    };

    function armGestureWaiter(): void {
        if (stopped || gestureWaiterOutstanding) {
            return;
        }
        if (gestureTerminalPending !== null) {
            return;
        }
        if (state.boundGen === null || discoverOutstanding) {
            return;
        }
        const gestureCall = resolveGestureCallDbus();
        if (gestureCall === null) {
            return;
        }
        const gen = state.boundGen;
        gestureWaiterNonce += 1;
        const nonce = gestureWaiterNonce;
        gestureWaiterGen = gen;
        gestureWaiterOutstanding = true;
        const request = gestureWaitRequest(
            gestureSnapshot?.instance ?? "",
            gestureSnapshot === null || gestureSnapshot.phase === "idle" ? "0" : gestureSnapshot.serial,
            gestureSnapshot?.revision ?? "0",
            GESTURE_LEASE_MS,
        );
        let settled = false;
        gestureWatchdogCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            if (settled || stopped || nonce !== gestureWaiterNonce) {
                return;
            }
            settled = true;
            gestureWaiterOutstanding = false;
            gestureWaiterGen = null;
            gestureWatchdogCancel = null;
            // Content-gated unknown transition: the snapshot clear is
            // mandatory but the follow-up capture publishes only a
            // known->unknown transition. An already-unknown watchdog
            // re-arms silently for enabled-later recovery.
            const hadGestureFacts = gestureSnapshot !== null;
            if (hadGestureFacts) {
                log("omnitiler:world:gesture-facts-host-timeout recovery=rearm-unknown");
            }
            gestureSnapshot = null;
            if (hadGestureFacts) {
                state.invalidate();
                scheduleDispatch();
            }
            armGestureWaiter();
        });
        try {
            (gestureCall as NonNullable<WorldEntryOverrides["gestureCallDbus"]>)(
                GESTURE_SERVICE, GESTURE_OBJECT, GESTURE_INTERFACE,
                GESTURE_WAIT_METHOD, request, (reply: unknown) => {
                    if (settled) {
                        return;
                    }
                    if (nonce !== gestureWaiterNonce || gen !== gestureWaiterGen) {
                        settled = true;
                        log("omnitiler:world:gesture-facts-stale recovery=ignore");
                        return;
                    }
                    settled = true;
                    const cancel = gestureWatchdogCancel;
                    gestureWatchdogCancel = null;
                    try {
                        cancel?.();
                    } catch (error) {
                        void error;
                    }
                    onGestureFactsReply(nonce, gen, reply);
                },
            );
        } catch (error) {
            void error;
            settled = true;
            gestureWaiterOutstanding = false;
            gestureWaiterGen = null;
            try {
                gestureWatchdogCancel?.();
            } catch (discardError) {
                void discardError;
            }
            gestureWatchdogCancel = null;
            if (gestureSnapshot !== null) {
                gestureSnapshot = null;
                state.invalidate();
                scheduleDispatch();
            }
            log("omnitiler:world:gesture-facts-transport recovery=host-deadline-unknown");
            scheduleGestureRecovery();
        }
    }
    // Fast attempts exhausted with no native answer: the native FIFO head
    // still blocks future gestures, so the exact pending ack persists and
    // retries at the existing 25 s host-deadline cadence until the native
    // side retires it. No hot loop, no new capture, no new core terminal.
    const scheduleGestureAckHostRetry = (): void => {
        const ack = gestureAckPending;
        if (ack === null || stopped) {
            return;
        }
        if (state.boundGen === null || state.boundGen !== ack.gen) {
            return;
        }
        log("omnitiler:world:gesture-ack-exhausted recovery=host-deadline-retry");
        cancelGestureAckTimer();
        gestureAckTimeoutCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            gestureAckTimeoutCancel = null;
            const live = gestureAckPending;
            if (live === null || stopped) {
                return;
            }
            if (state.boundGen === null || state.boundGen !== live.gen) {
                return;
            }
            // Host-cadence retry keeps the exact pending identity: attempts
            // stay past the fast bound so every later failure returns here.
            sendGestureAck();
        });
    };
    const onGestureAckTimeout = (nonce: number): void => {
        const ack = gestureAckPending;
        if (ack === null || stopped || nonce !== ack.nonce) {
            return;
        }
        if (state.boundGen === null || state.boundGen !== ack.gen) {
            return;
        }
        log("omnitiler:world:gesture-ack-timeout recovery=retry-bounded");
        ack.attempts += 1;
        if (ack.attempts > GESTURE_ACK_MAX_ATTEMPTS) {
            scheduleGestureAckHostRetry();
            return;
        }
        sendGestureAck();
    };
    // One failed ack attempt (timeout or synchronous throw): retry the
    // exact identity on the fast cadence while attempts remain, then retain
    // the exact pending ack and retry at the host-deadline cadence (never
    // abandoned while core-settled, never a hot loop).
    const noteGestureAckFailed = (): void => {
        const ack = gestureAckPending;
        if (ack === null || stopped) {
            return;
        }
        if (state.boundGen === null || state.boundGen !== ack.gen) {
            return;
        }
        ack.attempts += 1;
        if (ack.attempts > GESTURE_ACK_MAX_ATTEMPTS) {
            scheduleGestureAckHostRetry();
            return;
        }
        cancelGestureAckTimer();
        gestureAckTimeoutCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            gestureAckTimeoutCancel = null;
            onGestureAckTimeout(ack.nonce);
        });
    };
    // Terminal ack reply: adopt the returned next snapshot regardless of
    // the changed flag (the native ack return always carries changed:0
    // even when exposing the next terminal/open/idle) and never lose a
    // native terminal to a quiet flag.
    const onGestureAckReply = (nonce: number, reply: unknown): void => {
        if (stopped) {
            return;
        }
        const ack = gestureAckPending;
        if (ack === null || nonce !== ack.nonce) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, "fenced", "stale-nonce", ack, null);
            }
            log("omnitiler:world:gesture-ack-stale recovery=ignore");
            return;
        }
        if (state.boundGen === null || state.boundGen !== ack.gen) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, "fenced", "stale-gen", ack, null);
            }
            log("omnitiler:world:gesture-ack-stale recovery=ignore");
            return;
        }
        clearGestureAck();
        const parsed = parseNativeGesture(reply);
        if (parsed === null) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, "unproven", "malformed", ack, null);
            }
            log("omnitiler:world:gesture-ack-malformed recovery=host-deadline-unknown");
            gestureSnapshot = null;
            gestureTerminalPending = null;
            state.invalidate();
            scheduleDispatch();
            scheduleGestureRecovery();
            return;
        }
        if (!parsed.available) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, "unproven", "unavailable", ack, parsed);
            }
            log("omnitiler:world:gesture-ack-unavailable recovery=host-deadline-unknown");
            gestureSnapshot = null;
            gestureTerminalPending = null;
            state.invalidate();
            scheduleDispatch();
            scheduleGestureRecovery();
            return;
        }
        if (parsed.superseded) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, "unproven", "superseded", ack, parsed);
            }
            log("omnitiler:world:gesture-ack-superseded recovery=host-deadline");
            gestureTerminalPending = null;
            scheduleGestureRecovery();
            return;
        }
        gestureSnapshot = parsed;
        gestureTerminalPending = null;
        const terminal = parsed.phase === "released" || parsed.phase === "cancelled";
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            let status: "unproven" | "retired" = "retired";
            let reason: string = parsed.phase;
            if (parsed.instance !== ack.instance) {
                status = "unproven";
                reason = "rotated-instance";
            } else if (parsed.phase === "idle") {
                status = "retired";
                reason = "idle";
            } else {
                const cmp = compareU64(parsed.serial, ack.serial);
                if (cmp === 0) {
                    status = "unproven";
                    reason = "same-head";
                } else if (cmp < 0) {
                    status = "unproven";
                    reason = "older-head";
                } else {
                    status = "retired";
                    reason = terminal ? "next-terminal" : parsed.phase;
                }
            }
            worldTraceProbes.get(state)?.noteGestureAckResponse(nonce, status, reason, ack, parsed);
        }
        if (terminal) {
            gestureTerminalPending = { instance: parsed.instance, serial: parsed.serial, win: parsed.win };
            log(`omnitiler:world:gesture-ack-terminal phase=${parsed.phase} serial=${parsed.serial}`);
            state.invalidate();
            scheduleDispatch();
            return;
        }
        armGestureWaiter();
        log(`omnitiler:world:gesture-ack-next phase=${parsed.phase} serial=${parsed.serial}`);
        state.invalidate();
        scheduleDispatch();
    };

    // Exact pending ack plumbing: one outstanding ack, generation- plus
    // nonce-fenced. Retries are idempotent (the native side retires the
    // head terminal on exact {instance, serial} match only; a mismatch is a
    // no-op returning the current snapshot), so a retried ack can never
    // double-retire.
    function sendGestureAck(): void {
        const ack = gestureAckPending;
        if (ack === null || stopped) {
            return;
        }
        if (state.boundGen === null || state.boundGen !== ack.gen) {
            return;
        }
        // Every send owns a fresh nonce: a superseded attempt's late
        // callback can never adopt beside the live attempt.
        gestureAckNonce += 1;
        ack.nonce = gestureAckNonce;
        const nonce = ack.nonce;
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteGestureAckSend(ack, nonce);
        }
        const gestureCall = resolveGestureCallDbus();
        if (gestureCall === null) {
            noteGestureAckFailed();
            return;
        }
        cancelGestureAckTimer();
        gestureAckTimeoutCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            gestureAckTimeoutCancel = null;
            onGestureAckTimeout(nonce);
        });
        try {
            gestureCall(
                GESTURE_SERVICE, GESTURE_OBJECT, GESTURE_INTERFACE,
                GESTURE_ACK_METHOD, gestureAckRequest(ack.instance, ack.serial), (reply: unknown) => {
                    onGestureAckReply(nonce, reply);
                },
            );
        } catch (error) {
            void error;
            // Synchronous transport throw counts as a failed attempt (never
            // a silent wedge): retry on the timeout cadence while attempts
            // remain, else abandon as unknown.
            cancelGestureAckTimer();
            noteGestureAckFailed();
        }
    }
    // Exact-identity + response-binding match between the core-retained
    // gesture terminal plus broker-pinned terminal association and the
    // CURRENT pending native FIFO head (never flight.gesture or current
    // capture ingress gestureAssoc). Enforces current generation, producer
    // adapter, response source/req, and response nativeInvalid against the
    // flight's original envelope bindings.
    const matchingPendingGestureTerminal = (
        parsed: WorldReply,
        flight: CaptureFlight,
    ): { instance: string; serial: string; win: string; coreId: string } | null => {
        if (state.boundGen === null || parsed.gen !== state.boundGen) {
            return null;
        }
        if (parsed.adapter !== state.adapter) {
            return null;
        }
        if (parsed.req !== flight.source || parsed.source !== flight.source) {
            return null;
        }
        if (parsed.nativeInvalid !== flight.watermark) {
            return null;
        }
        const pending = gestureTerminalPending;
        const settled = parsed.gestureSettled;
        const settledAssoc = parsed.gestureSettledAssoc;
        if (
            pending === null ||
            settled === null || settled === undefined ||
            settledAssoc === null || settledAssoc === undefined
        ) {
            return null;
        }
        if (typeof settled.id !== "string" || settled.id === "" || settled.id !== settledAssoc.coreId) {
            return null;
        }
        if (settledAssoc.instance !== pending.instance || settledAssoc.serial !== pending.serial) {
            return null;
        }
        return {
            instance: pending.instance,
            serial: pending.serial,
            win: pending.win,
            coreId: settledAssoc.coreId,
        };
    };

    // Exact-identity ack after the core incorporated the terminal: matches
    // the retained gesture terminal and its broker-pinned association against
    // the current pending native FIFO head and flight bindings. Duplicate
    // redelivery and late callbacks remain inert/exact-identity.
    const ackGestureTerminal = (
        parsed: WorldReply,
        flight: CaptureFlight,
    ): void => {
        if (stopped) {
            return;
        }
        const matched = matchingPendingGestureTerminal(parsed, flight);
        if (matched === null || gestureAckPending !== null) {
            return;
        }
        const gen = state.boundGen;
        if (gen === null) {
            return;
        }
        gestureAckNonce += 1;
        const nonce = gestureAckNonce;
        gestureAckPending = { instance: matched.instance, serial: matched.serial, gen, nonce, attempts: 1 };
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteGestureAckArmed(gestureAckPending, parsed, matched);
        }
        log(`omnitiler:world:gesture-ack id=${token(matched.coreId)} serial=${matched.serial}`);
        sendGestureAck();
    };

    // Whether the exact settlement for this terminal identity is still
    // owed: the terminal is pending and no ack for it is already underway.
    // An armed ack retires the native FIFO exactly once on identity match,
    // so the capture-lane obligation is discharged while it is in flight.
    const isTerminalSettlementOwedFor = (
        gesture: { instance: string; serial: string } | null,
    ): boolean => {
        if (gesture === null) {
            return false;
        }
        const pending = gestureTerminalPending;
        if (
            pending === null ||
            pending.instance !== gesture.instance ||
            pending.serial !== gesture.serial
        ) {
            return false;
        }
        const ack = gestureAckPending;
        if (ack !== null && ack.instance === pending.instance && ack.serial === pending.serial) {
            return false;
        }
        return true;
    };
    const isTerminalCaptureOwed = (flight: CaptureFlight): boolean =>
        isTerminalSettlementOwedFor(flight.gesture);

    // Ack-only settlement discharge, split from snapshot freshness: proves
    // the core's bound response settles THIS pending terminal (current
    // generation, producer adapter, response source/nativeInvalid
    // equal the flight's original envelope bindings, settled id equals the
    // bound association core id, association native pair equals the
    // pending terminal) and arms the exact native ack. Applies no
    // setters, consumes no desires, paints nothing: stale snapshots,
    // superseded watermarks, and stale revisions may still discharge the
    // terminal while their observations stay unapplied. Returns true when
    // the settlement is proven (ack armed or already underway).
    const tryDischargeTerminalSettlement = (parsed: WorldReply, flight: CaptureFlight): boolean => {
        if (stopped) {
            return false;
        }
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteGestureSettlementDecision(
                "discharge", parsed, flight, gestureTerminalPending, gestureAckPending, state.boundGen, state.adapter,
            );
        }
        const matched = matchingPendingGestureTerminal(parsed, flight);
        if (matched === null) {
            return false;
        }
        const ack = gestureAckPending;
        if (ack !== null) {
            return ack.instance === matched.instance && ack.serial === matched.serial;
        }
        ackGestureTerminal(parsed, flight);
        const armed = gestureAckPending;
        return armed !== null && armed.instance === matched.instance && armed.serial === matched.serial;
    };

    // Terminal drop diagnostic: `drop-settled` per proven settlement,
    // `drop-observed` on the next two accepted captures (diagnostic
    // coverage of the two report boundaries, not a settling guarantee).
    // Native-window keyed; core numeric ids never match native windows.
    const logDropDiagnostics = (parsed: WorldReply, fresh: WorldObservation, flight: CaptureFlight): void => {
        const findWin = (win: string): { rect: { x: number; y: number; w: number; h: number }; out: string; ws: string } | null => {
            for (const domain of fresh.domains) {
                for (const w of domain.windows) {
                    if (w.win === win) {
                        return { rect: w.rect, out: w.out, ws: w.ws };
                    }
                }
            }
            return null;
        };
        const pending = dropFollowup;
        if (pending !== null) {
            pending.remaining -= 1;
            if (pending.remaining <= 0) {
                dropFollowup = null;
            }
            const seen = findWin(pending.win);
            // Reply authority for the tracked window beside the fresh
            // pre-apply frame. rev/obs name the reply; the fresh frame is
            // a newer read, not proof it was the staged frame behind a
            // hold. Reported authority only, never a client-commit claim.
            const row = parsed.windows.find((r) => r.win === pending.win) ?? null;
            const transfer = parsed.transfers.find((t) => t.kind === "window" && t.win === pending.win) ?? null;
            log(`omnitiler:world:drop-observed ${JSON.stringify({ serial: pending.serial, instance: pending.instance, win: pending.win, rev: parsed.rev, obs: parsed.obs, desired: row?.alloc ?? null, desiredFrame: row?.frame ?? null, frame_auth: row?.frame_auth ?? null, frame_hold: row?.frame_hold ?? null, member_auth: row?.member_auth ?? null, member_hold: row?.member_hold ?? null, transfer, frame: seen === null ? null : seen.rect, at: seen === null ? null : { out: seen.out, ws: seen.ws } })}`);
        }
        const matched = matchingPendingGestureTerminal(parsed, flight);
        if (matched === null || matched.win === "") {
            return;
        }
        const settled = parsed.gestureSettled!;
        // Destination desired allocation and frame from the accepted reply
        // row, keyed by the native gesture window.
        let dest: { out: string; ws: string } | null = null;
        let desired: readonly [number, number, number, number] | null = null;
        let desiredFrame: readonly [number, number, number, number] | null = null;
        for (const row of parsed.windows) {
            if (row.win === matched.win) {
                dest = { out: row.out, ws: row.ws };
                desired = row.alloc;
                desiredFrame = row.frame;
                break;
            }
        }
        // Pre-actuation observed frame from the fresh capture (taken before
        // apply), keyed the same way.
        const seen = findWin(matched.win);
        // Destination work area when cheap.
        let work: { x: number; y: number; w: number; h: number } | null = null;
        if (dest !== null) {
            for (const screen of fresh.screens) {
                if (screen.out === dest.out) {
                    work = screen.work;
                    break;
                }
            }
        }
        log(`omnitiler:world:drop-settled ${JSON.stringify({
            rev: parsed.rev, serial: matched.serial, instance: matched.instance, win: matched.win,
            settled: settled.id, committed: settled.committed,
            dest, desired, desiredFrame,
            observedPre: seen === null ? null : seen.rect,
            observedAt: seen === null ? null : { out: seen.out, ws: seen.ws },
            work,
        })}`);
        dropFollowup = { serial: matched.serial, instance: matched.instance, win: matched.win, remaining: 2 };
    };

    // Serial desired-versus-durable reconciler: at most one WriteFloatIntent
    // flies at a time. Every accepted reply replaces the latest desired
    // target; equality with verified durable storage means zero disk
    // writes and the current fresh whole reply applies immediately. While
    // unequal, the whole reply holds and one covering write runs; its
    // completion records the captured sent snapshot, then compares the
    // latest target. Success with a newer desired target serializes then
    // converges latest without resuming the old reply; failure never
    // auto-retries and never applies, waiting for the next accepted reply.
    // Obsolete and old-generation replies grant nothing.
    let intentWriteBusy = false;
    // A wake owed a capture drains at flight end: every sendCapture tail
    // calls this after its existing recovery. It fires only when no
    // flight owns the wire anymore; sendCapture consumes the flag on start
    // (exactly one follow-up capture per owed wake, never a retry storm).
    const wakeFollowup = (): void => {
        if (!stopped && state.inFlight === null && (wakePendingCapture || readyCrossing() !== undefined)) {
            wakePendingCapture = false;
            scheduleDispatch();
        }
    };

    // Freshness gate for the dependent native write: revalidate the exact
    // accepted reply still owns the current generation, settings, revision,
    // and native watermark. False drops the apply with the same catchup
    // recovery the accept path uses; true runs it.
    const gateIntentApply = (next: IntentPendingApply): boolean => {
        if (stopped) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "stopped");
            }
            return false;
        }
        if (state.boundGen === null || next.gen !== state.boundGen) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "generation-mismatch");
            }
            log("omnitiler:world:stale reason=intent-gate-generation recovery=catchup");
            if (pendingInline.length > 0) {
                scheduleDrain();
            } else if (state.dirty) {
                scheduleDispatch();
            }
            wakeFollowup();
            return false;
        }
        if (settingsAcceptedGen !== state.boundGen) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "settings-gen-mismatch");
            }
            scheduleDispatch();
            wakeFollowup();
            return false;
        }
        if (pendingSettings !== null && pendingSettings.gen === state.boundGen) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "settings-pending");
            }
            scheduleDispatch();
            wakeFollowup();
            return false;
        }
        if (next.settingsRev !== settingsAcceptedRev) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "settings-rev-mismatch");
            }
            scheduleDispatch();
            wakeFollowup();
            return false;
        }
        if (compareU64(next.rev, state.lastAcceptedRev) < 0) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "superseded-rev");
            }
            log("omnitiler:world:stale reason=superseded-during-persist recovery=catchup");
            try {
                presentationSubscriber.notifyInvalidated();
            } catch (error) {
                void error;
            }
            if (pendingInline.length > 0) {
                scheduleDrain();
            } else if (state.dirty) {
                scheduleDispatch();
            }
            wakeFollowup();
            return false;
        }
        if (state.currentInvalid !== next.watermark) {
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteIntentGateSkipped(next, "superseded-watermark");
            }
            log("omnitiler:world:stale reason=superseded-during-persist recovery=catchup");
            try {
                presentationSubscriber.notifyInvalidated();
            } catch (error) {
                void error;
            }
            if (pendingInline.length > 0) {
                scheduleDrain();
            } else if (state.dirty) {
                scheduleDispatch();
            }
            wakeFollowup();
            return false;
        }
        return true;
    };
    // A held sealed cut may be resent only after a new complete observation
    // proves this exact subject/selector roster; any accepted capture that
    // advanced the broker floor voids the frozen cut under that rule.
    const sealSubject = (observation: WorldObservation): string | null => {
        if (observation.localInvalidWatermark === null || !observation.complete || !observation.foregroundKnown ||
            observation.topology.some((view) => !view.complete)) return null;
        return JSON.stringify([
            observation.focusedGlobal, observation.actionForeground, observation.mode, observation.hostOwned,
            observation.topology.map(({ out, order, current }) => [out, order, current]),
            observation.windowFacts.map((win) => [win.win, win.out, win.desktops, win.minimized, win.hidden,
                win.onAllDesktops, win.wantsInput, win.managed, win.deleted, win.normalWindow, win.transient,
                win.transientFor, win.dialog, win.modal, win.fullScreen, win.maximizeMode]),
        ]);
    };
    // Prove the press-time subject/selector cut still matches a fresh
    // complete observation before a fresh send at the current fence. Any
    // accepted capture that advanced the broker's native watermark floor
    // voids the frozen cut's original binding.
    const proveSealContinuity = (seal: Seal): boolean => {
        if (seal.subject === null || !subjectSignalsCovered || seal.prefix.interrupted || subjectGuard !== seal.guard ||
            state.focusChanges.mark() !== seal.prefix.through) return false;
        const originalGen = state.boundGen;
        ownScopeDepth += 1; // Hold every file/send while proof getters can reenter.
        try {
            const fresh = capture();
            return fresh !== null && state.boundGen === originalGen &&
                subjectGuard === seal.guard && state.focusChanges.mark() === seal.prefix.through &&
                sealSubject(fresh) === seal.subject;
        } finally {
            ownScopeDepth -= 1;
        }
    };
    const dropSealIntents = (seal: Seal, reason: string): void => {
        let count = 0;
        for (let index = pendingInline.length - 1; index >= 0; index -= 1) {
            if (pendingInline[index]?.seal === seal) {
                pendingInline.splice(index, 1);
                count += 1;
            }
        }
        if (count > 0) log(`omnitiler:world:inline-dropped reason=${reason} seal=${seal.foreground} count=${count}`);
    };
    // A sealed cut the broker provably never admitted drops alone, never
    // rotating the generation. Every later held seal's frozen cut was formed
    // behind the dropped one, so it owes a fresh subject proof before send.
    const oweHeldSealProofs = (): void => {
        for (const entry of pendingInline) {
            if (entry.seal !== undefined) entry.seal.proofOwed = true;
        }
    };
    const dropSealAlone = (seal: Seal, reason: string): void => {
        dropSealIntents(seal, reason);
        oweHeldSealProofs();
        if (pendingInline.length > 0) scheduleDrain();
    };
    const resolveDrainUnapplied = (drain: DrainState, reason: string): void => {
        if (queueFullDrain !== drain) return;
        queueFullDrain = null;
        cancelScheduledDrain();
        if (drain.flightSource !== null) flightBatches.delete(drain.flightSource);
        drain.flightSource = null;
        if (stopped) return;
        if (drain.seal !== null) {
            // The refused press cut was never admitted: queue-full refused
            // the whole capture and this drain never applied it. The held
            // cut drops alone; later cuts owe a fresh proof before send.
            log(`omnitiler:world:inline-drain-unapplied reason=${reason} recovery=seal-drop`);
            dropSealAlone(drain.seal, `drain-unapplied-${reason}`);
            return;
        }
        for (const intent of drain.intents) intent.sent = false;
        log(`omnitiler:world:inline-drain-unapplied reason=${reason} recovery=fresh-capture intents=${drain.intents.length}`);
        state.dirty = true;
        if (pendingInline.length > 0) scheduleDrain();
    };
    const resolveDrainApplied = (drain: DrainState): void => {
        if (queueFullDrain !== drain) return;
        queueFullDrain = null;
        cancelScheduledDrain();
        if (drain.flightSource !== null) flightBatches.delete(drain.flightSource);
        drain.flightSource = null;
        const seals: Seal[] = [];
        for (const entry of pendingInline) {
            if (entry.seal !== undefined && !seals.includes(entry.seal)) seals.push(entry.seal);
        }
        for (const seal of seals) {
            if (!proveSealContinuity(seal)) {
                if (seal === drain.seal) {
                    // The refused press cut can no longer be proven, but the
                    // broker definitively refused its capture: drop it alone
                    // and keep checking every later held cut.
                    log(`omnitiler:world:inline-drain-unproven seal=${seal.foreground} recovery=seal-drop`);
                    dropSealAlone(seal, "drain-unproven");
                    continue;
                }
                // A later unsent seal's own cut is unproven; drop only it.
                dropSealAlone(seal, "drain-tail-unproven");
                continue;
            }
            seal.proofOwed = true;
            log(`omnitiler:world:inline-drain-applied seal=${seal.foreground} proof=first-subject-unchanged`);
        }
        if (drain.seal !== null) drain.seal.fullDrained = true;
        for (const intent of drain.intents) {
            intent.fullDrained = true;
            intent.sent = false;
        }
        state.dirty = true;
        if (pendingInline.length > 0) scheduleDrain();
    };

    // A drain resolution must survive exactly as long as the held apply it
    // anchored; replacing or dropping that apply abandons the drain first.
    const holdIntentApply = (next: IntentPendingApply | null): void => {
        const held = intentPendingApply;
        if (held !== null && held.drain !== null && (next === null || next.drain !== held.drain)) {
            resolveDrainUnapplied(held.drain, "intent-hold-replaced");
        }
        intentPendingApply = next;
    };
    const resumeIntentApply = (): void => {
        const next = intentPendingApply;
        if (next === null) return;
        // Move the hold to the apply path. This is not an abandonment:
        // the drain remains owned until apply or the freshness gate resolves.
        intentPendingApply = null;
        if (gateIntentApply(next)) next.run();
        else if (next.drain !== null) resolveDrainUnapplied(next.drain, "intent-gate");
    };
    const startIntentWrite = (): void => {
        if (intentWriteBusy || stopped) {
            if (stopped) {
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    worldTraceProbes.get(state)?.noteIntentCleared(intentPendingApply, "intent-hold", "stopped");
                }
                holdIntentApply(null);
            }
            return;
        }
        if (!intentStore.needsWrite()) {
            return;
        }
        intentWriteBusy = true;
        intentStore.persist((ok) => {
            intentWriteBusy = false;
            if (stopped) {
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    worldTraceProbes.get(state)?.noteIntentCleared(intentPendingApply, "intent-hold", "stopped");
                }
                holdIntentApply(null);
                return;
            }
            if (!ok) {
                // Failed persistence never authorizes dependent native
                // writes: report once, keep the desired target, drop the
                // held reply, and let the next accepted reply drive the
                // covering write. No auto-retry, no old-reply resume.
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    worldTraceProbes.get(state)?.noteIntentCleared(intentPendingApply, "intent-persist", "intent-write-failed");
                }
                log("omnitiler:world:intent-write-failed recovery=on-next-accept");
                holdIntentApply(null);
                return;
            }
            if (intentStore.needsWrite()) {
                // Newer desired arrived mid-flight: serialize then converge
                // latest, keeping the newest held reply only.
                startIntentWrite();
                return;
            }
            resumeIntentApply();
        });
    };
    const currentScopeId = (): string => {
        const out = activeOutputName();
        if (out === null) {
            return "";
        }
        const obs = route.observeForCommand();
        const topo = obs?.topology.find((t) => t.out === out);
        const native = topo?.current ?? "";
        if (native === "") {
            return "";
        }
        // Stable core logical id for commands (v4 commands name logical
        // workspaces, never native desktop ids): resolve through the
        // converged core mapping only. Unmapped natives fail closed (never
        // an invented logical); outstanding local receipts prove nothing
        // until the core publishes the bind.
        try {
            const key = bindingKey(out, native);
            const bound = logicalOfNative.get(key);
            if (bound !== undefined && bound.logical !== "") {
                return bound.logical;
            }
        } catch (error) {
            void error;
        }
        return "";
    };
    // Planner-owned tiling snapshot (D2): the last ready reply's tiling mode
    // for the current scope plus the live saved default. No TS policy:
    // without an accepted reply the scope reports the saved default as the
    // tiled seed.
    const getWorkspaceTilingSnapshot = (): { scope: string; tiled: boolean; defaultTiled: boolean } => {
        const scope = currentScopeId();
        const saved = settings.readDefaultTiled();
        if (scope === "") {
            return { scope: "", tiled: saved, defaultTiled: saved };
        }
        const out = activeOutputName();
        const last = state.lastReply;
        if (last !== null) {
            for (const ws of last.workspaces) {
                // One native binding may repeat per output: scope
                // the match to the active output, never a same-native row
                // from another output. Rows are keyed by stable core
                // logical id, never the native binding.
                if (ws.id === scope && (out === null || ws.out === out)) {
                    return { scope, tiled: ws.mode !== "floating", defaultTiled: saved };
                }
            }
            if (out !== null) {
                for (const o of last.outputs) {
                    if (o.out === out && (o.view === scope || o.view === "")) {
                        return { scope, tiled: o.mode !== "floating", defaultTiled: saved };
                    }
                }
            }
        }
        return { scope, tiled: saved, defaultTiled: saved };
    };

    // Bind outcomes already included in the accepted publication before
    // convergence, native actuation and drain scheduling.
    const postAcceptCapture = (
        parsed: WorldReply,
        flight: CaptureFlight,
        takeResults: Array<WorldReplyResult | null>,
        takePairs: ReadonlyArray<InlineSettlement>,
        drain: DrainState | null,
    ): void => {
                    // Single publication take for the apply lane: the first
                    // migrate-workspace result, else the first non-null, else
                    // null. Every requester settlement was already collected
                    // above; this only routes float convergence + apply.
                    let takeResult: WorldReplyResult | null = null;
                    for (const candidate of takeResults) {
                        if (candidate !== null && candidate.op === "migrate-workspace") {
                            takeResult = candidate;
                            break;
                        }
                    }
                    if (takeResult === null) {
                        for (const candidate of takeResults) {
                            if (candidate !== null) {
                                takeResult = candidate;
                                break;
                            }
                        }
                    }
                    const runApply = (): void => {
                    if (stopped || state.boundGen !== parsed.gen) {
                        if (drain !== null) resolveDrainUnapplied(drain, "runapply-generation");
                        return;
                    }
                    const nativePerOutput = boundNativePerOutput;
                    if (flight.subjectGuard !== null && flight.subjectGuard !== subjectGuard) {
                        state.dirty = true;
                        if (drain !== null) resolveDrainUnapplied(drain, "runapply-seal-moved");
                        if (pendingInline.length > 0) scheduleDrain(); else scheduleDispatch();
                        return;
                    }
                    // Startup native recovery: restore durable originals once
                    // per fresh accepted run (fenced inside; no-op when the
                    // store is degraded). After the opaque-intent persist
                    // gate, so no native write precedes durable intent.
                    try {
                        nativeRecovery.restorePending(nativeRecoveryHost);
                    } catch (error) {
                        void error;
                    }
                    // Proven bound association (broker-only): every accepted
                    // reply carrying one refreshes the read-only identity,
                    // open or terminal, so the NEXT package exposes the
                    // current native identity with its proven core id while
                    // open. Omitted lanes carry null and change nothing.
                    try {
                        const assoc = (parsed as unknown as {
                            gestureAssoc?: { instance?: unknown; serial?: unknown; coreId?: unknown } | null;
                        }).gestureAssoc ?? null;
                        if (
                            assoc !== null && assoc !== undefined &&
                            typeof assoc.instance === "string" &&
                            typeof assoc.serial === "string" &&
                            typeof assoc.coreId === "string" &&
                            state.boundGen !== null
                        ) {
                            gestureBoundAssoc = {
                                instance: assoc.instance,
                                serial: assoc.serial,
                                coreId: assoc.coreId,
                                gen: state.boundGen,
                            };
                        }
                    } catch (error) {
                        void error;
                    }
                    // Exact-identity gesture ack: routes through the same
                    // pending-FIFO-head check using the retained terminal
                    // and its broker-pinned association.
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteGestureSettlementDecision(
                            "in-apply", parsed, flight, gestureTerminalPending, gestureAckPending, state.boundGen, state.adapter,
                        );
                    }
                    try {
                        ackGestureTerminal(parsed, flight);
                    } catch (error) {
                        void error;
                    }
                    // Converge the adapter-owned binding snapshot from the
                    // accepted Planner mapping (Planner-owned, D2), then
                    // prune to the current native inventory so stale
                    // bindings never survive removals/disconnects. Keyed
                    // per (output, native): one native binding may repeat
                    // once per output with a distinct logical each.
                    for (const ws of parsed.workspaces) {
                        if (ws.bind !== "") {
                            logicalOfNative.set(bindingKey(ws.out, ws.bind), {
                                logical: ws.id !== "" ? ws.id : ws.bind,
                                out: ws.out,
                            });
                            // No adapter-owned pending table remains:
                            // executed creations retire apply-side when the
                            // core publishes the bind
                            // (incorporateCreationBindings); nothing is
                            // consumed here.
                        }
                    }
                    // Clear settled floats and record unfloat tile overrides
                    // before capture: otherwise stale floating/fitExcluded
                    // flags hold the tile frame until another native event.
                    // Float arrivals stay after capture because explicit
                    // placement needs the pre-command tile classification.
                    // Native overlay reads and safety gates stay unchanged.
                    // Explicit classification only: a floating row with
                    // untouched frame authority keeps intent; unclassified
                    // held/overlay/minimized rows never read as floats
                    // merely for missing allocation.
                    {
                        // Held/unreadable scopes never clear settled intent:
                        // only a positive tile proof for the same live
                        // native scope removes it (floating false with
                        // controlled frame AND membership authority and no
                        // hold), or an explicit successful unfloat below.
                        // Missing rows, held rows, untouched rows (the
                        // fullscreen-overlay tiled shape rides untouched),
                        // overlay lifetimes, minimized lifetimes, and
                        // cross-scope rows all retain.
                        const rowByWin = new Map<string, (typeof parsed.windows)[number]>();
                        for (const row of parsed.windows) {
                            if (!rowByWin.has(row.win)) {
                                rowByWin.set(row.win, row);
                            }
                        }
                        // Reply ws may be logical: resolve (out, ws) to the
                        // native scope through the reply workspace rows,
                        // then the adapter logical snapshot. Unbound rows
                        // resolve to nothing (fail closed); with no mapping
                        // the reply ws reads as the native id.
                        const replyNativeOf = (out: string, ws: string): string | null => {
                            for (const wsRow of parsed.workspaces) {
                                if (wsRow.out === out && wsRow.id === ws) {
                                    return wsRow.bind !== "" ? wsRow.bind : null;
                                }
                            }
                            for (const [key, value] of logicalOfNative) {
                                const split = key.indexOf("\u0000");
                                if (split >= 0 && key.slice(0, split) === out && value.logical === ws) {
                                    return key.slice(split + 1);
                                }
                            }
                            return ws;
                        };
                        for (const id of [...floatingIds]) {
                            const row = rowByWin.get(id);
                            if (row === undefined) {
                                continue;
                            }
                            if (row.floating !== false) {
                                continue;
                            }
                            if (row.frame_auth !== "controlled" || row.member_auth !== "controlled") {
                                continue;
                            }
                            if (row.frame_hold !== "" || row.member_hold !== "") {
                                continue;
                            }
                            // Live overlay/minimized lifetimes retain, as
                            // does any unreadable live read (fail closed).
                            let live: object | null = null;
                            try {
                                live = liveRefById(id);
                            } catch (error) {
                                void error;
                                live = null;
                            }
                            if (live === null) {
                                continue;
                            }
                            let safety: { minimized: boolean | null; fullscreen: boolean | null; maximized: boolean | null; sticky: boolean | null } | null = null;
                            try {
                                safety = applyHostBase.readLiveSafety(live);
                            } catch (error) {
                                void error;
                                safety = null;
                            }
                            if (
                                safety === null || safety.minimized !== false ||
                                safety.fullscreen !== false || safety.maximized !== false ||
                                safety.sticky !== false
                            ) {
                                continue;
                            }
                            let home: { out: string; ws: string } | null = null;
                            try {
                                home = applyHostBase.readLiveMembership(live);
                            } catch (error) {
                                void error;
                                home = null;
                            }
                            if (home === null) {
                                continue;
                            }
                            const nativeWs = replyNativeOf(row.out, row.ws);
                            if (nativeWs === null || nativeWs !== home.ws || row.out !== home.out) {
                                continue;
                            }
                            floatingIds.delete(id);
                        }
                        try {
                            for (const take of takeResults) {
                                if (
                                    take !== null && take.op === "toggle-float" &&
                                    take.rect === null && take.noSpace !== true
                                ) {
                                    tileIds.add(take.win);
                                    floatingIds.delete(take.win);
                                } else if (
                                    take !== null && take.op === "toggle-float" &&
                                    take.rect === null && take.noSpace === true
                                ) {
                                    // Explicit-tile no-space retry (D5): the
                                    // window stays floated, so no tile override
                                    // is recorded and nothing re-tiles.
                                    log(`omnitiler:world:toggle-float-no-space win=${token(take.win)}`);
                                }
                            }
                        } catch (error) {
                            void error;
                        }
                    }
                    let fresh = capture();
                    if (fresh === null) {
                        log("omnitiler:world:observe-invalid recovery=on-next-event");
                        if (drain !== null) resolveDrainUnapplied(drain, "apply-fresh-invalid");
                        return;
                    }
                    if (flight.subjectGuard !== null && (flight.subjectGuard !== subjectGuard ||
                        flight.watermark !== state.currentInvalid)) {
                        state.dirty = true;
                        if (drain !== null) resolveDrainUnapplied(drain, "apply-superseded");
                        if (pendingInline.length > 0) scheduleDrain(); else scheduleDispatch();
                        return;
                    }
                    // Fresh readback for startup recovery: actual later
                    // capture facts per exact slot (strict-newer gate inside
                    // drops pre-restoration facts). No fabricated evidence.
                    try {
                        const fences = {
                            generation: state.boundGen,
                            settingsRev,
                            acceptedRev: state.lastAcceptedRev,
                            watermark: state.currentInvalid,
                            clock: state.lastClock,
                            stopped,
                        };
                        for (const wf of fresh.windowFacts) {
                            const win = wf.win;
                            const mode = wf.maximizeMode;
                            if (Number.isInteger(mode) && mode >= 0 && mode <= 3) {
                                try {
                                    nativeRecovery.noteObservation(win, "maximize_mode", mode, fences);
                                } catch (error) {
                                    void error;
                                }
                            }
                            const fs = wf.fullScreen;
                            try {
                                nativeRecovery.noteObservation(win, "fullscreen", fs, fences);
                            } catch (error) {
                                void error;
                            }
                            const desks = wf.desktops;
                            try {
                                nativeRecovery.noteObservation(win, "desktops", [...desks], fences);
                            } catch (error) {
                                void error;
                            }
                            const above = wf.above;
                            const below = wf.below;
                            if (typeof above === "boolean" && typeof below === "boolean") {
                                try {
                                    nativeRecovery.noteObservation(win, "stacking", { above, below }, fences);
                                } catch (error) {
                                    void error;
                                }
                            } else if (wf.onAllDesktops && above === null && below === null) {
                                // Sticky readback rides desktops above; null
                                // stacking stays silent (never fabricated).
                            }
                        }
                    } catch (error) {
                        void error;
                    }
                    // Terminal drop diagnostic: pre-apply, so the observed
                    // frame and source homing are pre-actuation evidence.
                    logDropDiagnostics(parsed, fresh, flight);
                    // Born admission and the one-shot clear are core-owned
                    // (N6): the reply's automatic-clear state target rides the
                    // normal apply lane below with fresh pre/post proof.
                    // No adapter-side birth decision runs here.
                    {
                        const liveCells = new Set<string>();
                        for (const t of fresh.topology) {
                            for (const id of t.order) {
                                liveCells.add(bindingKey(t.out, id));
                            }
                        }
                        for (const key of [...logicalOfNative.keys()]) {
                            if (!liveCells.has(key)) {
                                logicalOfNative.delete(key);
                            }
                        }
                    }
                    // Add float arrivals after capture so explicit placement
                    // keeps its pre-command classification. Only rows the
                    // core explicitly classifies as ordinary floats
                    // (floating with untouched frame authority, user or
                    // capacity alike) converge intent; minimized lifetimes
                    // count as observed so their membership survives.
                    // Unclassified protected/held/overlay/minimized rows
                    // never relabel merely for missing allocation.
                    {
                        const obsWins = new Set<string>();
                        for (const domain of fresh.domains) {
                            for (const w of domain.windows) {
                                obsWins.add(w.win);
                            }
                        }
                        for (const m of fresh.minimized) {
                            obsWins.add(m.win);
                        }
                        for (const row of parsed.windows) {
                            if (row.floating === true && row.frame_auth === "untouched" && row.frame_hold === "" && obsWins.has(row.win)) {
                                floatingIds.add(row.win);
                            }
                        }
                        // Prune departed lifetimes only on authoritative
                        // complete inventory: any held/unreadable scope, an
                        // incomplete report, or an incomplete topology holds
                        // ALL intent (held omission never proves departure,
                        // so this over-retains departed ids on readable
                        // scopes rather than risk uncommanded loss).
                        // Positively acked closes are not excepted here:
                        // absence under hold cannot distinguish departure
                        // from omission, so they prune on the next complete
                        // inventory instead. Clean close/departure prunes
                        // when the same complete inventory omits the id.
                        const freshHeld = !fresh.complete ||
                            fresh.domains.some((d) => d.hold !== "" || !d.readable || !d.complete) ||
                            fresh.topology.some((t) => !t.complete);
                        // Native lifetime proof comes from the FULL UNSCOPED
                        // native UUID roster (exact normalized ids, unique):
                        // the scoped observation intentionally excludes
                        // foreign/unreadable-class windows without holding,
                        // so its absence never proves a lifetime ended. No
                        // class read feeds this proof: a present UUID
                        // retains regardless of class. An unreadable, null,
                        // duplicate, or malformed full roster over-retains
                        // with no native cleanup that round. A proven-gone
                        // UUID (absent a complete fresh plus a complete
                        // full roster) prunes; the same generation never
                        // reuses a UUID.
                        let fullLive: Set<string> | null = null;
                        try {
                            const roster = nativeStateBase.roster();
                            if (roster !== null) {
                                const seen = new Set<string>();
                                let valid = true;
                                for (const entry of roster) {
                                    const id = entry.id;
                                    if (typeof id !== "string" || id.length === 0 || seen.has(id)) {
                                        valid = false;
                                        break;
                                    }
                                    seen.add(id);
                                }
                                if (valid) {
                                    fullLive = seen;
                                }
                            }
                        } catch (error) {
                            void error;
                            fullLive = null;
                        }
                        if (!freshHeld) {
                            for (const id of [...floatingIds]) {
                                if (!obsWins.has(id)) {
                                    floatingIds.delete(id);
                                }
                            }
                            // Fixed-window tile overrides persist locally: they
                            // are disjoint from floats and pruned only when the
                            // lifetime leaves the inventory.
                            for (const id of [...tileIds]) {
                                if (!obsWins.has(id)) {
                                    tileIds.delete(id);
                                }
                            }
                            // Native lane prune on proven-ended lifetimes
                            // only: complete scoped fresh plus a complete
                            // full unscoped roster absent the id. Scoped
                            // absence alone (foreign/out-of-scope) never
                            // prunes; held/incomplete or an invalid full
                            // roster over-retains.
                            if (fullLive !== null) {
                                try {
                                    nativeRecovery.prune(fullLive);
                                } catch (error) {
                                    void error;
                                }
                                try {
                                    nativeExecutor.prune(fullLive);
                                } catch (error) {
                                    void error;
                                }
                                let runtimeCleared = false;
                                for (const id of [...nativePreimageStore.snapshot().map((r) => r.win)]) {
                                    if (!fullLive.has(id)) {
                                        try {
                                            if (nativePreimageStore.clear(id)) {
                                                runtimeCleared = true;
                                            }
                                        } catch (error) {
                                            void error;
                                        }
                                    }
                                }
                                // Persist the proven-ended runtime removal
                                // once with housekeeping: no retry, no blind
                                // native writes. The recovery prune above
                                // already queues its own flush for startup
                                // records; this covers runtime-armed slots
                                // it never owned.
                                if (runtimeCleared) {
                                    try {
                                        nativePreimageStore.flush([]);
                                    } catch (error) {
                                        void error;
                                    }
                                }
                            }
                        }
                    }
                    // Withdraw re-float tile overrides after capture, keeping
                    // fixed-size clients tile-classified for explicit float
                    // placement. Observation input only; opaque core intent
                    // persists through the intent store.
                    try {
                        for (const take of takeResults) {
                            if (
                                take !== null && take.op === "toggle-float" &&
                                take.rect !== null
                            ) {
                                tileIds.delete(take.win);
                                floatingIds.add(take.win);
                            }
                        }
                    } catch (error) {
                        void error;
                    }
                    // Presentation invalidation (Stage 5): this accepted capture
                    // advanced the cached projection (or a foreign command
                    // did, drained through this capture). The read-only
                    // subscriber re-reads the projection and paints accepted
                    // core shapes only. Take-lane results never paint: they
                    // are requester-only terminal outcomes, not renderer
                    // authority. The subscriber fences generation, request,
                    // and transport; malformed reads hide.
                    try {
                        presentationSubscriber.notifyInvalidated();
                    } catch (error) {
                        void error;
                    }
                    // Unsupported warp truth: the core may retain a
                    // cross-output warp request, but this adapter declares
                    // warp:false and never actuates the cursor. Never a
                    // write; one bounded truth line.
                    if (parsed.warpRequest !== null) {
                        log(`omnitiler:world:warp-desired ignored x=${parsed.warpRequest.point[0]} y=${parsed.warpRequest.point[1]}`);
                    }
                    // Core-published retained-operation settlement rides the
                    // reply for core-side consumers only: the adapter never
                    // mirrors it into local dispatch state. Local dispatch
                    // records clear only on generation rotation; transfers
                    // retire through subsequent replies, and raw attempt
                    // rows plus fresh native facts are the only evidence
                    // the adapter reports. Unknown ops change nothing and
                    // never actuate.
                    // Trace-preserving geometry base: the trace probe wraps
                    // the host setter when armed (one-shot observation), so
                    // the homing suppression below wraps the traced setter
                    // and synchronous own frame echoes still defer.
                    const setGeometryBase = typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1"
                        ? (worldTraceProbes.get(state)?.setGeometryFor(fresh, applyHostBase, token(flight.source)) ?? applyHostBase.setGeometry)
                        : applyHostBase.setGeometry;
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteTraceApplyBegin(flight);
                    }
                    const unboundForegroundSample = !fresh.foregroundKnown ? fresh.foregroundSample : undefined;
                    // The journal supplies a shared monotonic clock for setter, signal and capture traces.
                    const traceActuator = typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1"
                        ? (ref: object, setter: string, request: string, write: () => boolean): boolean => {
                            const note = (phase: "pre" | "post"): void => {
                                try {
                                    const win = focusEvidenceId(ref);
                                    const out = outputNameOf(readProp(ref, "output"));
                                    const frame = applyHostBase.readLiveRect(ref);
                                    log(`omnitiler:world:trace ev=actuator-${phase} src=${token(flight.source)} ` +
                                        `win=${win ?? "-"} setter=${setter} req=${request} out=${out ?? "-"} ` +
                                        `frame=${frame === null ? "-" : `${frame.x},${frame.y},${frame.w},${frame.h}`}`);
                                } catch (error) {
                                    void error;
                                }
                            };
                            note("pre");
                            try {
                                return write();
                            } finally {
                                note("post");
                            }
                        } : null;
                    const rosterRoute = fresh.hostOwned && sharedNativeRoster && nativePerOutput &&
                        isSeparateWorkspaceMode(fresh.mode);
                    const plan = rosterRoute ? parsed.rosterPlan : undefined;
                    if (plan === undefined || (rosterFeedback !== undefined && rosterFeedback.op !== plan.op)) {
                        rosterFeedback = undefined;
                    }
                    let rosterSelectorHeld = false;
                    const rosterFresh = (): boolean => {
                        if (stopped || fresh.gesture || state.observationOnlyCatchup || state.focusChanges.pending() ||
                            state.boundGen !== parsed.gen || state.lastAcceptedRev !== parsed.rev ||
                            state.currentInvalid !== flight.watermark || rosterSelectorHeld) return false;
                        const status = perOutputDesktopStatus(surface, optionsSource);
                        if (status === "enabled") return true;
                        rosterSelectorHeld = true;
                        const reason = status === "disabled" ? "kwin-per-output-off"
                            : status === "unreadable" ? "kwin-per-output-unreadable" : "kwin-per-output-unsupported";
                        log(`omnitiler:world:per-output-unavailable stage=pre-setter reason=${reason}`);
                        return false;
                    };
                    const applied = applyWorldReply({
                        state,
                        observation: fresh,
                        reply: parsed,
                        dispatchWatermark: flight.watermark,
                        takeResult,
                        log,
                        ...applyHostBase,
                        ...(rosterRoute ? { runRoster: (focus, memberArrived, result) => {
                            if (plan === undefined) return;
                            const settled = applyWorldRoster(plan, {
                                fresh: rosterFresh,
                                read: applyHostBase.readRosterWitness,
                                memberHome: (win) => {
                                    const ref = applyHostBase.resolveRosterWindow(win);
                                    return ref === null ? null : applyHostBase.readRosterHome(ref);
                                },
                                canAffect: (win) => {
                                    const ref = applyHostBase.resolveRosterWindow(win);
                                    return ref !== null && applyHostBase.rosterMemberWritable(ref);
                                },
                                canWrite: (out) => applyHostBase.resolveOutput(out) !== null && rosterFresh(),
                                canRemove: (native) => fresh.complete &&
                                    !fresh.bindings.some((binding) => binding.native === native && binding.pin) &&
                                    applyHostBase.resolveDesktop(native) !== null,
                                append: () => rosterFresh() && changeRosterOrder(null),
                                move: (win, out, native) => {
                                    const ref = applyHostBase.resolveRosterWindow(win);
                                    const outRef = applyHostBase.resolveOutput(out);
                                    const desktop = applyHostBase.resolveDesktop(native);
                                    if (ref === null || outRef === null || desktop === null ||
                                        !applyHostBase.rosterMemberWritable(ref)) return false;
                                    const before = applyHostBase.readRosterHome(ref);
                                    if (before === null || !rosterFresh()) return false;
                                    const sourceView = before.out !== out ? applyHostBase.readLiveView(before.out) : null;
                                    const targetView = before.out !== out ? applyHostBase.readLiveView(out) : null;
                                    if (!rosterFresh()) return false;
                                    return withHomingSuppression(ref, () => {
                                        if (before.out !== out) {
                                            const send = () => applyHostBase.sendToOutput(ref, outRef);
                                            const sent = traceActuator === null ? send() : traceActuator(ref, "output", out, send);
                                            if (!sent) return false;
                                        }
                                        const mid = applyHostBase.readRosterHome(ref);
                                        const echoed = mid?.out === out && before.out !== out &&
                                            before.native === sourceView && mid.native === targetView;
                                        if (mid === null || (mid.out !== out && mid.out !== before.out) ||
                                            (mid.native !== native && mid.native !== before.native && !echoed) ||
                                            !applyHostBase.rosterMemberWritable(ref) || !rosterFresh()) return false;
                                        return mid.native === native || applyHostBase.setMembership(ref, native, desktop);
                                    });
                                },
                                select: (out, native) => {
                                    const outRef = applyHostBase.resolveOutput(out);
                                    const desktop = applyHostBase.resolveDesktop(native);
                                    return outRef !== null && desktop !== null && withViewSuppression(desktop, outRef, () =>
                                        rosterFresh() && applyHostBase.switchView(desktop, outRef, true));
                                },
                                remove: (native) => rosterFresh() && changeRosterOrder(native),
                                memberArrived,
                                focus,
                            }, rosterSpend);
                            const feedback = settled.feedback;
                            if (feedback != null) {
                                const oldCount = rosterFeedback?.steps.length ?? 0;
                                for (const row of feedback.steps.slice(oldCount)) {
                                    if (row.status === "refused") result.held += 1;
                                    else if (row.status === "appended") {
                                        result.creations += 1;
                                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" &&
                                            devFixtureControlsEnabled && row.after?.kind === "order") {
                                            const native = row.after.order[row.after.order.length - 1];
                                            if (native !== undefined) {
                                                worldTraceProbes.get(state)?.noteCreationReadback(parsed, row.step, null, native);
                                            }
                                        }
                                    }
                                    else if (plan.members.some((step) => step.step === row.step)) result.membershipWrites += 1;
                                    else if (plan.views.some((step) => step.step === row.step)) result.viewWrites += 1;
                                    else if (plan.removals.some((step) => step.step === row.step)) result.removals += 1;
                                }
                                if (feedback.steps.length > oldCount) {
                                    rosterFeedback = feedback;
                                    state.noteFollowup();
                                }
                            }
                            const pending = settled.pendingMember;
                            if (pending !== null && crossingArrivals.get(pending.win)?.op !== pending.step) {
                                crossingArrivals.set(pending.win, {
                                    op: pending.step, win: pending.win, out: pending.out, ws: "",
                                    native: pending.native, readyRef: null,
                                });
                                state.noteFollowup();
                            }
                            if (settled.stopped !== null && !rosterFresh()) result.stoppedMidApply = true;
                        } } : {}),
                        readFocusEvidence: (view) => {
                            const mark = state.focusChanges.mark();
                            let win: string | null = null;
                            try {
                                win = focusEvidenceId(readProp(surface, "activeWindow"));
                            } catch (error) {
                                void error;
                            }
                            if (win === unboundForegroundSample) {
                                win = null;
                            }
                            if (state.focusChanges.mark() !== mark || state.focusChanges.pending()) {
                                return win;
                            }
                            const foregroundAccounted = state.focusChanges.checkForeground(win);
                            const viewAccounted = view === undefined || state.focusChanges.checkView(view.out, view.native);
                            if (!foregroundAccounted || !viewAccounted) {
                                subjectGuard += 1;
                                onNativeInvalidation();
                            }
                            return win;
                        },
                        ...(typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" && devFixtureControlsEnabled
                            ? { noteCreationReadback: (op: string | null, ws: string | null, native: string) =>
                                worldTraceProbes.get(state)?.noteCreationReadback(parsed, op, ws, native) }
                            : {}),
                        setGeometry: (ref, rect) => withHomingSuppression(ref, () =>
                            typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" && traceActuator !== null
                                ? traceActuator(ref, "frame", `${rect.x},${rect.y},${rect.w},${rect.h}`, () => setGeometryBase(ref, rect))
                                : setGeometryBase(ref, rect)),
                        setMembership: (ref, wsNativeId, wsRef) => withHomingSuppression(ref, () =>
                            applyHostBase.setMembership(ref, wsNativeId, wsRef)),
                        awaitCrossingArrival: (arrival) => {
                            crossingArrivals.set(arrival.win, { ...arrival, readyRef: null });
                        },
                        sendToOutput: (ref, outRef) => withHomingSuppression(ref, () =>
                            typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" && traceActuator !== null
                                ? traceActuator(ref, "output", outputNameOf(outRef) ?? "-", () => applyHostBase.sendToOutput(ref, outRef))
                                : applyHostBase.sendToOutput(ref, outRef)),
                        switchView: (desktopRef, outRef, requiresPerOutput) =>
                            (!requiresPerOutput || nativePerOutput) &&
                            withViewSuppression(desktopRef, outRef, () =>
                                state.boundGen === parsed.gen && applyHostBase.switchView(desktopRef, outRef, nativePerOutput)),
                        focusWindow: (ref, target) => target === undefined
                            ? applyHostBase.focusWindow(ref)
                            : withFocusSuppression(ref, target.win, target.out, target.ws, target.view,
                                () => applyHostBase.focusWindow(ref)),
                    });
                    if (stopped || state.boundGen !== parsed.gen) {
                        if (drain !== null) resolveDrainUnapplied(drain, "runapply-after-apply");
                        return;
                    }
                    // Core StateTarget actuation (atomic migration): the
                    // accepted reply's controlled state rows arm/store/flush
                    // through the preimage executor (persist-before-write,
                    // exact live join). Legacy take-result maximize and
                    // automatic keepAbove writes stay removed;
                    // no local above classification writes.
                    lastAcceptedReply = parsed;
                    try {
                        nativeExecutor.run(parsed);
                    } catch (error) {
                        void error;
                    }
                    // Legacy competing writers stay removed:
                    // no pending native poll, no descriptive take-result
                    // maximize, no automatic keepAbove classification writes.
                    // Terminal drop-attempt diagnostic (tracked window only):
                    // pending-report rows for the NEXT report. The accepted
                    // ack retires only exactly-equal delivered rows, so no
                    // origin beyond pending is claimed. Silent when empty.
                    try {
                        const tracked = dropFollowup;
                        if (tracked !== null) {
                            const frames = state.framesForReport().filter((a) => a.win === tracked.win);
                            const members = state.memberAttemptsForReport().filter((a) => a.win === tracked.win);
                            if (frames.length > 0 || members.length > 0) {
                                log(`omnitiler:world:drop-attempt ${JSON.stringify({ rev: parsed.rev, serial: tracked.serial, instance: tracked.instance, win: tracked.win, evidence: "pending-report", frames, members })}`);
                            }
                        }
                    } catch (error) {
                        void error;
                    }
                    // Deferred own-echo observation: synchronous homing
                    // echoes plus the scoped view/focus echoes of the setters
                    // above coalesced here into one post-apply invalidation
                    // (never mid-apply).
                    if ((deferredOwnHoming || deferredOwnViewFocus) && !stopped) {
                        deferredOwnHoming = false;
                        deferredOwnViewFocus = false;
                        onNativeInvalidation();
                    }
                    // Retired automatic float stacking (option A removed):
                    // no local keepAbove classification writes.
                    log(`omnitiler:world:applied rev=${token(parsed.rev)} geom=${applied.geometryWrites} member=${applied.membershipWrites} views=${applied.viewWrites} mk=${applied.creations} rm=${applied.removals} fx=${applied.effects} held=${applied.held}`);
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteSettlementApplied(parsed);
                        worldTraceProbes.get(state)?.noteTraceApplied(flight, parsed, fresh, takePairs);
                    }
                    // B9 single-observation boundary: the first accepted
                    // full-state report after the issued clear decides the
                    // deferred unfloat exactly once (complete or narrow
                    // cancel). Full-state remains the policy path: this
                    // only submits a core command, never tiles. Scope and
                    // gesture come from the actual current capture.
                    pollPendingUnfloat(fresh);
                    if (overrides.onWorkspaceTilingChanged !== undefined) {
                        try {
                            overrides.onWorkspaceTilingChanged(getWorkspaceTilingSnapshot());
                        } catch (error) {
                            void error;
                        }
                    }
                    // The drain reply's snapshot and setters are now applied:
                    // reprove every held press cut against the post-drain
                    // subject before allowing the held segment to resume.
                    if (drain !== null) resolveDrainApplied(drain);
                    // Dirty work coalesces to the newest full report on the
                    // native debounce; held inline work drains zero-delay
                    // instead (sync effects already ran, so the next-tick
                    // capture is fresh). An owed wake drains even from a
                    // clean accept with an empty local queue: the work is
                    // foreign (another sender queued it).
                    if (pendingInline.length > 0) {
                        scheduleDrain();
                    } else if (state.dirty) {
                        scheduleDispatch();
                    }
                    wakeFollowup();
                    };
                    // Accepted retained intent desire (opaque, never policy):
                    // only this lane updates the desired target. The whole
                    // reply holds while desired differs from verified
                    // durable storage; the single reconciler persists the
                    // converged snapshot, and the dependent native writes in
                    // runApply run only after durable equality plus the
                    // freshness recheck. Equality means zero disk writes.
                    if (parsed.gen !== state.boundGen) {
                        if (drain !== null) resolveDrainUnapplied(drain, "post-accept-generation");
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            worldTraceProbes.get(state)?.noteReplySkipped("post-accept", parsed.gen, parsed.req, parsed.rev, parsed.obs, "generation-mismatch");
                        }
                        return;
                    }
                    intentStore.setDesired(parsed.intentDesired, parsed.gen);
                    if (intentStore.needsWrite()) {
                        // Latest held reply only: a newer accept overwrites
                        // this slot while the covering write flies, and the
                        // completion converges latest without resuming old
                        // replies. Failure waits for the next accept.
                        const nextApply: IntentPendingApply = {
                            run: runApply, gen: parsed.gen, watermark: flight.watermark,
                            rev: parsed.rev, settingsRev: settingsAcceptedRev, drain,
                        };
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            worldTraceProbes.get(state)?.noteIntentHeld(nextApply, intentPendingApply, parsed);
                        }
                        holdIntentApply(nextApply);
                        startIntentWrite();
                        return;
                    }
                    if (intentWriteBusy) {
                        // A covering write for an older desired target is
                        // still flying while durable already equals latest:
                        // hold accept order behind it without a new bus
                        // write; the completion runs the newest held reply.
                        const nextApply: IntentPendingApply = {
                            run: runApply, gen: parsed.gen, watermark: flight.watermark,
                            rev: parsed.rev, settingsRev: settingsAcceptedRev, drain,
                        };
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            worldTraceProbes.get(state)?.noteIntentHeld(nextApply, intentPendingApply, parsed);
                        }
                        holdIntentApply(nextApply);
                        return;
                    }
                    const nextApply: IntentPendingApply = {
                        run: runApply, gen: parsed.gen, watermark: flight.watermark,
                        rev: parsed.rev, settingsRev: settingsAcceptedRev, drain,
                    };
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteIntentHeld(nextApply, intentPendingApply, parsed);
                    }
                    holdIntentApply(nextApply);
                    resumeIntentApply();
    };

    // Bounded same-envelope terminal capture retry (finding A): a
    // commandless terminal flight whose reply is lost (timeout, transport,
    // malformed, oversize) keeps its immutable terminal/source identity and
    // redelivers the BYTE-IDENTICAL envelope on a bounded cadence. The
    // broker replays the remembered bound response (with its exact settled
    // outcome) when the first delivery already processed, or processes the
    // envelope fresh when it was lost before processing. Fresh-source
    // captures can now recover the retained outcome too; this existing retry
    // still never mints a new source or infers a new terminal. It fires only
    // while the same terminal is still pending. No double commit
    // (server-side dedup by source), no unrelated window events needed.
    //
    // Timer justification (genuine recovery bounds, never causality
    // inference): the native terminal is already frozen upstream and the
    // envelope bytes are immutable; the timers below bound only the loss of
    // the transport callback itself (a killed callDBus never invokes its
    // callback, mirroring the 25 s host kill documented at
    // WAIT_HOST_DEADLINE_MS). Elapsed time never proves the native
    // finished, cancelled, went fresh, or settled: settlement is proven
    // only by the broker's bound response (exact gestureSettled plus the
    // broker-bound gestureSettledAssoc) and retirement only by the native ack.
    // The 2 s fast cadence matches the existing capture timeout
    // (WORLD_TIMEOUT_MS) and fires at most TERMINAL_CAPTURE_MAX_RETRIES
    // times; the 25 s cadence reuses the existing host deadline
    // (WAIT_HOST_DEADLINE_MS) and persists the exact pending envelope
    // until the same terminal settles, rotates, or stops. No busy loop:
    // at most one retry timer lives at a time.

    // One capture flight: the inner report is ALWAYS commandless (the broker
    // stamps the drained queued command itself). Fresh-source correlation
    // and the CURRENT local watermark bind the envelope; the callback binds
    // generation/source/watermark before any setter.
    const freezeReport = (observation: WorldObservation): { report: FrozenWorldReport; delivered: WorldAttemptLanes } | null => {
        // Flush deferred creation evidence first: a spent desire whose
        // same-turn post-call readback was unavailable must not wait for
        // another apply. The first successful complete readback completes
        // the receipt once, uncorrelated (created null); an unavailable
        // read preserves the evidence silently for a later capture.
        if (state.creationPending.size > 0) {
            let order: Array<{ readonly id: string; readonly name: string }> | null = null;
            try {
                order = applyHostBase.listDesktops?.() ?? null;
            } catch (error) {
                void error;
                order = null;
            }
            if (order !== null) {
                state.completeDeferredCreations(order.map((d) => d.id));
            }
        }
        const liveIntentWins = new Set(observation.windowFacts.map((fact) => fact.win));
        const delivered: WorldAttemptLanes = {
            frames: state.framesForReport(),
            members: state.memberAttemptsForReport(),
            views: state.viewAttemptsForReport(),
            states: state.statesForReport(),
            focus: state.focusFeedbacksForReport(),
        };
        const report = freezeWorldReportV4InnerJson({
            observation,
            creationAttempts: state.creationAttemptsForReport(),
            frameAttempts: delivered.frames,
            memberAttempts: delivered.members,
            viewAttempts: delivered.views,
            stateAttempts: delivered.states,
            focusFeedbacks: delivered.focus,
            ...(rosterFeedback?.gen === state.boundGen ? { rosterFeedback } : {}),
            intentRecords: intentStore.recordsForReport(liveIntentWins),
        });
        return report === null ? null : { report, delivered };
    };

    const terminalOf = (observation: WorldObservation): CaptureFlight["gesture"] => {
        const raw = observation.nativeGesture ?? null;
        return raw !== null && raw.available && (raw.phase === "released" || raw.phase === "cancelled")
            ? { instance: raw.instance, serial: raw.serial, win: raw.win } : null;
    };

    // The broker raises its per-adapter native watermark floor on every
    // accepted capture, ready:false bootstraps included. A held sealed cut
    // frozen below the accepted fence can no longer ride its press-time
    // binding on a fresh send; it owes a subject reproof first. Call once
    // for every bound, non-mismatched broker acceptance before any early
    // return that settles the flight.
    const markParkedSealsAbove = (watermark: string): void => {
        for (const entry of pendingInline) {
            const seal = entry.seal;
            if (seal !== undefined && !seal.proofOwed && compareU64(watermark, seal.watermark) > 0) {
                seal.proofOwed = true;
            }
        }
    };

    function sealRegisteredPress(expected: string | undefined): Seal | undefined {
        const gen = state.boundGen;
        if (gen === null || !pressIsCurrent()) return undefined;
        const tail = pendingInline[pendingInline.length - 1]?.seal;
        if (tail !== undefined && !tail.started && !tail.torn && tail.guard === subjectGuard &&
            subjectSignalsCovered && !tail.prefix.interrupted &&
            (expected === undefined || expected === tail.foreground) &&
            tail.prefix.through === state.focusChanges.mark()) return tail;
        const guard = subjectGuard;
        const watermark = state.currentInvalid;
        const focusStart = state.focusChanges.mark();
        const observation = capture();
        if (observation === null || !pressIsCurrent() || (expected !== undefined &&
            (!observation.foregroundKnown || observation.focusedGlobal !== expected))) return undefined;
        if (observation.localInvalidWatermark === null) observation.nativeInvalidWitness = null;
        const prefix = state.focusChanges.snapshot(observation, focusStart);
        const frozen = freezeReport(observation);
        if (frozen === null || !pressIsCurrent()) return undefined;
        // A predecessor ACK may remove a gap and expose these rows.
        const events = prefix.rows.map(({ event }) => event);
        const maxClock = "18446744073709551615";
        const inner = frozen.report.encode({ events, after: maxClock });
        if (inner === null) return undefined;
        const bytes = utf8ByteLength(buildCaptureEnvelope(adapter!, gen, "src-00000000000-0000000", maxClock, watermark, inner));
        if (bytes > WORLD_MAX_REQUEST_BYTES) return undefined;
        const subject = subjectSignalsCovered ? sealSubject(observation) : null;
        const retainedBytes = bytes + (subject === null ? 0 : utf8ByteLength(subject));
        const queuedSeals = new Set(pendingInline.map((entry) => entry.seal));
        let total = retainedBytes;
        for (const queued of queuedSeals) total += queued?.bytes ?? 0;
        if (total > 4 * WORLD_MAX_REQUEST_BYTES) return undefined;
        let trace: TraceObservation | null = null;
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            const window = ({ win, out, ws, nativeWs }: TraceObservedWindow): TraceObservedWindow =>
                ({ win, out, ws, nativeWs });
            trace = {
                focusedGlobal: observation.focusedGlobal,
                closed: [...observation.closed],
                screens: observation.screens.map(({ out }) => ({ out })),
                native: observation.native.map(({ out, current, order }) => ({ out, current, order: [...order] })),
                windowFacts: observation.windowFacts.map(({ win, desktops, onAllDesktops }) =>
                    ({ win, desktops: [...desktops], onAllDesktops })),
                domains: observation.domains.map(({ windows }) => ({ windows: windows.map(window) })),
                minimized: observation.minimized.map(window),
            };
        }
        return {
            guard, watermark, prefix, ...frozen, bytes: retainedBytes, started: false, fullDrained: false,
            proofOwed: false,
            closed: closeTracker.freezeToken(gen, "", observation.closed),
            gesture: terminalOf(observation), foreground: observation.focusedGlobal, trace,
            subject, torn: observation.localInvalidWatermark === null,
        };
    }

    const retireIntents = (intents: ReadonlyArray<InlineIntent>): void => {
        for (const intent of intents) {
            const index = pendingInline.indexOf(intent);
            if (index >= 0) pendingInline.splice(index, 1);
        }
    };

    const dropIntents = (intents: ReadonlyArray<InlineIntent>, reason: string): void => {
        if (intents.length === 0) return;
        for (const intent of intents) {
            const index = pendingInline.indexOf(intent);
            if (index >= 0) pendingInline.splice(index, 1);
        }
        log(`omnitiler:world:inline-dropped reason=${reason} count=${intents.length} first=${intents[0]?.clientCmd ?? ""}`);
    };

    const sendCapture = (
        observation: WorldObservation | null, focusChangesCut: FocusChangesCut, headOp: string | null,
        batch: InlineIntent[], seal: Seal | null = null, crossing?: CrossingArrival,
        drain: DrainState | null = null,
    ): boolean => {
        if (state.boundGen === null || state.inFlight !== null || ownScopeDepth !== 0 ||
            homingSuppressDepth !== 0 || registeredPress !== null) return false;
        const frozen = seal ?? (observation === null ? null : freezeReport(observation));
        const inner = frozen?.report.encode(focusChangesCut.interval) ?? null;
        if (inner === null || frozen === null) {
            log("omnitiler:world:report-invalid op=observe reason=encode-failed");
            if (seal !== null) {
                dropSealAlone(seal, "report-invalid");
                return false;
            }
            if (drain !== null) {
                drain.blockedAt = state.currentInvalid;
                return false;
            }
            if (pendingInline.length > 0) scheduleDispatch();
            return false;
        }
        const source = mintSource();
        const seq = mintSourceSeq();
        if (seq === null) {
            log("omnitiler:world:command-refused op=observe reason=seq-exhausted");
            if (seal !== null) dropSealAlone(seal, "seq-exhausted");
            else if (drain !== null) resolveDrainUnapplied(drain, "seq-exhausted");
            return false;
        }
        const boundGen = state.boundGen;
        if (boundGen === null) {
            if (drain !== null) drain.phase = "owed";
            return false;
        }
        // A continuity proof licenses a new broker binding, not a new
        // press report. The broker has already seen the accepted capture
        // watermark that voided the frozen cut.
        const watermark = seal === null || seal.proofOwed ? state.currentInvalid : seal.watermark;
        let inline = batch.length > 0 ? JSON.stringify(batch.map((entry) => entry.command)) : null;
        let envelope = buildCaptureEnvelope(
            adapter, boundGen, source, seq, watermark, inner, inline ?? undefined);
        if (utf8ByteLength(envelope) > WORLD_MAX_REQUEST_BYTES) {
            const inlineFits = (count: number): boolean => utf8ByteLength(buildCaptureEnvelope(
                adapter, boundGen, source, seq, watermark, inner,
                count === 0 ? undefined : JSON.stringify(batch.slice(0, count).map((entry) => entry.command)),
            )) <= WORLD_MAX_REQUEST_BYTES;
            if (seal !== null || batch.length <= 1) {
                log("omnitiler:world:request-oversize recovery=on-next-event");
                if (seal !== null) { dropSealAlone(seal, "oversize"); return false; }
                if (drain !== null) { drain.blockedAt = state.currentInvalid; return false; }
                dropIntents(batch, "oversize");
                state.dirty = true;
                if (pendingInline.length > 0) scheduleDrain();
                return false;
            }
            let low = 0;
            let high = batch.length - 1;
            while (low < high) {
                const mid = Math.ceil((low + high) / 2);
                if (inlineFits(mid)) low = mid;
                else high = mid - 1;
            }
            if (low === 0) {
                log("omnitiler:world:request-oversize recovery=on-next-event");
                dropIntents(batch.slice(0, 1), "oversize");
                state.dirty = true;
                if (pendingInline.length > 0) scheduleDrain();
                return false;
            }
            batch.length = low;
            inline = JSON.stringify(batch.map((entry) => entry.command));
            envelope = buildCaptureEnvelope(adapter, boundGen, source, seq, watermark, inner, inline);
            log(`omnitiler:world:request-oversize split=${batch.length} deferred=${pendingInline.length - batch.length}`);
        }
        const closedToken = seal === null
            ? closeTracker.freezeToken(boundGen, source, observation?.closed ?? [])
            : { ...seal.closed, source };
        const flight = state.beginCapture(source, batch[0]?.clientCmd ?? null, closedToken, focusChangesCut,
            watermark, frozen.delivered, seal?.guard ?? null);
        if (flight === null) {
            if (drain !== null) drain.phase = "owed";
            return false;
        }
        // A rebinding does not make historical native facts safe to apply.
        if (seal !== null && (seal.torn || watermark !== seal.watermark)) flight.torn = true;
        if (seal !== null) seal.started = true;
        for (const intent of batch) intent.sent = true;
        if (batch.length > 0 || drain !== null) {
            flightBatches.set(source, {
                intents: [...batch], seal, inner, inline, drain, definitiveAttempts: 0,
            });
        }
        if (drain !== null) {
            drain.phase = "sending";
            drain.flightSource = source;
        }
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteTraceSent(source, batch.map((entry) => entry.clientCmd));
        }
        const traceObservation = observation ?? seal?.trace ?? null;
        if (
            typeof __OMNITILER_TRACE__ === "string" &&
            __OMNITILER_TRACE__ === "1" &&
            devFixtureControlsEnabled
        ) {
            if (traceObservation !== null) worldTraceProbes.get(state)?.noteFixtureClosedSent(source, boundGen, seq, traceObservation);
            worldTraceProbes.get(state)?.noteFixtureArrivalSent(source, boundGen, seq, frozen.delivered.focus, frozen.delivered.views);
        }
        // Stamp the exact raw terminal identity this capture carries (if
        // any) for unresolved same-envelope recovery. Settlement discharge
        // instead matches the retained association to the pending FIFO head.
        flight.gesture = seal?.gesture ?? (observation === null ? null : terminalOf(observation));
        // A fresh terminal send supersedes any pending same-envelope retry
        // only for a NEW terminal: a same-identity re-carry keeps the
        // oldest unrecovered envelope owning exact-response recovery.
        // Fresh sources can also carry the retained completed outcome.
        if (flight.gesture !== null) {
            const pending = gestureTerminalPending;
            if (
                pending === null ||
                pending.instance !== flight.gesture.instance ||
                pending.serial !== flight.gesture.serial
            ) {
                clearTerminalCaptureRetry();
            }
        }
        // A timer hint alone is not evidence that the flight observed arrival.
        // Carry the proof only on the fresh, commandless observation that did.
        const observedCrossing = crossing !== undefined && batch.length === 0 && drain === null && !gestureActive() &&
            flight.gesture === null && observation !== null && observation.localInvalidWatermark === watermark &&
            observation.domains.some(domain => domain.windows.some(win =>
                win.win === crossing.win && win.out === crossing.out && win.nativeWs === crossing.native))
            ? crossing : undefined;
        transmitCapture(envelope, flight, headOp, traceObservation, false, observedCrossing);
        return true;
    };

    // Bounded same-envelope retry arming for a failed commandless terminal
    // send. Fires only while the same terminal settlement is still owed
    // and the wire is free. Fast failures redeliver the byte-identical
    // envelope at most TERMINAL_CAPTURE_MAX_RETRIES times (2 s cadence);
    // further failures persist the exact pending envelope at the existing
    // 25 s host-deadline cadence until the same terminal settles, rotates,
    // or stops (never a new source, never a new terminal, never a silent
    // give-up). Oldest-envelope ownership: an entry armed for the same
    // terminal identity keeps governing exact-response recovery; only an unowned
    // identity arms a fresh schedule. Attempt accounting rides the owned
    // envelope: the timer holds the count as an in-flight marker
    // (timerCancel null) so the redelivery's own failure increments
    // instead of restarting at 1.
    const fireTerminalRetry = (
        saved: {
            envelope: string; source: string; watermark: string;
            gesture: { instance: string; serial: string; win: string };
            closedToken: ClosedEvidenceToken | null;
            focusChangesCut: FocusChangesCut | null;
            delivered: WorldAttemptLanes;
            attempts: number;
        },
        cadenceMs: number,
    ): void => {
        if (stopped) {
            return;
        }
        if (lastResolvedCaptureSource === saved.source) {
            terminalCaptureRetry = null;
            return;
        }
        if (state.boundGen === null) {
            return;
        }
        // The terminal moved on (settled, acked, or superseded): the owned
        // envelope is dead. Otherwise the replay fires regardless of the
        // current watermark: the bytes name the ORIGINAL fence and the
        // replay flight below rebinds it exactly, so a bound old reply can
        // still discharge the settlement while the snapshot stays stale.
        if (!isTerminalSettlementOwedFor(saved.gesture)) {
            terminalCaptureRetry = null;
            return;
        }
        if (state.inFlight !== null || sealResetRequired ||
            ownScopeDepth !== 0 || registeredPress !== null ||
            pendingInline.length > 0) {
            // Wire busy: re-arm the same cadence (count unchanged, at most
            // one timer) so the exact envelope is never silently dropped.
            // A newer fresh reply resolving this source still cancels below.
            clearTerminalCaptureRetry();
            terminalCaptureRetry = {
                envelope: saved.envelope, source: saved.source, watermark: saved.watermark,
                gesture: saved.gesture, closedToken: saved.closedToken,
                focusChangesCut: saved.focusChangesCut, attempts: saved.attempts,
                delivered: saved.delivered,
                timerCancel: scheduleOnce(cadenceMs, () => {
                    const pending = terminalCaptureRetry;
                    if (pending === null || stopped) {
                        return;
                    }
                    fireTerminalRetry(
                        {
                            envelope: pending.envelope, source: pending.source,
                            watermark: pending.watermark, gesture: pending.gesture,
                            closedToken: pending.closedToken,
                            focusChangesCut: pending.focusChangesCut, attempts: pending.attempts,
                            delivered: pending.delivered,
                        },
                        cadenceMs,
                    );
                }),
            };
            return;
        }
        // The count crosses the flight: the marker below (timerCancel null)
        // preserves it so the redelivery's own failure increments.
        terminalCaptureRetry = {
            envelope: saved.envelope, source: saved.source, watermark: saved.watermark,
            gesture: saved.gesture, closedToken: saved.closedToken, focusChangesCut: saved.focusChangesCut,
            delivered: saved.delivered,
            attempts: saved.attempts, timerCancel: null,
        };
        // The replay flight rebinds the ORIGINAL envelope watermark (the
        // bytes carry the old fence) and the ORIGINAL frozen close token:
        // beginCapture would stamp the current fence and fresh evidence instead,
        // which would weaken the source/gen/token binding proof.
        const retryFlight = state.beginReplayCapture(saved.source, saved.watermark, null, saved.closedToken, saved.focusChangesCut, saved.delivered);
        if (retryFlight === null) {
            // Wire raced busy after the guard: re-arm the same cadence so
            // the exact envelope is not silently dropped. The count is
            // unchanged (no new attempt fired). At most one timer lives.
            terminalCaptureRetry.timerCancel = scheduleOnce(cadenceMs, () => {
                const pending = terminalCaptureRetry;
                if (pending === null || stopped) {
                    return;
                }
                fireTerminalRetry(
                    {
                        envelope: pending.envelope, source: pending.source,
                        watermark: pending.watermark, gesture: pending.gesture,
                        closedToken: pending.closedToken, attempts: pending.attempts,
                        focusChangesCut: pending.focusChangesCut,
                        delivered: pending.delivered,
                    },
                    cadenceMs,
                );
            });
            return;
        }
        retryFlight.gesture = {
            instance: saved.gesture.instance, serial: saved.gesture.serial, win: saved.gesture.win,
        };
        transmitCapture(saved.envelope, retryFlight, null, null, true);
    };
    const maybeRetryTerminalCapture = (envelope: string, flight: CaptureFlight): void => {
        if (stopped || flight.subjectGuard !== null || flight.clientCmd !== null || flight.gesture === null) {
            return;
        }
        if (lastResolvedCaptureSource === flight.source) {
            return;
        }
        const pending = gestureTerminalPending;
        if (
            pending === null ||
            pending.instance !== flight.gesture.instance ||
            pending.serial !== flight.gesture.serial
        ) {
            return;
        }
        if (state.boundGen === null || state.inFlight !== null) {
            return;
        }
        const prev = terminalCaptureRetry;
        let attempts: number;
        if (prev !== null && prev.source === flight.source) {
            // The owned envelope failed again: its own count increments
            // toward the host-deadline escalation below.
            attempts = prev.attempts + 1;
        } else if (
            prev !== null &&
            prev.gesture.instance === flight.gesture.instance &&
            prev.gesture.serial === flight.gesture.serial
        ) {
            // A newer re-carry failed while the oldest envelope is owned:
            // the oldest keeps governing exact-response recovery, so this
            // failure schedules nothing new.
            return;
        } else {
            attempts = 1;
        }
        const gesture = {
            instance: flight.gesture.instance, serial: flight.gesture.serial, win: flight.gesture.win,
        };
        if (attempts > TERMINAL_CAPTURE_MAX_RETRIES) {
            // Fast bound reached: the exact pending envelope persists and
            // retries at the existing host-deadline cadence (never a hot
            // loop, never abandoned while core-settled). Each host failure
            // re-arms exactly one host timer below via the same path.
            clearTerminalCaptureRetry();
            log(`omnitiler:world:terminal-retry attempt=${attempts} recovery=host-deadline`);
            const saved = {
                envelope, source: flight.source, watermark: flight.watermark,
                gesture, closedToken: flight.closedToken, attempts,
                focusChangesCut: flight.focusChangesCut,
                delivered: flight.delivered,
            };
            const timerCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
                fireTerminalRetry(saved, WAIT_HOST_DEADLINE_MS);
            });
            terminalCaptureRetry = {
                envelope, source: flight.source, watermark: flight.watermark,
                gesture, closedToken: flight.closedToken, attempts, timerCancel,
                focusChangesCut: flight.focusChangesCut,
                delivered: flight.delivered,
            };
            return;
        }
        clearTerminalCaptureRetry();
        log(`omnitiler:world:terminal-retry attempt=${attempts} recovery=same-envelope`);
        const saved = {
            envelope, source: flight.source, watermark: flight.watermark,
            gesture, closedToken: flight.closedToken, attempts,
            focusChangesCut: flight.focusChangesCut,
            delivered: flight.delivered,
        };
        const timerCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            fireTerminalRetry(saved, WORLD_TIMEOUT_MS);
        });
        terminalCaptureRetry = {
            envelope, source: flight.source, watermark: flight.watermark,
            gesture, closedToken: flight.closedToken, attempts, timerCancel,
            focusChangesCut: flight.focusChangesCut,
            delivered: flight.delivered,
        };
    };

    const resolveTerminalRetryAfterReply = (
        discharged: boolean,
        envelope: string,
        flight: CaptureFlight,
    ): void => {
        if (discharged) {
            lastResolvedCaptureSource = flight.source;
            clearTerminalCaptureRetry();
            return;
        }
        if (flight.gesture !== null && !isTerminalCaptureOwed(flight)) {
            lastResolvedCaptureSource = flight.source;
            if (terminalCaptureRetry === null || !isTerminalSettlementOwedFor(terminalCaptureRetry.gesture)) {
                clearTerminalCaptureRetry();
            }
            return;
        }
        maybeRetryTerminalCapture(envelope, flight);
    };

    const resetIrrecoverableSeal = (): void => {
        if (sealResetRequired) return;
        sealResetRequired = true;
        state.inFlight = null;
        captureReplay = null;
        waitHoldForDiscovery = true;
        wakePendingCapture = false;
        log("omnitiler:world:seal-irrecoverable recovery=rediscover");
        presentationSubscriber.notifyGeneration(null);
        discover();
    };

    const dropInlineBatch = (batch: FlightBatch, reason: string): void => {
        if (batch.drain !== null) {
            resolveDrainUnapplied(batch.drain, reason);
            return;
        }
        if (batch.seal !== null) {
            log(`omnitiler:world:inline-batch-failed reason=${reason} recovery=seal-drop`);
            dropSealAlone(batch.seal, reason);
            return;
        }
        // An unsealed batch's failure never poisons a later sealed press:
        // retire only this batch and leave later intents to their own proof.
        dropIntents(batch.intents, reason);
        if (pendingInline.length > 0) scheduleDrain();
    };

    const failAmbiguousInlineBatch = (batch: FlightBatch, reason: string): void => {
        const seal = batch.seal ?? batch.drain?.seal ?? null;
        if (seal !== null) {
            // A sealed context may already have had broker actions filed:
            // keep the generation reset.
            log(`omnitiler:world:inline-batch-failed reason=${reason} recovery=seal-reset`);
            resetIrrecoverableSeal();
            return;
        }
        // An unsealed ambiguity never poisons a later sealed press: retire
        // only this batch (or drain) and leave later intents to their proof.
        dropInlineBatch(batch, reason);
    };

    const parkAmbiguousCapture = (envelope: string, flight: CaptureFlight, headOp: string | null): boolean => {
        if (state.inFlight !== flight) return true;
        const batch = flightBatches.get(flight.source);
        if (batch === undefined && !pendingInline.some((entry) => entry.seal !== undefined)) return false;
        const attempts = (captureReplay?.flight.source === flight.source ? captureReplay.attempts : 0) + 1;
        if (attempts > MAX_INLINE_EXACT_REPLAYS) {
            captureReplay = null;
            state.releaseFlight(flight.source);
            if (batch !== undefined) {
                flightBatches.delete(flight.source);
                failAmbiguousInlineBatch(batch, "exact-replay-exhausted");
            } else {
                log("omnitiler:world:inline-replay-exhausted recovery=seal-reset");
                resetIrrecoverableSeal();
            }
            if (!sealResetRequired && pendingInline.length > 0) scheduleDrain();
            return true;
        }
        captureReplay = { envelope, flight, headOp, exact: true, attempts };
        state.releaseFlight(flight.source);
        log(`omnitiler:world:inline-exact-replay attempt=${attempts} src=${token(flight.source)}`);
        scheduleDrain();
        return true;
    };

    const retryDefinitive = (flight: CaptureFlight, batch: FlightBatch, headOp: string | null): boolean => {
        if (state.inFlight !== flight) return false;
        // Every caller reached here on a bound definitive not-run response
        // for this attempt (busy, unavailable or pre-ready all-not-run).
        const gen = state.boundGen;
        const seq = mintSourceSeq();
        if (gen !== null && seq !== null && batch.definitiveAttempts < MAX_INLINE_DEFINITIVE_RETRIES) {
            const source = mintSource();
            const next = buildCaptureEnvelope(adapter, gen, source, seq, flight.watermark, batch.inner, batch.inline ?? undefined);
            if (utf8ByteLength(next) <= WORLD_MAX_REQUEST_BYTES) {
                batch.definitiveAttempts += 1;
                flightBatches.delete(flight.source);
                flightBatches.set(source, batch);
                if (batch.drain !== null) batch.drain.flightSource = source;
                log(`omnitiler:world:inline-definitive-retry attempt=${batch.definitiveAttempts} src=${token(source)}`);
                captureReplay = {
                    envelope: next, headOp, exact: false, attempts: 0,
                    flight: { ...flight, source, closedToken: flight.closedToken === null ? null : { ...flight.closedToken, source } },
                };
                state.releaseFlight(flight.source);
                scheduleDrain();
                return true;
            }
        }
        flightBatches.delete(flight.source);
        state.releaseFlight(flight.source);
        captureReplay = null;
        dropInlineBatch(batch, "definitive-retry-exhausted");
        return true;
    };

    // Rejections are definitive only when bound to this exact capture
    // (source, watermark, generation). A whole-capture refusal never ran or
    // parked any inline entry; an unbound refusal proves nothing about the
    // batch and never licenses settlement inference.
    const handleRejection = (
        rejection: WorldRejection, flight: CaptureFlight, envelope: string, headOp: string | null,
    ): boolean => {
        const batch = flightBatches.get(flight.source);
        const bound = rejection.source === flight.source && rejection.nativeInvalid === flight.watermark &&
            rejection.gen === state.boundGen;
        // An auth refusal is definitive on a fresh attempt (the planner
        // produces it before dispatch), but an exact replay of an older
        // attempt may already have been admitted.
        const exactReplayAmbiguity = captureReplay !== null && captureReplay.exact &&
            captureReplay.flight.source === flight.source;
        const settleAuth = (target: FlightBatch, reason: string): void => {
            if (exactReplayAmbiguity) failAmbiguousInlineBatch(target, `${reason}-ambiguous`);
            else dropInlineBatch(target, reason);
        };
        if (rejection.kind === "generation-mismatch") {
            lastResolvedCaptureSource = flight.source;
            dropDeadGenerationIntents();
            log("omnitiler:world:generation-mismatch recovery=rediscover");
            state.inFlight = null;
            killPending("generation-mismatch");
            waitHoldForDiscovery = true;
            wakePendingCapture = false;
            discover();
            return true;
        }
        if (!bound) {
            const authDefinitive = rejection.kind === "unauthorized" || rejection.kind === "not-compositor-owner" ||
                rejection.kind === "namespace-unavailable";
            if (batch !== undefined && !authDefinitive) {
                // An unbound/mismatched refusal proves nothing about inline
                // outcomes: replay the exact bytes under a strict rebind,
                // bounded by the shared replay budget.
                parkAmbiguousCapture(envelope, flight, headOp);
                return true;
            }
            if (batch !== undefined) {
                flightBatches.delete(flight.source);
                state.releaseFlight(flight.source);
                captureReplay = null;
                settleAuth(batch, "unbound-auth-rejection");
                return true;
            }
            // A mismatched commandless refusal proves nothing about any
            // unsent inline tail: release and retry that work, never reset.
            // The envelope carries no inline outcomes, so it is not replayed
            // here; terminal evidence uses its own bounded redelivery.
            state.releaseFlight(flight.source);
            captureReplay = null;
            log(`omnitiler:world:rejected-unbound kind=${token(rejection.kind)} recovery=inline-retry`);
            state.noteRejectedOrTransportError();
            killPending("rejected");
            drainAfterFailure(flight.clientCmd !== null);
            maybeRetryTerminalCapture(envelope, flight);
            if (pendingInline.length > 0) scheduleDrain();
            wakeFollowup();
            return true;
        }
        if (exactReplayAmbiguity &&
            (rejection.kind === "busy" || rejection.kind === "unavailable")) {
            // This refusal does not resolve the older attempt's admission.
            // Preserve the exact envelope and its existing replay budget.
            if (parkAmbiguousCapture(envelope, flight, headOp)) return true;
        }
        lastResolvedCaptureSource = flight.source;
        captureReplay = null;
        if (batch === undefined) {
            // Observation-only capture: no inline settlement to infer.
            state.releaseFlight(flight.source);
            log(`omnitiler:world:rejected kind=${token(rejection.kind)} msg=${token(rejection.message)} recovery=on-next-event`);
            state.noteRejectedOrTransportError();
            killPending(rejection.kind === "busy" || rejection.kind === "unavailable" ? "busy" : "rejected");
            drainAfterFailure(flight.clientCmd !== null);
            if (pendingInline.length > 0) scheduleDrain();
            wakeFollowup();
            return true;
        }
        if (rejection.kind === "queue-full") {
            if (batch.drain !== null) {
                // The inline-free drain itself was refused: bounded retry,
                // then fail the sealed cut closed rather than looping.
                flightBatches.delete(flight.source);
                state.releaseFlight(flight.source);
                if (batch.drain.attempts < MAX_INLINE_DEFINITIVE_RETRIES) {
                    batch.drain.attempts += 1;
                    batch.drain.phase = "owed";
                    batch.drain.flightSource = null;
                    log(`omnitiler:world:inline-drain-refused attempt=${batch.drain.attempts}`);
                    scheduleDrain();
                } else {
                    resolveDrainUnapplied(batch.drain, "drain-queue-full");
                }
                return true;
            }
            const alreadyDrained = batch.seal?.fullDrained === true ||
                batch.intents.every((intent) => intent.fullDrained === true);
            flightBatches.delete(flight.source);
            state.releaseFlight(flight.source);
            if (alreadyDrained) {
                // One drain per held segment. A second refusal is definitive:
                // drop the segment, never drain or reset again.
                if (batch.seal !== null) {
                    dropSealAlone(batch.seal, "queue-full-second");
                    return true;
                }
                dropIntents(batch.intents, "queue-full-second");
                if (pendingInline.length > 0) scheduleDrain();
                return true;
            }
            if (batch.seal !== null) {
                batch.seal.fullDrained = true;
                batch.seal.proofOwed = true;
            }
            for (const intent of batch.intents) {
                intent.fullDrained = true;
                intent.sent = false;
            }
            queueFullDrain = {
                intents: [...batch.intents], seal: batch.seal, phase: "owed", attempts: 0,
                blockedAt: null, flightSource: null,
            };
            log(`omnitiler:world:inline-queue-full drain=owed held=${batch.intents.length}`);
            scheduleDrain();
            return true;
        }
        if (rejection.kind === "busy" || rejection.kind === "unavailable") {
            if (retryDefinitive(flight, batch, headOp)) return true;
            return true;
        }
        if (rejection.kind === "unauthorized" || rejection.kind === "not-compositor-owner" ||
            rejection.kind === "namespace-unavailable") {
            flightBatches.delete(flight.source);
            state.releaseFlight(flight.source);
            log(`omnitiler:world:rejected-auth kind=${token(rejection.kind)} ` +
                `recovery=${exactReplayAmbiguity ? "seal-reset" : "fail-closed"}`);
            settleAuth(batch, `rejected-${rejection.kind}`);
            return true;
        }
        // Any other refusal is definitive no-admit for this exact batch:
        // drop it (sealed cuts included) without rotating the generation.
        flightBatches.delete(flight.source);
        state.releaseFlight(flight.source);
        if (exactReplayAmbiguity &&
            (rejection.kind === "stale-source" || rejection.kind === "stale-watermark")) {
            // The broker forgot the source before this exact replay, so the
            // older attempt is still possibly admitted.
            failAmbiguousInlineBatch(batch, `rejected-${rejection.kind}-after-eviction`);
            return true;
        }
        const effectiveSeal = batch.seal ?? batch.drain?.seal ?? null;
        if (rejection.kind === "source-reused" && effectiveSeal !== null) {
            // A reused source may already have had broker actions filed:
            // this sealed context is not provably un-admitted.
            log("omnitiler:world:sealed-source-reused recovery=seal-reset");
            resetIrrecoverableSeal();
            return true;
        }
        log(`omnitiler:world:rejected kind=${token(rejection.kind)} msg=${token(rejection.message)} recovery=inline-drop`);
        if (batch.drain !== null) {
            resolveDrainUnapplied(batch.drain, "drain-rejected");
        } else if (batch.seal !== null) {
            dropSealAlone(batch.seal, "rejected");
        } else {
            dropIntents(batch.intents, "rejected");
            if (pendingInline.length > 0) scheduleDrain();
        }
        return true;
    };

    // Transmit one capture envelope with its bound flight: timeout plus the
    // full DescribeWorld reply handling. Shared by fresh sends and by the
    // bounded same-envelope terminal retry above.
    function transmitCapture(
        envelope: string, flight: CaptureFlight, headOp: string | null, observation: TraceObservation | null,
        replay = false, observedCrossing?: CrossingArrival,
    ): void {
        if (stopped || state.boundGen === null) {
            return;
        }
        if (flight.subjectGuard !== null) {
            rendererSealFence = { guard: flight.subjectGuard, watermark: flight.watermark, torn: flight.torn === true };
        }
        // A fresh capture consumes any owed wake: it drains at most one
        // head server-side (or observes when the queue is empty).
        wakePendingCapture = false;
        let settled = false;
        const timeoutCancel = scheduleOnce(WORLD_TIMEOUT_MS, () => {
            if (!settled) {
                settled = true;
                if (stopped || state.inFlight !== flight) return;
                log("omnitiler:world:timeout recovery=on-next-event");
                // The filed head is never replayed; queued tails drain on
                // the scheduled catchup below, never on a blind retry. A
                // lost commandless terminal redelivers its identical
                // envelope on a bounded cadence instead.
                if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                state.noteRejectedOrTransportError();
                killPending("timeout");
                drainAfterFailure(flight.clientCmd !== null);
                maybeRetryTerminalCapture(envelope, flight);
                wakeFollowup();
            }
        });
        log(`omnitiler:world:dispatch src=${token(flight.source)} nwinv=${flight.watermark} cmd=${headOp === null ? "observe" : token(headOp)}`);
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteSend(token(flight.source), observation);
            worldTraceProbes.get(state)?.noteFocusChangesSent(flight, replay);
        }
        try {
            (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                WORLD_DBUS_SERVICE, WORLD_DBUS_OBJECT, WORLD_DBUS_INTERFACE,
                WORLD_DESCRIBE_METHOD, envelope, (reply: unknown) => {
                    if (settled) {
                        return;
                    }
                    settled = true;
                    timeoutCancel();
                    if (state.inFlight !== flight || stopped) return;
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteReply(token(flight.source));
                    }
                    if (typeof reply !== "string") {
                        log("omnitiler:world:transport-error recovery=on-next-event");
                        if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                        state.noteRejectedOrTransportError();
                        killPending("transport");
                        drainAfterFailure(flight.clientCmd !== null);
                        maybeRetryTerminalCapture(envelope, flight);
                        wakeFollowup();
                        return;
                    }
                    if (utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
                        log("omnitiler:world:reply-oversize recovery=on-next-event");
                        if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                        state.noteRejectedOrTransportError();
                        killPending("rejected");
                        drainAfterFailure(flight.clientCmd !== null);
                        maybeRetryTerminalCapture(envelope, flight);
                        wakeFollowup();
                        return;
                    }
                    const parsed = parseWorldReply(reply);
                    if (parsed === null) {
                        if (isGenerationMismatch(reply)) {
                            lastResolvedCaptureSource = flight.source;
                            dropDeadGenerationIntents();
                            log("omnitiler:world:generation-mismatch recovery=rediscover");
                            state.inFlight = null;
                            killPending("generation-mismatch");
                            waitHoldForDiscovery = true;
                            wakePendingCapture = false;
                            discover();
                            return;
                        }
                        log("omnitiler:world:reply-malformed recovery=on-next-event");
                        if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                        state.noteRejectedOrTransportError();
                        killPending("rejected");
                        drainAfterFailure(flight.clientCmd !== null);
                        maybeRetryTerminalCapture(envelope, flight);
                        wakeFollowup();
                        return;
                    }
                    // Only a valid definitive broker reply resolves the
                    // replay obligation: transport loss and invalid data
                    // above retain it (the same terminal stays pending and
                    // the bounded cadence still recovers it). A late
                    // timeout for a resolved source never re-arms. Wrong-lane
                    // and binding-mismatch replies below resolve nothing.
                    if (isWorldRejection(parsed)) {
                        handleRejection(parsed, flight, envelope, headOp);
                        return;
                    }
                    if (!isCoreWorldReply(parsed)) {
                        // Queue/take/presentation lanes never arrive on the
                        // capture callback: a wrong-lane payload is
                        // malformed-class (never a resolution, never an
                        // actuation). The same terminal stays owed and the
                        // bounded same-envelope cadence still recovers it.
                        log("omnitiler:world:reply-malformed recovery=on-next-event");
                        if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                        state.noteRejectedOrTransportError();
                        killPending("rejected");
                        drainAfterFailure(flight.clientCmd !== null);
                        maybeRetryTerminalCapture(envelope, flight);
                        wakeFollowup();
                        return;
                    }
                    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                        worldTraceProbes.get(state)?.noteSettlementReceipt(parsed);
                        if (devFixtureControlsEnabled) {
                            worldTraceProbes.get(state)?.noteFixtureDescribeReceipt(parsed);
                        }
                    }
                    // Previous accepted snapshot is the accepted-reply cache
                    // in adapter state; the core owns admitted-lifetime
                    // tracking across generation rebinds.
                    const processCoreReply = (): void => {
                    if (state.inFlight !== flight) return;
                    const batch = flightBatches.get(flight.source);
                    const bound = parsed.gen === state.boundGen && parsed.adapter === state.adapter &&
                        parsed.source === flight.source && parsed.req === flight.source &&
                        parsed.nativeInvalid === flight.watermark;
                    const results = parsed.inlineResults;
                    const intents = batch?.intents.length ?? 0;
                    // A bound reply whose positional outcomes are exact (or a
                    // ready:false bootstrap whose entries all stayed not-run)
                    // was accepted by the broker, so its per-adapter native
                    // watermark floor advanced even when ready:false. Wrong
                    // bindings and positional mismatches never pay here.
                    const exactOutcomes = intents === 0
                        ? results === undefined
                        : parsed.ready && results !== undefined && results.length === intents &&
                            !results.some((result) => result.outcome === "not-run");
                    const allNotRun = !parsed.ready && intents > 0 && results !== undefined &&
                        results.length === intents && results.every((result) => result.outcome === "not-run");
                    if (bound && (exactOutcomes || allNotRun)) markParkedSealsAbove(flight.watermark);
                    if (batch !== undefined) {
                        if (!bound) {
                            parkAmbiguousCapture(envelope, flight, headOp);
                            return;
                        }
                        if (!parsed.ready) {
                            // A pre-ready bootstrap executes and parks nothing:
                            // every inline entry is exactly not-run, so the
                            // exact bytes may be re-sent under a new source.
                            if (allNotRun) {
                                retryDefinitive(flight, batch, headOp);
                                return;
                            }
                            if (batch.intents.length > 0) {
                                // A pre-ready shape mismatch may still have
                                // been admitted: replay the exact bytes under
                                // the shared bounded budget before failing.
                                parkAmbiguousCapture(envelope, flight, headOp);
                                return;
                            }
                        } else if (!exactOutcomes) {
                            // Wrong count/shape or a not-run outcome can be
                            // post-admission; exact replay is bounded and
                            // preserves the wire/metadata before fail-closed.
                            parkAmbiguousCapture(envelope, flight, headOp);
                            return;
                        }
                    } else if (parsed.inlineResults !== undefined) {
                        // Commandless capture carrying positional outcomes:
                        // a mismatched inline reply proves nothing about the
                        // unsent tail, so bound the exact replay before any
                        // settlement inference.
                        if (parkAmbiguousCapture(envelope, flight, headOp)) return;
                        state.releaseFlight(flight.source);
                        captureReplay = null;
                        log("omnitiler:world:inline-results-unexpected recovery=on-next-event");
                        state.noteRejectedOrTransportError();
                        if (pendingInline.length > 0) scheduleDrain();
                        wakeFollowup();
                        return;
                    }
                    const verdict = state.acceptReply(parsed, flight.source, flight.watermark);
                    if (!verdict.applied) {
                        if (batch?.drain != null && exactOutcomes && verdict.reason === "not-ready") {
                            // The broker cached a bootstrap, not a drain apply.
                            // Keep the held cuts and wait for fresh evidence;
                            // replaying this source cannot advance readiness.
                            lastResolvedCaptureSource = flight.source;
                            captureReplay = null;
                            flightBatches.delete(flight.source);
                            state.releaseFlight(flight.source);
                            batch.drain.phase = "owed";
                            batch.drain.flightSource = null;
                            batch.drain.blockedAt = flight.watermark;
                            log("omnitiler:world:inline-drain-pre-ready recovery=on-next-event");
                            if (state.currentInvalid !== flight.watermark) scheduleDrain();
                            return;
                        }
                        const matchingAdmitted = batch !== undefined && exactOutcomes &&
                            (verdict.reason === "stale-rev" || verdict.reason === "watermark-mismatch");
                        if (matchingAdmitted) {
                            // The snapshot is stale, but the exact inline
                            // outcomes prove this batch was admitted: retire
                            // it without rerun or generation reset.
                            captureReplay = null;
                            flightBatches.delete(flight.source);
                            if (batch.drain !== null) {
                                resolveDrainUnapplied(batch.drain, verdict.reason);
                            } else {
                                retireIntents(batch.intents);
                                log(`omnitiler:world:inline-admitted-stale reason=${token(verdict.reason)} count=${batch.intents.length}`);
                            }
                            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                                worldTraceProbes.get(state)?.noteReplySkipped("accept", parsed.gen, parsed.req, parsed.rev, parsed.obs, verdict.reason);
                            }
                            const discharged = tryDischargeTerminalSettlement(parsed, flight);
                            state.releaseFlight(flight.source);
                            resolveTerminalRetryAfterReply(discharged, envelope, flight);
                            if (pendingInline.length > 0) {
                                scheduleDrain();
                            } else if (state.dirty) {
                                scheduleDispatch();
                            }
                            wakeFollowup();
                            return;
                        }
                        if (batch !== undefined) {
                            // A batch-bearing ambiguity must reach exact
                            // replay; park owns its bounded outcome.
                            parkAmbiguousCapture(envelope, flight, headOp);
                            return;
                        }
                        // A commandless stale reply proves nothing about any
                        // unsent sealed tail: release without reset.
                        state.releaseFlight(flight.source);
                        captureReplay = null;
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            worldTraceProbes.get(state)?.noteReplySkipped("accept", parsed.gen, parsed.req, parsed.rev, parsed.obs, verdict.reason);
                        }
                        log(`omnitiler:world:stale reason=${token(verdict.reason)} recovery=catchup`);
                        // Ack-only discharge first: a bound old reply can
                        // still carry the exact settlement for the pending
                        // terminal even when the snapshot is stale. Only a
                        // discharged (or unowed) terminal resolves the
                        // replay obligation; otherwise the oldest exact
                        // envelope persists on its bounded cadence.
                        const discharged = tryDischargeTerminalSettlement(parsed, flight);
                        // Consume exactly the flight this callback owns: the
                        // stale record otherwise wedges every later dispatch
                        // (single-flight busy forever) even though its
                        // timeout already settled. Unsent work is retained.
                        state.releaseFlight(flight.source);
                        resolveTerminalRetryAfterReply(discharged, envelope, flight);
                        if (pendingInline.length > 0) {
                            scheduleDrain();
                        } else if (state.dirty) {
                            scheduleDispatch();
                        }
                        wakeFollowup();
                        return;
                    }
                    captureReplay = null;
                    const acceptedPairs: InlineSettlement[] =
                        batch === undefined || batch.intents.length === 0
                            ? []
                            : batch.intents.map((intent, index) => {
                                const outcome = parsed.inlineResults?.[index];
                                if (outcome?.outcome === "failed") {
                                    log(`omnitiler:world:command-failed kind=${token(outcome.kind)} msg=${token(outcome.message)} recovery=on-next-event`);
                                }
                                return {
                                    clientCmd: intent.clientCmd,
                                    result: outcome?.outcome === "ready" ? outcome.result : null,
                                    failedKind: outcome?.outcome === "failed" ? outcome.kind : null,
                                };
                            });
                    const takeResults = acceptedPairs.map((pair) => pair.result);
                    if (batch !== undefined) {
                        flightBatches.delete(flight.source);
                        if (batch.drain !== null) {
                            // The drain was accepted; its apply/durability
                            // resolution owns the held segment's resume.
                            batch.drain.phase = "apply";
                        } else {
                            retireIntents(batch.intents);
                            log(`omnitiler:world:inline-accepted count=${batch.intents.length}`);
                        }
                    }
                    if (flight.subjectGuard === null && state.currentInvalid === flight.watermark) rendererSealFence = null;
                    for (const [win, arrival] of crossingArrivals) {
                        const rosterOwns = arrival.ws === "" && parsed.rosterPlan?.members.some((step) =>
                            step.step === arrival.op && step.win === win && step.out === arrival.out) === true;
                        if (!rosterOwns && (!parsed.transfers.some(t => t.kind === "window" && t.op === arrival.op &&
                            t.win === arrival.win && t.out === arrival.out && t.ws === arrival.ws && t.cmdSeq !== null) ||
                            !parsed.workspaces.some(w => w.out === arrival.out && w.id === arrival.ws && w.bind === arrival.native))) {
                            crossingArrivals.delete(win);
                        }
                    }
                    // Retire exact frozen close evidence before apply, even
                    // when freshness suppresses setters.
                    if (flight.closedToken !== null) {
                        const retiredClosed = closeTracker.retireToken(
                            flight.closedToken,
                            state.boundGen,
                            parsed.source,
                        );
                        if (
                            typeof __OMNITILER_TRACE__ === "string" &&
                            __OMNITILER_TRACE__ === "1" &&
                            (retiredClosed > 0 || flight.closedToken.closed.length > 0)
                        ) {
                            log(
                                `omnitiler:world:trace ev=close-ack ` +
                                `gen=${diagOpaqueId(parsed.gen)} req=${diagOpaqueId(parsed.req)} ` +
                                `rev=${diagOpaqueId(parsed.rev)} obs=${diagOpaqueId(parsed.obs)} ` +
                                `sent=${flight.closedToken.closed.length} retired=${retiredClosed}`,
                            );
                        }
                    }
                    const parkedSeals = new Set<Seal>();
                    for (const entry of pendingInline) {
                        if (entry.seal !== undefined) parkedSeals.add(entry.seal);
                    }
                    if (parkedSeals.size > 0) {
                        const closed = flight.closedToken?.closed ?? [];
                        const incorporated = incorporatedReportRows(closed, flight.delivered);
                        const closedIds = new Set(closed);
                        for (const seal of parkedSeals) {
                            seal.report.subtract(incorporated);
                            seal.delivered = subtractIncorporatedAttempts(seal.delivered, incorporated);
                            if (closedIds.size > 0) {
                                seal.closed = { ...seal.closed, closed: seal.closed.closed.filter((id) => !closedIds.has(id)) };
                            }
                            if (seal.trace !== null) seal.trace.closed = seal.closed.closed;
                        }
                        scheduleDrain();
                    }
                    // Ack-only settlement discharge before the freshness
                    // split: a bound reply carrying the exact settlement for
                    // the pending terminal retires the native FIFO even when
                    // the snapshot is superseded. Only a discharged (or
                    // unowed) terminal resolves the replay obligation; an
                    // accepted-but-unsettled terminal keeps the oldest exact
                    // envelope on its bounded cadence while the matching
                    // retained outcome has not discharged the obligation.
                    const discharged = tryDischargeTerminalSettlement(parsed, flight);
                    resolveTerminalRetryAfterReply(discharged, envelope, flight);
                    const sealMoved = flight.subjectGuard !== null && (flight.subjectGuard !== subjectGuard || flight.torn === true);
                    if (sealMoved) state.dirty = true;
                    const supersededDuringFlight = state.currentInvalid !== flight.watermark || sealMoved;
                    const devSkipWorldReply = !supersededDuringFlight &&
                        typeof __OMNITILER_TRACE__ === "string" &&
                        __OMNITILER_TRACE__ === "1" &&
                        devFixtureControlsEnabled &&
                        devSkipNextWorldReply;
                    if (devSkipWorldReply) {
                        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            devSkipNextWorldReply = false;
                            worldTraceProbes.get(state)?.noteReplySkipped("dev-skip", parsed.gen, parsed.req, parsed.rev, parsed.obs, "dev-skip-world-reply");
                            log(
                                `omnitiler:world:trace ev=dev-skip-world-reply state=consumed ` +
                                `gen=${diagOpaqueId(parsed.gen)} req=${diagOpaqueId(parsed.req)} ` +
                                `rev=${diagOpaqueId(parsed.rev)} obs=${diagOpaqueId(parsed.obs)} ` +
                                `intentRows=${parsed.intentDesired.length}`,
                            );
                            if (batch?.drain != null) resolveDrainUnapplied(batch.drain, "dev-skip-world-reply");
                        }
                        if (pendingInline.length > 0) {
                            scheduleDrain();
                        } else if (state.dirty) {
                            scheduleDispatch();
                        }
                        wakeFollowup();
                        return;
                    }
                    const devSkipPreviewReply = !supersededDuringFlight &&
                        typeof __OMNITILER_TRACE__ === "string" &&
                        __OMNITILER_TRACE__ === "1" &&
                        devFixtureControlsEnabled &&
                        devSkipNextPreviewReply &&
                        parsed.dragPreview !== null;
                    if (supersededDuringFlight || devSkipPreviewReply) {
                        // Native input landed during flight (or dev preview
                        // skip was armed): the drained command already executed
                        // server-side (collect its terminal result), but this
                        // observation is skipped, so no setters run on it.
                        if (supersededDuringFlight) {
                            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                                worldTraceProbes.get(state)?.noteReplySkipped("flight", parsed.gen, parsed.req, parsed.rev, parsed.obs, "superseded-during-flight");
                            }
                            log("omnitiler:world:stale reason=superseded-during-flight recovery=catchup");
                            if (batch?.drain != null) resolveDrainUnapplied(batch.drain, "superseded-during-flight");
                        } else if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                            devSkipNextPreviewReply = false;
                            worldTraceProbes.get(state)?.noteReplySkipped("dev-skip", parsed.gen, parsed.req, parsed.rev, parsed.obs, "dev-skip-preview-reply");
                            const skippedPreview = parsed.dragPreview;
                            if (skippedPreview !== null) {
                                log(
                                    `omnitiler:world:trace ev=dev-skip-preview-reply state=consumed ` +
                                    `gen=${diagOpaqueId(parsed.gen)} req=${diagOpaqueId(parsed.req)} ` +
                                    `rev=${diagOpaqueId(parsed.rev)} obs=${diagOpaqueId(parsed.obs)} ` +
                                    `previewId=${diagOpaqueId(skippedPreview.id)} previewRev=${diagOpaqueId(skippedPreview.rev)} ` +
                                    `rect=${skippedPreview.rect.join(",")} win=${diagOpaqueId(skippedPreview.win)}`,
                                );
                            }
                            if (batch?.drain != null) resolveDrainUnapplied(batch.drain, "dev-skip-preview-reply");
                        }
                        // Retained desire durability: an accepted but
                        // superseded reply still replaces the latest desired
                        // target and converges it to durable storage, but its
                        // held apply is dropped (watermark stale), so no
                        // setters run on it. Old-generation rows grant
                        // nothing. Failure waits for the next accept.
                        if (parsed.gen === state.boundGen) {
                            intentStore.setDesired(parsed.intentDesired, parsed.gen);
                            if (intentStore.needsWrite()) {
                                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                                    worldTraceProbes.get(state)?.noteIntentCleared(intentPendingApply, "intent-hold", "dropped-by-superseded-reply");
                                }
                                holdIntentApply(null);
                                startIntentWrite();
                            } else if (intentWriteBusy) {
                                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                                    worldTraceProbes.get(state)?.noteIntentCleared(intentPendingApply, "intent-hold", "dropped-by-superseded-reply");
                                }
                                holdIntentApply(null);
                            }
                        }
                        // Active-drag preview continuity: a superseded
                        // accepted reply still drives a preview-only
                        // presentation read. The broker already cached this
                        // accepted reply, so the read serves its latest
                        // completed preview; the native per-surface gates
                        // (exact monotonic cover for borders/underlay, the
                        // structural floor plus live producer for the
                        // same-gesture preview) decide. Structurally-stale
                        // replies are rejected natively with no display
                        // touch. Actuation stays strict: no setters run on
                        // this path either way.
                        try {
                            if (!sealMoved) presentationSubscriber.notifyInvalidated();
                        } catch (error) {
                            void error;
                        }
                        const arrivalRef = observedCrossing?.readyRef;
                        if (supersededDuringFlight && observedCrossing !== undefined && arrivalRef != null) {
                            const ready = (): boolean =>
                                state.lastReply === parsed && state.boundGen === parsed.gen &&
                                state.dirty && state.inFlight === null && !discoverOutstanding && !sealResetRequired &&
                                ownScopeDepth === 0 && homingSuppressDepth === 0 && signalDepth === 0 &&
                                registeredPress === null && pendingInline.length === 0 &&
                                drainTimerCancel === null && gestureTerminalPending === null && !gestureActive() &&
                                provesCrossingArrival(arrivalRef, observedCrossing);
                            // Replace the native debounce once. The replacement
                            // takes a fresh observation and carries no retry hint.
                            if (ready()) {
                                cancelScheduledDispatch();
                                scheduleDispatch(ready);
                            }
                        }
                        if (pendingInline.length > 0) {
                            scheduleDrain();
                        } else if (state.dirty) {
                            scheduleDispatch();
                        }
                        wakeFollowup();
                        return;
                    }
                    postAcceptCapture(parsed, flight, takeResults, acceptedPairs, batch?.drain ?? null);
                    };
                    if (
                        typeof __OMNITILER_TRACE__ === "string" &&
                        __OMNITILER_TRACE__ === "1" &&
                        devFixtureControlsEnabled &&
                        devHoldNextCaptureAck &&
                        parsed.gen === state.boundGen &&
                        parsed.req === flight.source &&
                        parsed.source === flight.source &&
                        parsed.ready
                    ) {
                        devHoldNextCaptureAck = false;
                        devHeldCaptureAck = {
                            gen: state.boundGen,
                            source: flight.source,
                            flight,
                            resume: processCoreReply,
                        };
                        log(
                            `omnitiler:world:trace ev=dev-hold-capture-ack state=held ` +
                            `gen=${diagOpaqueId(parsed.gen)} req=${diagOpaqueId(parsed.req)} ` +
                            `rev=${diagOpaqueId(parsed.rev)} obs=${diagOpaqueId(parsed.obs)}`,
                        );
                        return;
                    }
                    processCoreReply();
                },
            );
        } catch (error) {
            void error;
            timeoutCancel();
            if (parkAmbiguousCapture(envelope, flight, headOp)) return;
            state.noteRejectedOrTransportError();
            killPending("transport");
            drainAfterFailure(flight.clientCmd !== null);
            maybeRetryTerminalCapture(envelope, flight);
            wakeFollowup();
        }
    }

    // Reentrancy fence: dispatch captures only after inline work settles,
    // and a nested scheduling callback must not start a second capture
    // while the outer dispatch owns the turn.
    let dispatchActive = false;
    function dispatch(isCatchup: boolean, crossing?: CrossingArrival): void {
        void isCatchup;
        if (stopped || state.boundGen === null || discoverOutstanding) {
            return;
        }
        if (sealResetRequired) { discover(); return; }
        if (state.inFlight !== null || ownScopeDepth !== 0 || homingSuppressDepth !== 0 ||
            registeredPress !== null || signalDepth !== 0) return;
        if (dispatchActive) {
            scheduleDispatch();
            return;
        }
        dispatchActive = true;
        try {
        // Accepted initial settings gate every report: the first capture
        // must not precede the broker's accepted settings for this
        // generation. A send already outstanding owns the wire; otherwise
        // send now and wait for the correlated reply.
        if (settingsAcceptedGen !== state.boundGen) {
            if (pendingSettings === null || pendingSettings.gen !== state.boundGen) {
                sendSettings("await-settings", true);
            }
            return;
        }
        // A lost settings send retries here (next event-driven dispatch):
        // equal content resends the same revision, so the retry is a
        // harmless duplicate under the revision rules.
        if (settingsDirty && !stopped) {
            settingsDirty = false;
            sendSettings("retry", true);
        }
        // Opaque intent hydration gates the first admissible report: the
        // imported snapshot must ride in/before it. A missing, degraded, or
        // timed-out store degrades empty (store-owned); the dispatch resumes
        // on the single hydration kick, never a poll or retry.
        if (!intentStore.isHydrated(state.boundGen)) {
            intentStore.seed(state.boundGen);
            try {
                nativePreimageStore.seed(state.boundGen);
            } catch (error) {
                void error;
            }
            nativeRecovery.seed(state.boundGen);
            return;
        }
        // Native preimage seed rides alongside intent hydration without
        // gating ordinary tiling: a missing/degraded seed disables only
        // native lanes (executor/recovery drop closed); the single
        // hydration kick redispatches for native lanes.
        try {
            if (!nativePreimageStore.isHydrated(state.boundGen)) {
                nativePreimageStore.seed(state.boundGen);
            }
        } catch (error) {
            void error;
        }
        const hasSeal = pendingInline.some((entry) => entry.seal !== undefined);
        // Exact/definitive replay owns the wire before any fresh drain or
        // batch: parkAmbiguousCapture/retryDefinitive already released the
        // flight, and a drain left in `sending` must not fence its retry.
        if (captureReplay !== null) {
            const saved = captureReplay;
            const replayBatch = flightBatches.get(saved.flight.source);
            if (saved.exact ? (replayBatch !== undefined || hasSeal) : replayBatch !== undefined) {
                // Exact replay re-sends identical admitted-check bytes and
                // must not reprove. A definitive retry also reuses the
                // frozen cut for ordinary bound busy/not-run; only a seal
                // carrying active continuity proof debt is reproved here.
                if (!saved.exact && replayBatch !== undefined && replayBatch.drain === null &&
                    replayBatch.seal !== null && replayBatch.seal.proofOwed) {
                    if (!proveSealContinuity(replayBatch.seal)) {
                        captureReplay = null;
                        flightBatches.delete(saved.flight.source);
                        dropInlineBatch(replayBatch, "replay-proof-unproven");
                        return;
                    }
                    log(`omnitiler:world:inline-retry-proven seal=${replayBatch.seal.foreground}`);
                }
                const original = saved.flight;
                const replay = state.beginReplayCapture(original.source, original.watermark, original.clientCmd,
                    original.closedToken, original.focusChangesCut, original.delivered, original.subjectGuard);
                if (replay !== null) {
                    replay.gesture = original.gesture;
                    if (original.torn === true) replay.torn = true;
                    transmitCapture(saved.envelope, replay, saved.headOp,
                        saved.exact ? null : replayBatch?.seal?.trace ?? null, saved.exact);
                }
                return;
            }
            captureReplay = null;
        }
        const drain = queueFullDrain;
        if (drain !== null) {
            if (drain.phase === "owed") {
                if (drain.blockedAt === state.currentInvalid) return;
                const focusStart = state.focusChanges.mark();
                presentationDispatchReady = false;
                const drainObservation = captureForDispatch();
                if (drainObservation === null) {
                    log("omnitiler:world:observe-invalid recovery=on-next-event");
                    return;
                }
                sendCapture(drainObservation, state.focusChanges.freeze(drainObservation, focusStart),
                    null, [], null, crossing, drain);
                return;
            }
            if (drain.phase === "sending" && state.inFlight === null) {
                // No flight, replay or apply owns this drain. Retire it
                // rather than mint another unproved drain capture.
                resolveDrainUnapplied(drain, "drain-orphan");
            }
            // sending: the drain flight owns the wire until a replay or the
            // matching reply resolves it; apply: the accepted reply's
            // apply/durability resolution owns the resume.
            return;
        }
        if (state.observationOnlyCatchup) {
            // Catchup withholds every inline entry: positional outcomes from
            // a commandless capture would be malformed.
            const focusStart = state.focusChanges.mark();
            presentationDispatchReady = false;
            const catchupObservation = captureForDispatch();
            if (catchupObservation === null) {
                log("omnitiler:world:observe-invalid recovery=on-next-event");
                return;
            }
            sendCapture(catchupObservation, state.focusChanges.freeze(catchupObservation, focusStart), null, [], null, crossing);
            return;
        }
        const head = pendingInline[0];
        if (head?.seal !== undefined) {
            // Consecutive unsent presses sharing one seal ride together up
            // to the broker's inline cap; later seals wait for their turn.
            const seal = head.seal;
            if (seal.proofOwed) {
                // The first proof only opens the retry window; any signal
                // between it and this send voids the cut. Reproving here
                // (never on exact byte retransmission) is mandatory.
                if (!proveSealContinuity(seal)) {
                    // This cut's fresh send was never admitted (the held
                    // segment came from a definitive refusal or an unsent
                    // catchup-parked press): drop it alone, keep the
                    // generation, and let later seals reprove in turn.
                    log(`omnitiler:world:inline-retry-unproven seal=${seal.foreground} recovery=seal-drop`);
                    dropSealAlone(seal, "retry-proof-unproven");
                    return;
                }
                log(`omnitiler:world:inline-retry-proven seal=${seal.foreground}`);
            }
            const batch: InlineIntent[] = [];
            for (const entry of pendingInline) {
                if (entry.seal !== seal || entry.sent) break;
                batch.push(entry);
                if (batch.length >= MAX_INLINE_COMMANDS) break;
            }
            if (batch.length === 0) {
                log("omnitiler:world:inline-batch-empty recovery=on-next-event");
                return;
            }
            sendCapture(null, state.focusChanges.cut(seal.prefix), batch[0]?.command.op ?? null, batch, seal);
            return;
        }
        const focusStart = state.focusChanges.mark();
        presentationDispatchReady = false;
        const observation = captureForDispatch();
        if (observation === null) {
            log("omnitiler:world:observe-invalid recovery=on-next-event");
            return;
        }
        // Only an exactly contiguous unsent unsealed head rides this fresh
        // observation, and only intents sharing its capacity-drain status:
        // a post-drain u2 never merges into a still-held u1.
        const drainedHead = head?.fullDrained === true;
        const batch: InlineIntent[] = [];
        for (const entry of pendingInline) {
            if (entry.seal !== undefined || entry.sent ||
                (entry.fullDrained === true) !== drainedHead) break;
            batch.push(entry);
            if (batch.length >= MAX_INLINE_COMMANDS) break;
        }
        const focusCut = state.focusChanges.freeze(observation, focusStart);
        sendCapture(observation, focusCut, batch[0]?.command.op ?? null, batch, null, crossing);
        } finally {
            dispatchActive = false;
        }
    }

    // One outstanding long-held WaitWorldWake for the current generation.
    // Re-arm FIRST on every terminal wait reply (before dispatching): the
    // server parks the new waiter (no epoch advance yet), then the capture
    // drains and the epoch wakes it again if work remains. The 25 s host
    // watchdog re-arms with the SAME cursor when the host kills a bound
    // call without a callback (errors never call back), so an external
    // command wakes the adapter with zero native events and a bound
    // deadline never triggers a handshake; only an unbound generation
    // rediscovers from the watchdog (a held generation stands down).
    // Single host-bound wait recovery chain: at most one live 25 s
    // timer; scheduling while one lives keeps the original deadline (never
    // overwritten). On fire, only an unbound generation rediscovers
    // (guarded against a duplicate in-flight discover); a held generation
    // stands down without a bound handshake (a held flag alone never
    // authorizes one); otherwise the wait re-arms. Discovery success clears
    // the hold and arms the wait, so the chain always terminates
    // host-deadline causally.
    const scheduleWaitRecovery = (): void => {
        if (stopped || waitRetryCancel !== null) {
            return;
        }
        waitRetryCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            waitRetryCancel = null;
            if (stopped || waitOutstanding) {
                return;
            }
            if (state.boundGen === null) {
                if (!discoverOutstanding) {
                    discover();
                }
                return;
            }
            if (waitHoldForDiscovery) {
                log("omnitiler:world:wait-recovery-held recovery=stand-down");
                return;
            }
            armWait();
        });
    };
    // Terminal reply of one wait call. The nonce plus generation fence
    // stale completions FIRST (a host-timeout recovery already re-armed
    // under a fresh nonce owns the slot; a late callback must neither
    // clear it nor re-arm beside it). Every later path re-arms for the
    // current generation unless a mismatch holds for rediscovery; misses
    // never dispatch (a lease is not work).
    const onWaitReply = (nonce: string, gen: string, reply: unknown): void => {
        if (stopped) {
            return;
        }
        if (nonce !== waitNonce || gen !== waitGen) {
            log("omnitiler:world:wait-stale recovery=ignore");
            return;
        }
        waitOutstanding = false;
        if (typeof reply !== "string") {
            log("omnitiler:world:wait-transport recovery=host-deadline");
            scheduleWaitRecovery();
            return;
        }
        if (utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
            log("omnitiler:world:wait-oversize recovery=host-deadline");
            scheduleWaitRecovery();
            return;
        }
        const parsed = parseWorldReply(reply);
        if (parsed === null) {
            if (isGenerationMismatch(reply)) {
                if (state.boundGen === gen) {
                    dropDeadGenerationIntents();
                    killPending("generation-mismatch");
                    waitHoldForDiscovery = true;
                    wakePendingCapture = false;
                    log("omnitiler:world:generation-mismatch recovery=rediscover");
                    discover();
                } else {
                    log("omnitiler:world:wait-stale recovery=rearm");
                    armWait();
                }
                return;
            }
            log("omnitiler:world:wait-malformed recovery=host-deadline");
            scheduleWaitRecovery();
            return;
        }
        if (isWorldRejection(parsed)) {
            if (parsed.kind === "generation-mismatch") {
                if (state.boundGen === gen) {
                    dropDeadGenerationIntents();
                    killPending("generation-mismatch");
                    waitHoldForDiscovery = true;
                    wakePendingCapture = false;
                    log("omnitiler:world:generation-mismatch recovery=rediscover");
                    discover();
                } else {
                    log("omnitiler:world:wait-stale recovery=rearm");
                    armWait();
                }
                return;
            }
            if (parsed.gen !== gen || parsed.gen !== state.boundGen || nonce !== waitNonce) {
                log("omnitiler:world:wait-stale recovery=host-deadline");
                scheduleWaitRecovery();
                return;
            }
            if (parsed.kind === "unknown-adapter") {
                // Our producer lifetime is not bound server-side: hold the
                // wait for a host-deadline rediscovery. Never touch the
                // active producer binding or re-arm against the stale one.
                waitHoldForDiscovery = true;
                log(`omnitiler:world:wait-rejected kind=${token(parsed.kind)} msg=${token(parsed.message)} recovery=host-deadline`);
                scheduleWaitRecovery();
                return;
            }
            // Any other in-band wait refusal carries no work: stand down to
            // the host chain (never an immediate re-arm of this call).
            log(`omnitiler:world:wait-rejected kind=${token(parsed.kind)} msg=${token(parsed.message)} recovery=host-deadline`);
            scheduleWaitRecovery();
            return;
        }
        if (!isWorldWaitReply(parsed)) {
            log("omnitiler:world:wait-malformed recovery=rearm");
            armWait();
            return;
        }
        const waitReply = parsed as WorldWaitReply;
        if (waitReply.gen !== state.boundGen || waitReply.gen !== gen || nonce !== waitNonce) {
            log("omnitiler:world:wait-stale recovery=rearm");
            armWait();
            return;
        }
        if (waitReply.outcome === "superseded") {
            // A newer registration replaced this waiter (possibly an
            // overlapping script): stand down to the host chain instead of
            // re-superseding the live owner. The deadline retry re-arms
            // exactly one wait.
            log("omnitiler:world:wait-superseded recovery=host-deadline");
            scheduleWaitRecovery();
            return;
        }
        if (waitReply.outcome === "lease") {
            // Idle server lease: the cursor is unchanged by construction.
            // A cursor that advanced anyway is a wake in disguise: adopt
            // it and drain.
            if (waitReply.cursor !== waitCursor) {
                waitCursor = waitReply.cursor;
                armWait();
                wakePendingCapture = true;
                void dispatch(false);
                return;
            }
            armWait();
            return;
        }
        // Wake: queued work can drain. Adopt the advanced cursor, re-arm
        // first for continuous coverage, then capture (owed when a flight
        // owns the wire). Reply cursors only advance on delivered wakes,
        // and the re-armed waiter parks (no epoch advance yet), so burst
        // work drains capture-by-capture with no hot loop.
        waitCursor = waitReply.cursor;
        armWait();
        wakePendingCapture = true;
        void dispatch(false);
    };

    function armWait(): void {
        if (stopped || waitOutstanding || waitHoldForDiscovery) {
            return;
        }
        if (state.boundGen === null || discoverOutstanding) {
            return;
        }
        const gen = state.boundGen;
        waitNonceCounter += 1;
        let rand = "0";
        try {
            rand = Math.floor(Math.random() * 0x100000000).toString(36);
        } catch (error) {
            void error;
            rand = "0";
        }
        const nonce = `wait-${waitNonceCounter.toString(36)}-${rand}`;
        waitNonce = nonce;
        waitGen = gen;
        waitOutstanding = true;
        const payload = buildWaitRequest(adapter!, gen, nonce, waitCursor);
        if (utf8ByteLength(payload) > WORLD_MAX_REQUEST_BYTES) {
            // Unreachable with bounded fields; fail closed without a loop.
            waitOutstanding = false;
            return;
        }
        let settled = false;
        waitWatchdogCancel = scheduleOnce(WAIT_HOST_DEADLINE_MS, () => {
            if (settled || stopped || nonce !== waitNonce) {
                return;
            }
            settled = true;
            waitOutstanding = false;
            waitWatchdogCancel = null;
            if (state.boundGen === null) {
                // Unbound: no wait to re-arm, rediscover instead
                // (guarded against a duplicate in-flight discover).
                log("omnitiler:world:wait-host-timeout recovery=rediscover");
                if (!discoverOutstanding) {
                    discover();
                }
                armWait();
                return;
            }
            if (waitHoldForDiscovery) {
                // Held for a superseded generation without fresh mismatch
                // proof: a held flag alone never authorizes a bound
                // handshake, so the wait stands down. The outstanding
                // discovery round (or a future mismatch proof on another
                // lane) owns recovery; event-driven captures still prove a
                // rotation through their own mismatch path.
                log("omnitiler:world:wait-host-timeout recovery=held-stand-down");
                return;
            }
            // Bound host deadline: the generation still holds, so the wait
            // ONLY re-arms with the same cursor. A bound wait timeout is
            // transport silence, never a handshake trigger: handshakes send
            // only while unbound or on generation-mismatch.
            log("omnitiler:world:wait-host-timeout recovery=rearm");
            armWait();
        });
        log(`omnitiler:world:wait nonce=${token(nonce)} nwinv=${state.currentInvalid} cursor=${token(waitCursor)}`);
        try {
            (callDbus as NonNullable<WorldEntryOverrides["callDbus"]>)(
                WORLD_DBUS_SERVICE, WORLD_DBUS_OBJECT, WORLD_DBUS_INTERFACE,
                WORLD_WAIT_METHOD, payload, (reply: unknown) => {
                    if (settled || stopped || nonce !== waitNonce) {
                        return;
                    }
                    settled = true;
                    const cancel = waitWatchdogCancel;
                    waitWatchdogCancel = null;
                    try {
                        cancel?.();
                    } catch (error) {
                        void error;
                    }
                    onWaitReply(nonce, gen, reply);
                },
            );
        } catch (error) {
            void error;
            settled = true;
            waitOutstanding = false;
            try {
                waitWatchdogCancel?.();
            } catch (discardError) {
                void discardError;
            }
            waitWatchdogCancel = null;
            log("omnitiler:world:wait-transport recovery=host-deadline");
            scheduleWaitRecovery();
        }
    }

    // Per-window homing subscriptions (approach2/5 native drag/send
    // adoption, pin ab7df7cc): `Window::outputChanged`, window
    // `desktopsChanged`, `Window::hiddenChanged` (src/window.h:590 at
    // pinned v6.7.4), and `Window::frameGeometryChanged` are WINDOW
    // signals; workspace `desktopsChanged`
    // is only count/order. External native output/membership/hidden/frame
    // changes are invisible to the workspace-only watermark, so every
    // tracked window subscribes all four homing signals; each schedules a
    // full world observe (no polling). Own-flight
    // echoes (synchronous emissions inside the wrapped setters above)
    // defer to the single post-apply observation instead; the actuated
    // window's closure/unsafe/disappearance still invalidates
    // immediately. Legacy workspace routes untouched.
    const windowHomingDetaches = new Map<object, Array<() => void>>();
    const onWindowHoming = (ref: object, signalName: string): (() => void) => {
        return (): void => {
            if (stopped) {
                return;
            }
            if (signalName !== "frameGeometryChanged") subjectGuard += 1;
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" &&
                (signalName === "frameGeometryChanged" || signalName === "outputChanged")) {
                try {
                    const win = focusEvidenceId(ref);
                    const frame = applyHostBase.readLiveRect(ref);
                    log(`omnitiler:world:trace ev=native-window-change win=${win ?? "-"} signal=${signalName} ` +
                        `out=${outputNameOf(readProp(ref, "output")) ?? "-"} ` +
                        `frame=${frame === null ? "-" : `${frame.x},${frame.y},${frame.w},${frame.h}`}`);
                } catch (error) {
                    void error;
                }
            }
            const membershipChange = signalName === "desktopsChanged";
            if (homingSuppressDepth > 0 && homingSuppressRef === ref) {
                // Same-flight own echo: closure/disappearance/unsafe
                // still invalidates immediately and stops apply; only
                // the live expected echo defers.
                let listed = true;
                try {
                    listed = applyHostBase.isStillListed(ref);
                } catch (error) {
                    void error;
                    listed = false;
                }
                if (!listed) {
                    onNativeInvalidation();
                    return;
                }
                try {
                    if (applyHostBase.readLiveSafety(ref) === null) {
                        onNativeInvalidation();
                        return;
                    }
                } catch (error) {
                    void error;
                    onNativeInvalidation();
                    return;
                }
                deferredOwnHoming = true;
                if (membershipChange) requestPresentationProof();
                return;
            }
            if (membershipChange) requestPresentationProof();
            if (crossingArrivals.size > 0 &&
                (signalName === "outputChanged" || membershipChange || signalName === "frameGeometryChanged")) {
                const win = applyHostBase.readWindowId?.(ref);
                const arrival = win == null ? undefined : crossingArrivals.get(win);
                if (arrival?.readyRef === null && !gestureActive() && provesCrossingArrival(ref, arrival)) {
                    arrival.readyRef = ref;
                    if (pendingInline.length === 0) cancelScheduledDispatch();
                }
            }
            onNativeInvalidation();
        };
    };
    const attachWindowHoming = (ref: object): void => {
        if (windowHomingDetaches.has(ref)) {
            return;
        }
        const detachesForWindow: Array<() => void> = [];
        for (const signalName of ["outputChanged", "desktopsChanged", "hiddenChanged", "minimizedChanged", "frameGeometryChanged"] as const) {
            try {
                const detach = connectSignal(readSignal(ref, signalName), onWindowHoming(ref, signalName));
                if (detach !== null) {
                    detachesForWindow.push(detach);
                }
            } catch (error) {
                void error;
            }
        }
        if (detachesForWindow.length > 0) {
            windowHomingDetaches.set(ref, detachesForWindow);
        }
    };
    const detachWindowHoming = (ref: object): void => {
        const owned = windowHomingDetaches.get(ref);
        if (owned === undefined) {
            return;
        }
        windowHomingDetaches.delete(ref);
        for (const detach of owned) {
            try {
                detach();
            } catch (error) {
                void error;
            }
        }
    };
    // Safe inventory reconciliation: enumerate the live inventory for
    // attach only (existing windows plus later additions). Removal
    // detaches by payload identity only; the removed payload's
    // properties are never read (its QObject may be dead).
    const reconcileWindowHomingAttach = (): void => {
        try {
            const fn = readProp(surface, "windowList");
            if (typeof fn !== "function") {
                return;
            }
            const list = decodeList(Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, []), 10000);
            if (list === null) {
                return;
            }
            for (const item of list) {
                if (typeof item === "object" && item !== null) {
                    attachWindowHoming(item as object);
                }
            }
        } catch (error) {
            void error;
        }
    };
    // Subscribe to workspace native signals: every invalidation
    // advances CURRENT obs synchronously, before debounce.
    // Event-driven only; no polling.
    const attach = (name: string, handler: (payload?: unknown) => void): void => {
        try {
            const detach = connectSignal(readSignal(surface, name), handler);
            if (detach !== null) {
                detaches.push(detach);
                return;
            }
        } catch (error) {
            void error;
        }
        subjectSignalsCovered = false;
        subjectGuard += 1;
    };
    const attachVariadic = (name: string, handler: (...args: Array<unknown>) => void): void => {
        try {
            const detach = connectSignal(readSignal(surface, name), handler as (payload?: unknown) => void);
            if (detach !== null) {
                detaches.push(detach);
                return;
            }
        } catch (error) {
            void error;
        }
        subjectSignalsCovered = false;
        state.focusChanges.interrupt();
        subjectGuard += 1;
    };
    const onCurrentDesktopChanged = (...args: Array<unknown>): void => {
        if (stopped) {
            return;
        }
        subjectGuard += 1;
        signalDepth += 1;
        try {
        const serial = ++focusSignalSerial;
        const scope = viewFocusScope;
        if (scope?.kind === "view" && isOwnViewEcho(args)) {
            const views = scope.legacyEcho ? readNativeViews() : [{ out: scope.out, native: scope.ws }];
            if (serial === focusSignalSerial && views !== null) {
                for (const evidence of scope.viewEvidence) state.focusChanges.leaveUnproved(evidence);
                scope.viewEvidence = views.map((view) => state.focusChanges.record({ kind: "view", ...view }, true));
                deferredOwnViewFocus = true;
                requestPresentationProof();
                return;
            }
        }
        const out = args.length === 3 ? outputNameOf(args[2]) : null;
        const native = args.length === 3 ? desktopIdOf(args[1]) : null;
        const views = out !== null && native !== null ? [{ out, native }]
            : args.length === 1 ? readNativeViews() : null;
        if (views === null || serial !== focusSignalSerial) {
            state.focusChanges.gap();
        } else {
            for (const view of views) {
                state.focusChanges.record({ kind: "view", ...view });
            }
        }
        requestPresentationProof();
        onNativeInvalidation();
        } finally {
            signalDepth -= 1;
        }
    };
    const onWindowActivated = (...args: Array<unknown>): void => {
        if (stopped) {
            return;
        }
        if (hoverMotionEnabled) syncCursorMotionSubscription();
        subjectGuard += 1;
        signalDepth += 1;
        try {
        const serial = ++focusSignalSerial;
        const scope = viewFocusScope;
        if (scope !== null && (isOwnFocusActivation(args) || isOwnViewActivation(args)) && serial === focusSignalSerial) {
            const win = scope.kind === "view" ? scope.activatedId : scope.win;
            if (scope.activationEvidence !== null) state.focusChanges.leaveUnproved(scope.activationEvidence);
            scope.activationEvidence = state.focusChanges.record({ kind: "foreground", win }, true);
            deferredOwnViewFocus = true;
            requestPresentationProof();
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.noteFocusActivation("own", scope.kind, serial, args.length, win);
            }
            return;
        }
        const win = focusEvidenceId(args[0]);
        if (serial !== focusSignalSerial) {
            state.focusChanges.gap();
        } else {
            state.focusChanges.record({ kind: "foreground", win });
        }
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            worldTraceProbes.get(state)?.noteFocusActivation("unproved", scope?.kind, serial, args.length, win);
        }
        requestPresentationProof();
        onNativeInvalidation();
        } finally {
            signalDepth -= 1;
        }
    };
    for (const name of ["windowAdded", "desktopsChanged", "screensChanged", "activeScreenChanged"] as const) {
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" && name === "windowAdded") {
            // Admission truth lives on the invalidation handler: the probe
            // records the added window BEFORE the synchronous invalidation
            // (and its real debounce arm) runs. No synthetic start is
            // emitted here; only actual scheduleDispatch arms log start.
            attach(name, (added) => {
                subjectGuard += 1;
                if (typeof added === "object" && added !== null) {
                    worldTraceProbes.get(state)?.noteAdded(added);
                }
                onNativeInvalidation();
            });
        } else {
            attach(name, () => {
                if (name === "desktopsChanged" && ownRosterEcho()) {
                    requestPresentationProof();
                    return;
                }
                subjectGuard += 1;
                if (name === "desktopsChanged") requestPresentationProof();
                onNativeInvalidation();
            });
        }
    }
    attachVariadic("windowActivated", onWindowActivated);
    attachVariadic("currentDesktopChanged", onCurrentDesktopChanged);
    // Explicit close retention (D5): windowRemoved only arms the close
    // tracker; the payload is never read (its QObject may be dead). The
    // next provably complete full inventory promotes cached ids absent
    // there to the explicit closed list until the exact frozen close token
    // retires at bound ready incorporation for that generation and source
    // (never a blanket accepted reply; core treats bare absence as minimize,
    // never close). Unreadable inventories still invalidate; they never fabricate ids.
    try {
        const detach = connectSignal(readSignal(surface, "windowRemoved"), (removed) => {
            subjectGuard += 1;
            // Detach by object identity only; never read the payload's
            // properties (its QObject may be dead).
            if (typeof removed === "object" && removed !== null) {
                detachWindowHoming(removed as object);
            }
            try {
                closeTracker.noteRemovedEvent();
            } catch (error) {
                void error;
            }
            onNativeInvalidation();
        });
        if (detach !== null) {
            detaches.push(detach);
        } else {
            subjectSignalsCovered = false;
        }
    } catch (error) {
        void error;
        subjectSignalsCovered = false;
    }
    // New windows attach homing on arrival (idempotent per object
    // identity); the workspace windowAdded invalidation above still
    // schedules the observe. Late inventory additions reconcile here
    // when the payload is absent.
    try {
        const detach = connectSignal(readSignal(surface, "windowAdded"), (added) => {
            if (typeof added === "object" && added !== null) {
                attachWindowHoming(added as object);
            } else {
                reconcileWindowHomingAttach();
            }
        });
        if (detach !== null) {
            detaches.push(detach);
        } else {
            subjectSignalsCovered = false;
        }
    } catch (error) {
        void error;
        subjectSignalsCovered = false;
    }
    reconcileWindowHomingAttach();
    try {
        const detachPerOutput = connectPerOutputDesktopNotify(surface, optionsSource, () => {
            if (stopped || offeredNativePerOutput === null) return;
            const status = perOutputDesktopStatus(surface, optionsSource);
            if ((status === "enabled") === offeredNativePerOutput) {
                notePerOutputStatus(status);
                return;
            }
            discover(status);
        });
        if (detachPerOutput !== null) detaches.push(detachPerOutput);
        if (typeof optionsSource === "object" && optionsSource !== null) {
            // Startup-consumed drift note: workspaceMode and
            // shortcutProfile never re-read for behavior here. Drift is
            // restart-required, never adopted; live settings (gaps,
            // same-axis, refill, born-maximized, default-tiling) re-resolve
            // per dispatch independently.
            const onConfigChanged = (): void => {
                try {
                    overrides.onTraySnapshotResync?.();
                } catch (error) {
                    void error;
                }
                try {
                    const drifted = settings.checkStartupDrift();
                    if (drifted.length > 0) {
                        log(`omnitiler:world:config-reloaded stage=restart-required keys=${drifted.join(",")}`);
                    }
                } catch (error) {
                    void error;
                }
                // Steady-state settings: changed live values bump the
                // revision and ride the discovery method; unchanged
                // snapshots (including restart-only drift, which is never
                // adopted) send nothing.
                try {
                    sendSettings("config-changed", false);
                } catch (error) {
                    void error;
                }
                onNativeInvalidation();
            };
            const detach = connectSignal(readSignal(optionsSource, "configChanged"), onConfigChanged);
            if (detach !== null) {
                detaches.push(detach);
            }
        }
    } catch (error) {
        void error;
    }

    // Authenticated generation discovery on start; restart/poison paths
    // re-enter through the generation-mismatch branch above. No null-gen
    // seed: hydration starts only after the real generation binds (the
    // dispatch gate seeds intent + preimage + recovery then). A degraded
    // store disables only native lanes; ordinary tiling stays usable.
    if (state.boundGen !== null) {
        intentStore.seed(state.boundGen);
        nativeRecovery.seed(state.boundGen);
    }
    discover();
    log(`omnitiler:world:ready ${state.describeForLog()} source=${resolveSourceRev()}`);

    void WORLD_MAX_REPLY_BYTES;

    const activeWindowRef = (): object | null => {
        const id = activeWindowId();
        return id === null ? null : liveRefById(id);
    };

    // Synchronous native state toggles (float/sticky/maximize/fullscreen)
    // live in world-native; created here once every accessor they close
    // over is defined. Shortcut registration follows: shortcut names to
    // world commands, callbacks resolving at press time.
    const native = createWorldNativeToggles({
        surface,
        log,
        token,
        readProp,
        shortcutFailed,
        submitCommand,
        submitSettledCommand: submitCommandInner,
        invalidate: () => {
            state.invalidate();
        },
        scheduleDispatch,
        isWorldBusy: () => state.inFlight !== null || pendingInline.length > 0 ||
            captureReplay !== null || queueFullDrain !== null || ownScopeDepth !== 0 || sealResetRequired,
        pressIsCurrent,
        useSealedFloat: () => registeredPress !== null,
        isFloating: (win) => floatingIds.has(win),
        activeWindowId,
        activeWindowRef,
        liveRefById,
        readLiveRect: (ref) => {
            try {
                const g = readProp(ref, "frameGeometry") as Record<string, unknown> | undefined;
                if (typeof g !== "object" || g === null) {
                    return null;
                }
                const x = g["x"];
                const y = g["y"];
                const w = g["width"] !== undefined ? g["width"] : g["w"];
                const h = g["height"] !== undefined ? g["height"] : g["h"];
                if (typeof x !== "number" || typeof y !== "number" || typeof w !== "number" || typeof h !== "number") {
                    return null;
                }
                return { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) };
            } catch (error) {
                void error;
                return null;
            }
        },
    });
    // Deferred B9 attempt lifetime: any terminal report failure ends the
    // attempt narrowly (no retry, no replay); a later explicit press may
    // retry. Stale replies are excluded (no report arrived; the boundary
    // report is still ahead and its guards decide). `native` is declared
    // above; every call runs after initialization.
    function killPending(cause: string): void {
        try {
            native.cancelPendingUnfloat(cause);
        } catch (error) {
            void error;
        }
    }
    function pollPendingUnfloat(fresh: WorldObservation): void {
        try {
            native.pollPendingUnfloat(fresh, gestureActive());
        } catch (error) {
            void error;
        }
    }

    // Newer explicit input supersedes the deferred B9 attempt from here
    // on (all command traffic flows through the hooked submitCommand
    // above; the native toggles below cancel explicitly).
    cancelPendingForNewerInput = (): void => {
        try {
            native.cancelPendingUnfloat("newer-input");
        } catch (error) {
            void error;
        }
    };
    registerWorldShortcuts({
        readProp,
        isDirection,
        shortcutFailed,
        submitCommand,
        runRegisteredPress,
        submitCatalogMove,
        submitOutputSend,
        submitMigration,
        submitFloat: (label) => native.submitFloat(label),
        activeOutputName,
        activeWindowId,
        activeWindowRef: () => {
            const raw = readProp(surface, "activeWindow");
            return typeof raw === "object" && raw !== null ? raw : null;
        },
        currentScopeId,
        registerShortcutFn: overrides.registerShortcutFn,
        readSameAxisMove: () => settings.readSameAxisLive(),
        readResizeSignature: () => route.resizeSignature(),
    });
    if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1" && devFixtureControlsEnabled) {
        const registerDev = overrides.registerShortcutFn ?? ((() => {
            try {
                const fn: unknown = registerShortcut;
                return typeof fn === "function"
                    ? (fn as (name: string, text: string, sequence: string, callback: () => void) => boolean)
                    : undefined;
            } catch (error) {
                void error;
                return undefined;
            }
        })());
        if (registerDev !== undefined) {
            const tryRegisterDev = (name: string, text: string, callback: () => void): void => {
                try {
                    registerDev(name, text, "", callback);
                } catch (error) {
                    void error;
                }
            };
            tryRegisterDev("omnitiler-dev-omit-next-gesture-ingress", "Dev: Omit next gesture ingress", () => {
                if (stopped) {
                    return;
                }
                devOmitNextGestureIngress = true;
                log(`omnitiler:world:trace ev=dev-omit-gesture-ingress state=armed gen=${diagOpaqueId(state.boundGen)}`);
            });
            tryRegisterDev("omnitiler-dev-skip-next-preview-reply", "Dev: Skip next preview reply", () => {
                if (stopped) {
                    return;
                }
                devSkipNextPreviewReply = true;
                log(`omnitiler:world:trace ev=dev-skip-preview-reply state=armed gen=${diagOpaqueId(state.boundGen)}`);
            });
            tryRegisterDev("omnitiler-dev-skip-next-world-reply", "Dev: Skip next world reply", () => {
                if (stopped) {
                    return;
                }
                devSkipNextWorldReply = true;
                log(`omnitiler:world:trace ev=dev-skip-world-reply state=armed gen=${diagOpaqueId(state.boundGen)}`);
            });
            tryRegisterDev("omnitiler-dev-hold-next-capture-ack", "Dev: Hold next capture ACK", () => {
                if (stopped) {
                    return;
                }
                devHoldNextCaptureAck = true;
                log(`omnitiler:world:trace ev=dev-hold-capture-ack state=armed gen=${diagOpaqueId(state.boundGen)}`);
            });
            tryRegisterDev("omnitiler-dev-release-held-capture-ack", "Dev: Release held capture ACK", () => {
                if (stopped) {
                    return;
                }
                const held = devHeldCaptureAck;
                if (held === null) {
                    log(`omnitiler:world:trace ev=dev-hold-capture-ack state=release-empty gen=${diagOpaqueId(state.boundGen)}`);
                    return;
                }
                devHeldCaptureAck = null;
                if (state.inFlight !== held.flight || state.inFlight.source !== held.source) {
                    log(`omnitiler:world:trace ev=dev-hold-capture-ack state=release-stale gen=${diagOpaqueId(held.gen)} req=${diagOpaqueId(held.source)}`);
                    return;
                }
                log(`omnitiler:world:trace ev=dev-hold-capture-ack state=released gen=${diagOpaqueId(held.gen)} req=${diagOpaqueId(held.source)}`);
                held.resume();
            });
        }
    }

    return {
        stop: () => {
            stopped = true;
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                clearDevFixtureControls("stop");
            }
            // Intent store teardown: drop seed/write rounds so late
            // callbacks no-op on the fence; the map itself needs no I/O.
            try {
                intentStore.stop();
            } catch (error) {
                void error;
            }
            // Preimage/recovery teardown: drop seed/write rounds so late
            // callbacks no-op on the fence; the recovery map is dropped.
            try {
                nativePreimageStore.stop();
            } catch (error) {
                void error;
            }
            try {
                nativeRecovery.stop();
            } catch (error) {
                void error;
            }
            try {
                nativeExecutor.stop();
            } catch (error) {
                void error;
            }
            // Wait teardown: cancel the host watchdog and any
            // host-deadline retry, drop the owed wake, and release the
            // outstanding slot so late callbacks no-op on the fence.
            waitOutstanding = false;
            waitHoldForDiscovery = false;
            wakePendingCapture = false;
            // Settings teardown: drop the outstanding send and its timer so
            // late callbacks and timeouts no-op on the fence; nothing after
            // stop may settle, dirty, or redispatch settings.
            settingsDirty = false;
            pendingSettings = null;
            settingsAcceptedGen = null;
            settingsAcceptedRev = null;
            try {
                settingsTimeoutCancel?.();
            } catch (error) {
                void error;
            }
            settingsTimeoutCancel = null;
            try {
                waitWatchdogCancel?.();
            } catch (error) {
                void error;
            }
            waitWatchdogCancel = null;
            cancelWaitRecovery();
            cancelDiscoverChain();
            cancelEffectRecovery();
            // Presentation subscriber teardown: drop in-flight reads and
            // clear the native paint so no stale shapes survive the entry.
            try {
                presentationSubscriber.stop();
            } catch (error) {
                void error;
            }
            // Effect-facts teardown: drop the held waiter slot so a late
            // facts callback no-ops on the fence; the pending native call
            // (if any) completes into a cleared slot.
            effectWaiterOutstanding = false;
            effectWaiterGen = null;
            lastKnownEffectInstance = null;
            setEffectSnapshot(null);
            try {
                effectWatchdogCancel?.();
            } catch (error) {
                void error;
            }
            effectWatchdogCancel = null;
            // Gesture-facts teardown: drop the held waiter slot so a late
            // facts callback no-ops on the fence; unacked terminals and
            // outstanding acks drop with the entry (no ack after stop).
            gestureWaiterOutstanding = false;
            gestureWaiterGen = null;
            gestureTerminalPending = null;
            gestureSnapshot = null;
            gestureBoundAssoc = null;
            dropFollowup = null;
            clearGestureAck();
            clearTerminalCaptureRetry();
            lastResolvedCaptureSource = null;
            try {
                gestureWatchdogCancel?.();
            } catch (error) {
                void error;
            }
            gestureWatchdogCancel = null;
            cancelGestureRecovery();
            // Per-window homing teardown first so no stale window
            // callback can fire after stop; workspace detaches below
            // are idempotent and also release the per-window set.
            for (const owned of windowHomingDetaches.values()) {
                for (const detach of owned) {
                    try {
                        detach();
                    } catch (error) {
                        void error;
                    }
                }
            }
            windowHomingDetaches.clear();
            crossingArrivals.clear();
            deferredOwnHoming = false;
            deferredOwnViewFocus = false;
            viewFocusScope = null;
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                worldTraceProbes.get(state)?.stop();
                worldTraceProbes.delete(state);
            }
            // Teardown drops unsent inline intents and any held drain: no
            // post-stop dispatch may carry them, and later presses refuse
            // on `stopped`.
            pendingInline.length = 0;
            queueFullDrain = null;
            flightBatches.clear();
            intentPendingApply = null;
            captureReplay = null;
            cancelScheduledDrain();
            if (dispatchTimerCancel !== null) {
                try {
                    dispatchTimerCancel();
                } catch (error) {
                    void error;
                }
                dispatchTimerCancel = null;
            }
            try {
                native.cancelPendingUnfloat();
            } catch (error) {
                void error;
            }
            setHoverMotionEnabled(false);
            for (const detach of detaches.splice(0)) {
                try {
                    detach();
                } catch (error) {
                    void error;
                }
            }
        },
        requestFocus: (direction) => {
            if (!isDirection(direction)) {
                shortcutFailed("focus");
                return;
            }
            // Command-only: floating/sticky subjects route the same
            // direction-only command; the core owns the float lattice.
            // Raw desktop foreground (desktopWindow===true) always encodes
            // the empty subject, even when the scope-filtered id is
            // non-null. Genuine nofocus (no live active window at all)
            // also files the explicit empty marker. Any other foreground
            // with a null filtered id refuses; a non-null filtered id on
            // a normal foreground retains its managed subject.
            let rawActive: unknown = null;
            try {
                rawActive = readProp(surface, "activeWindow");
            } catch (error) {
                void error;
                rawActive = null;
            }
            const hasRawForeground = typeof rawActive === "object" && rawActive !== null;
            let isDesktopForeground = false;
            if (hasRawForeground) {
                try {
                    isDesktopForeground = readProp(rawActive as object, "desktopWindow") === true;
                } catch (error) {
                    void error;
                    isDesktopForeground = false;
                }
            }
            if (isDesktopForeground) {
                const cmd = cmdFocusDirectional("", direction);
                if (cmd === null || !submitCommand(cmd, "focus")) {
                    shortcutFailed("focus");
                }
                return;
            }
            const w = activeWindowId();
            if (w === null) {
                if (hasRawForeground) {
                    shortcutFailed("focus");
                    return;
                }
                const cmd = cmdFocusDirectional("", direction);
                if (cmd === null || !submitCommand(cmd, "focus")) {
                    shortcutFailed("focus");
                }
                return;
            }
            const cmd = cmdFocusDirectional(w, direction);
            if (cmd === null || !submitCommand(cmd, "focus")) {
                shortcutFailed("focus");
            }
        },
        requestMove: (direction) => {
            if (!isDirection(direction)) {
                shortcutFailed("move");
                return;
            }
            // Command-only: floating/sticky subjects route the same
            // direction-only command; the core owns half-snap geometry.
            const w = activeWindowId();
            if (w === null) {
                shortcutFailed("move");
                return;
            }
            const cmd = cmdMoveDirectional(w, direction, settings.readSameAxisLive());
            if (cmd === null || !submitCommand(cmd, "move")) {
                shortcutFailed("move");
            }
        },
        requestResize: (direction, mode) => {
            const w = activeWindowId();
            if (w === null || !isDirection(direction) || (mode !== "inwards" && mode !== "outwards")) {
                shortcutFailed("resize");
                return;
            }
            const cmd = cmdResize(w, direction, mode, route.nextResizePress(w, direction, mode));
            if (cmd === null || !submitCommand(cmd, "resize")) {
                shortcutFailed("resize");
            }
        },
        requestToggleOrientation: () => {
            const w = activeWindowId();
            if (w === null || !submitCommand(cmdToggleOrientation(w), "toggle-orientation")) {
                shortcutFailed("toggle-orientation");
            }
        },
        requestFloat: () => {
            native.submitFloat("float");
        },
        // Sticky/fullscreen/maximize route Planner toggle commands;
        // the core owns the verdict and the accepted state rows drive
        // the single native executor (no direct native setters here).
        requestSticky: () => {
            const id = activeWindowId();
            if (id === null) {
                shortcutFailed("sticky");
                return;
            }
            if (!submitCommand(cmdToggleSticky(id), "sticky")) {
                shortcutFailed("sticky");
            }
        },
        requestMaximize: () => {
            const id = activeWindowId();
            if (id === null) {
                shortcutFailed("maximize");
                return;
            }
            try {
                native.cancelPendingUnfloat("newer-input");
            } catch (error) {
                void error;
            }
            if (!submitCommand(cmdToggleMaximize(id), "maximize")) {
                shortcutFailed("maximize");
            }
        },
        requestFullscreen: () => {
            const id = activeWindowId();
            if (id === null) {
                shortcutFailed("fullscreen");
                return;
            }
            if (!submitCommand(cmdToggleFullscreen(id), "fullscreen")) {
                shortcutFailed("fullscreen");
            }
        },
        requestWorkspaceSelect: (index) => {
            // Neutral selection: core resolves the output cursor-first.
            if (!Number.isInteger(index)) {
                shortcutFailed("workspace-select");
                return;
            }
            const n = index as number;
            const cmd = n === 0 ? cmdSelectTrailing(null) : cmdSelectNumbered(null, n);
            if (cmd === null || !submitCommand(cmd, "workspace-select")) {
                shortcutFailed("workspace-select");
            }
        },
        requestWorkspaceMove: (index, follow) => {
            if (!Number.isInteger(index)) {
                shortcutFailed("workspace-move");
                return;
            }
            submitCatalogMove("workspace-move", index as number, follow !== false);
        },
        requestWorkspacePrevious: () => {
            if (!submitCommand(cmdSelectPrevious(null), "workspace-previous")) {
                shortcutFailed("workspace-previous");
            }
        },
        requestWorkspaceRelative: (delta) => {
            const cmd = delta !== -1 && delta !== 1 ? null : cmdSelectRelative(null, delta);
            if (cmd === null || !submitCommand(cmd, "workspace-relative")) {
                shortcutFailed("workspace-relative");
            }
        },
        requestWorkspaceRelativeMove: (delta, follow) => {
            const w = activeWindowId();
            const cmd = w === null || (delta !== -1 && delta !== 1)
                ? null
                : cmdSendRelative(w, implicitSource("home-then-action"), delta, follow !== false);
            if (cmd === null || !submitCommand(cmd, "workspace-relative-move")) {
                shortcutFailed("workspace-relative-move");
            }
        },
        requestSendToOutput: (direction, follow) => {
            if (!isDirection(direction) || !submitOutputSend(direction, follow !== false)) {
                shortcutFailed("send-to-output");
            }
        },
        requestWorkspaceMigrate: (direction) => {
            if (!isDirection(direction) || !submitMigration(direction)) {
                shortcutFailed("migrate");
            }
        },
        getWorkspaceTilingSnapshot: () => getWorkspaceTilingSnapshot(),
        requestWorkspaceTilingToggle: () => {
            const out = activeOutputName();
            const scope = currentScopeId();
            if (out === null || out === "" || scope === "") {
                shortcutFailed("toggle-workspace-tiling");
                return;
            }
            if (!submitCommand(cmdToggleWorkspaceTiling(out, scope), "toggle-workspace-tiling")) {
                shortcutFailed("toggle-workspace-tiling");
            }
        },
    };
}
