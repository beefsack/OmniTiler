// Safe actuation of a full desired snapshot (D2/D3): per-property diffs
// against the latest actual host observation, with safety, gesture,
// lifetime, and freshness rechecked immediately before every setter and
// during apply. Canonical allocation versus effective frames, bounded triple
// clamp reassertions, no authority over game/excluded/overlay rows, float
// sends as membership without frame writes, and the retained focus request
// spent before dispatch and never repeated.
//
// Identity rule: membership/view actuation reports under the stable
// core transfer operation id (`reply.transfers[].op`, `op-<cmdSeq>`)
// exactly, never an invented `send-<win>`/`view-<win>` token, so raw
// attempts correlate to the retained core target. Every dispatched
// transfer/view/float/clear/focus operation is recorded BEFORE the
// native setter and never repeats this generation; read-back proof rides
// the next report as raw mechanical facts (a setter boolean alone is
// never proof). The core owns every outcome: this loop records facts,
// never verdicts. Throws and partial writes stay ambiguous; proven
// refusal needs fresh proof that nothing happened plus an explicit
// native refusal. External input that demonstrably moved the subject
// elsewhere holds without re-actuation; the core settles supersession
// from the fresh native facts.

import type { ObservedWindow, WorldObservation } from "./world-observe";
import { type WorldReply, type WorldReplyTransfer, type WorldReplyWindow, type WorldReplyResult, type FrameSetter, type WorldMemberRef, type WorldViewRef, type FocusCalledReason, type FocusNoCallReason, type WorldAfterShown, type WorldArrivalBracket, type WorldVisibilitySample, type WorldFocusRequest } from "../../ts/world-client/src/index";
import { compareU64, isCanonicalU64, isOpaqueId } from "../../ts/world-client/src/index";
import { WorldAdapterState, type FocusRequestRecord } from "./world-state";

declare const __OMNITILER_TRACE__: string | undefined;

// In-flight synchronous automatic maximize-clear keys per adapter state,
// preventing reentrant double-invocation while clearMaximized runs.
// Uses Map (deleted when empty) to avoid QV4 WeakMap.set hazard.

// Bounded diagnostic cache (avoid WeakMap due to the QV4 WeakMap.set crash
// hazard observed on asynchronous reply trace paths).
let focusTraceLast: Map<WorldAdapterState, { record: FocusRequestRecord | null; key: string }>;
if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
    focusTraceLast = new Map();
}

function traceFocusEval(
    env: ApplyEnv,
    focusReq: WorldFocusRequest,
    decision: "deferred" | "equality" | "no-call" | "called",
    reason: string,
): void {
    if (env.isDebugEnabled !== undefined && !env.isDebugEnabled()) {
        return;
    }
    const record = env.state.focusCurrent;
    const cmdSeq = focusReq.cmdSeq ?? "-";
    const key = `${env.reply.gen}\u0000${focusReq.id}\u0000${focusReq.kind === "window" ? focusReq.target : "-"}\u0000${focusReq.rev}\u0000${focusReq.cause}\u0000${cmdSeq}\u0000${decision}\u0000${reason}`;
    const prev = focusTraceLast.get(env.state);
    if (record !== null && prev !== undefined && prev.record === record && prev.key === key) {
        return;
    }
    focusTraceLast.delete(env.state);
    while (focusTraceLast.size >= 8) {
        const oldest = focusTraceLast.keys().next();
        if (oldest.done) {
            break;
        }
        focusTraceLast.delete(oldest.value as WorldAdapterState);
    }
    focusTraceLast.set(env.state, { record, key });
    try {
        env.log(
            `omnitiler:world:trace ev=focus-eval gen=${env.reply.gen} req=${env.reply.req} rev=${env.reply.rev} obs=${env.reply.obs} ` +
            `id=${focusReq.id} target=${focusReq.kind === "window" ? focusReq.target : "-"} issuingRev=${focusReq.rev} cause=${focusReq.cause} ` +
            `cmdSeq=${cmdSeq} decision=${decision} reason=${reason}`,
        );
    } catch (error) {
        void error;
    }
}

export interface AwaitingCrossingArrival {
    readonly win: string;
    readonly op: string;
    readonly out: string;
    readonly ws: string;
    readonly native: string;
}

export interface ApplyEnv {
    state: WorldAdapterState;
    observation: WorldObservation;
    reply: WorldReply;
    // On the shared slot route, native lifecycle comes exclusively from
    // the roster publication. The runner invokes the same focus consumer
    // only after proving that plan's membership and selector dependencies.
    runRoster?: (focus: (
        request: WorldFocusRequest,
        resolve: (out: string, logical: string) => string | null,
    ) => boolean, memberArrived: (win: string, out: string, native: string) => boolean, result: ApplyResult) => void;
    // Local native-invalidation fence sampled at dispatch (the capture
    // flight watermark): mid-apply invalidation compares against this, so
    // native input landing mid-apply stops remaining unsafe writes. Never
    // the broker-owned obs.
    dispatchWatermark: string;
    // Terminal positional result for the inline intent this capture
    // carried (same-reply inlineResults, never a separate take lane):
    // migration source provenance when it names this transfer's
    // target, else the paired refill child or observed homing decides.
    // Never member authority: the desired rows homed at the target decide
    // the member set. Null when the snapshot alone is the outcome.
    takeResult: WorldReplyResult | null;
    log: (message: string) => void;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    isDebugEnabled?: () => boolean;
    // Native setters through public KWin state only.
    isStillListed: (ref: object) => boolean;
    // Production pass-local roster index brackets: applyWorldReply
    // opens one pass around the whole apply (roster callbacks included)
    // and closes it on every exit. The host scopes its index to roster
    // reads only, within mutation-free segments between native setters;
    // ordinary listing fences keep their original fresh enumeration.
    // Absent on offline doubles, where every read enumerates fresh.
    beginWindowListPass?: () => void;
    endWindowListPass?: () => void;
    // Fresh exact native foreground id for focus pre/post correlation:
    // the live active window translated through the stable internalId, or
    // null when unreadable/absent (unknown, never a guess). Optional only
    // for offline doubles (unknown); production always provides it.
    readActiveWindowId?: () => string | null;
    // Production exact foreground sample also reconciles the continuous
    // capture evidence. A mismatch records a gap and invalidates the reply.
    readFocusEvidence?: (view?: { out: string; native: string | null }) => string | null;
    // Fresh exact native id for one live ref (the internalId CONSTANT
    // source, normalized), or null when unreadable. Optional only for
    // offline doubles; production always provides it. Lets arrival
    // sampling bind the expected subject id to the ref's actual lifetime
    // instead of trusting the listing alone.
    readWindowId?: (ref: object) => string | null;
    readLiveRect: (ref: object) => { x: number; y: number; w: number; h: number } | null;
    readLiveMembership: (ref: object) => { out: string; ws: string } | null;
    // Provable pinned membership for the focus lane only: a window the
    // host proves `onAllDesktops: true` with a decoded EMPTY native
    // desktop list, homed on the returned output. Null for every other
    // shape (non-empty/unreadable desktops, unproven pin, unknown
    // output). Optional only for offline doubles (unproven, never a
    // guess); production always provides it. Never a membership grant
    // for geometry, transfer, or generic arrival proof.
    readLivePinnedMembership?: (ref: object) => { out: string } | null;
    // Native overlay lifetime recheck immediately before a setter: null
    // (unreadable) fails closed with a narrow hold. Defined booleans must
    // match the observation.
    readLiveSafety: (ref: object) => {
        minimized: boolean | null;
        fullscreen: boolean | null;
        maximized: boolean | null;
        sticky: boolean | null;
    } | null;
    // Narrow synchronous visibility facts for arrival brackets: RAW
    // native minimized plus RAW native hostHidden (`m_hidden`, distinct
    // from minimized) plus the frame-centre `workspace.windowAt(point,
    // -1)` shown witness. Visible is false only on proven
    // minimized||hostHidden, true only on a positive hit-test naming the
    // exact listed live lifetime, else null (absence or unreadability,
    // never a shown verdict). Optional only for offline doubles
    // (unknown); production always provides it.
    readLiveVisibility?: (ref: object) => {
        minimized: boolean | null;
        hostHidden: boolean | null;
        visible: boolean | null;
    } | null;
    setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => boolean;
    setMembership: (ref: object, wsNativeId: string, wsRef: object | null) => boolean;
    sendToOutput: (ref: object, outRef: object | null) => boolean;
    // A scheduling hint, never an actuation grant: the native output
    // setter accepted an ordinary commanded crossing that has not arrived.
    awaitCrossingArrival?: (arrival: AwaitingCrossingArrival) => void;
    resolveOutput: (out: string) => object | null;
    resolveDesktop: (ws: string) => object | null;
    // Migration/refill views require output-specific actuation even if a
    // reply is inconsistent with the connection's selector capability.
    switchView: (desktopRef: object, outRef: object, requiresPerOutput?: boolean) => boolean;
    // KWin 6.7 void creation (workspace_wrapper.h, virtualdesktops.cpp):
    // required zero-based position in [0, count] plus name, returns
    // nothing. Proof comes only from fresh complete enumeration
    // (listDesktops) - same-turn for the causal id, or the first
    // successful later readback completing a deferred receipt,
    // uncorrelated - never a return value.
    createDesktop: (position: number, name: string) => void;
    noteCreationReadback?: (op: string | null, ws: string | null, native: string) => void;
    // Fresh complete native inventory for creation proof (id plus native
    // name per desktop). Null when unreadable or incomplete: hold, never
    // guess. Optional only for offline doubles; production always
    // provides it.
    listDesktops?: () => Array<{ readonly id: string; readonly name: string }> | null;
    // Friendly rename of a newly-created exactly-attributed desktop
    // (`VirtualDesktop.name` WRITE `setName` at pinned v6.7.5): attempted
    // only on the proven bound native while it still carries its logical
    // token name, best-effort after the binding is stored. A missing
    // capability, a failed write, or a failed read-back never loses the
    // id-based binding and never re-creates. Optional only for offline
    // doubles; production always provides it.
    renameDesktop?: (nativeId: string, name: string) => boolean;
    removeDesktop: (nativeId: string) => boolean;
    focusWindow: (ref: object, target?: { win: string; out: string; ws: string; view: string }) => boolean;
    // Exact KWin nonactivating maximize clear (`setMaximize(false, false)`
    // through the Q_INVOKABLE, never a fake `maximized` property): returns
    // the native boolean; throws propagate so the apply loop records the
    // truthful setter. The caller proves through the `maximizeMode`
    // readback. Optional only for offline doubles; production always
    // provides it. Absent means hold with no attempt and no spend.
    clearMaximized?: (ref: object) => boolean;
    desktopOccupants: (nativeId: string) => { total: number; readable: boolean };
    desktopVisible: (nativeId: string) => boolean | null;
    // Per-output live view (6.7): the current desktop id actually shown on
    // exactly `out`, or null when unreadable. Follow/view/migration proof
    // must use this (target output exact), never any-output visibility: a
    // desktop visible on the wrong output proves nothing.
    readLiveView: (out: string) => string | null;
    desktopById: (nativeId: string) => object | null;
    minDesktops: number;
}

export interface ApplyResult {
    geometryWrites: number;
    membershipWrites: number;
    viewWrites: number;
    creations: number;
    removals: number;
    effects: number;
    clears: number;
    held: number;
    stoppedMidApply: boolean;
}

function sameRect(a: { x: number; y: number; w: number; h: number }, b: [number, number, number, number]): boolean {
    return a.x === b[0] && a.y === b[1] && a.w === b[2] && a.h === b[3];
}

// An immediate readback can predate the client's configure commit.
// Match core's transient backoff before accepting an unchanged size as proof.
const WAYLAND_RESIZE_GRACE_MS = 500n;

function waylandGraceElapsed(firstAttemptMs: string, nowMs: string | null): boolean {
    // Without a clock, do not hold an unchanged readback past the first attempt.
    if (firstAttemptMs === "0" || nowMs === null || nowMs === "0") {
        return true;
    }
    return isCanonicalU64(firstAttemptMs) && isCanonicalU64(nowMs)
        && BigInt(nowMs) - BigInt(firstAttemptMs) >= WAYLAND_RESIZE_GRACE_MS;
}

// Reply freshness at setter time: the bound generation still matches, the
// bound rev still names this reply, and the local native-invalidation
// watermark has not advanced since the dispatch fence was sampled.
// Sequencing (obs) is broker-owned and never compared here; a moved local
// watermark (native external input, including synchronous setter echoes
// that have not yet converged) or observation-only catchup fails closed.
function replyFresh(env: ApplyEnv, reply: WorldReply, entryObs: string): boolean {
    const { state } = env;
    if (state.observationOnlyCatchup) {
        return false;
    }
    if (state.boundGen === null || state.boundGen !== reply.gen) {
        return false;
    }
    if (state.hasAccepted && reply.rev !== state.lastAcceptedRev) {
        return false;
    }
    if (state.currentInvalid !== entryObs) {
        return false;
    }
    return true;
}

function focusPublicationCurrent(state: WorldAdapterState, reply: WorldReply): boolean {
    return state.boundGen === reply.gen && (!state.hasAccepted || state.lastAcceptedRev === reply.rev);
}

function midApplyStopped(env: ApplyEnv, entryObs: string): boolean {
    return env.state.observationOnlyCatchup || env.state.currentInvalid !== entryObs;
}

// Freshness/safety recheck immediately before a setter: the ref must still
// be listed, still homed where expected (observed homing, or the expected
// echo after a first membership step), still in the observed overlay
// lifetime (a flip to minimized/fullscreen/maximized/sticky since the
// observation fails closed; unreadable safety fails closed too), the
// generation still bound to this accepted reply, the watermark still
// current, and no gesture barrier for geometry.
function preSetterOk(
    env: ApplyEnv,
    reply: WorldReply,
    entryObs: string,
    observed: ObservedWindow,
    needGeometry: boolean,
    expectLive?: { out: string; ws: string },
    needFocus = false,
    pinnedFocus = false,
): boolean {
    const { state, observation } = env;
    if (!replyFresh(env, reply, entryObs)) {
        return false;
    }
    void state;
    if (needGeometry && observation.gesture) {
        return false;
    }
    if (!env.isStillListed(observed.ref)) {
        return false;
    }
    let live: { out: string; ws: string } | null = null;
    try {
        live = env.readLiveMembership(observed.ref);
    } catch (error) {
        void error;
        return false;
    }
    const want = expectLive ?? { out: observed.out, ws: observed.ws };
    const usePinned = live === null;
    if (live === null) {
        // Focus alone can use the shown desktop of a provably pinned window.
        if (!pinnedFocus) {
            return false;
        }
        try {
            if (env.readLivePinnedMembership?.(observed.ref)?.out !== want.out ||
                env.readLiveView(want.out) !== want.ws) {
                return false;
            }
        } catch (error) {
            void error;
            return false;
        }
    } else if (live.out !== want.out || live.ws !== want.ws) {
        return false;
    }
    let safety: ReturnType<ApplyEnv["readLiveSafety"]> = null;
    try {
        safety = env.readLiveSafety(observed.ref);
    } catch (error) {
        void error;
        return false;
    }
    if (safety === null) {
        return false;
    }
    if (usePinned) {
        return safety.minimized === false && !observed.minimized &&
            safety.fullscreen === observed.fullscreen &&
            safety.maximized === observed.maximized &&
            safety.sticky === true && observed.sticky;
    }
    if (needFocus && safety.minimized !== false) {
        return false;
    }
    if (safety.minimized === true && !observed.minimized) {
        return false;
    }
    if (safety.fullscreen === true && !observed.fullscreen) {
        return false;
    }
    if (safety.maximized === true && !observed.maximized) {
        return false;
    }
    if (safety.sticky === true && !observed.sticky) {
        return false;
    }
    return true;
}

// Lifetime/freshness recheck between membership steps (output send, desktop
// set, follow view): tolerates the expected homing echo of the step that
// just ran and verifies no external invalidation or overlay flip instead of
// demanding stale homing.
function betweenStepsOk(
    env: ApplyEnv,
    reply: WorldReply,
    entryObs: string,
    observed: ObservedWindow,
): boolean {
    if (!replyFresh(env, reply, entryObs)) {
        return false;
    }
    if (!env.isStillListed(observed.ref)) {
        return false;
    }
    let safety: ReturnType<ApplyEnv["readLiveSafety"]> = null;
    try {
        safety = env.readLiveSafety(observed.ref);
    } catch (error) {
        void error;
        return false;
    }
    if (safety === null) {
        return false;
    }
    if (safety.minimized === true && !observed.minimized) {
        return false;
    }
    if (safety.fullscreen === true && !observed.fullscreen) {
        return false;
    }
    if (safety.maximized === true && !observed.maximized) {
        return false;
    }
    if (safety.sticky === true && !observed.sticky) {
        return false;
    }
    return true;
}

function safeResolve(resolve: () => object | null): object | null {
    try {
        return resolve();
    } catch (error) {
        void error;
        return null;
    }
}

// Fresh same-turn native evidence for host-owned attempt rows (never a
// binding table): the adapter reads live native ids immediately
// before/after each setter and reports them raw as tagged WorkspaceRefs;
// the core translates through its own per-output bindings. The exact
// live output rides each ref with the native id (a cross-output
// preimage keeps its source output, never the target). Unreadable or
// non-opaque reads ride null (unknown), never a guess.
function liveMemberRefOf(home: { out: string; ws: string } | null): WorldMemberRef | null {
    if (home === null || !isOpaqueId(home.out) || !isOpaqueId(home.ws)) {
        return null;
    }
    return { kind: "native", out: home.out, ws: home.ws };
}

function readMemberRefNow(env: ApplyEnv, ref: object): WorldMemberRef | null {
    try {
        return liveMemberRefOf(env.readLiveMembership(ref));
    } catch (error) {
        void error;
        return null;
    }
}

function readViewRefNow(env: ApplyEnv, out: string): WorldViewRef | null {
    try {
        const current = env.readLiveView(out);
        if (typeof current !== "string" || !isOpaqueId(current) || !isOpaqueId(out)) {
            return null;
        }
        return { kind: "native", out, ws: current };
    } catch (error) {
        void error;
        return null;
    }
}

function observationViewRef(observation: WorldObservation, out: string): WorldViewRef | null {
    const current = observation.topology.find((entry) => entry.out === out)?.current;
    if (typeof current !== "string" || current === "" || !isOpaqueId(current) || !isOpaqueId(out)) {
        return null;
    }
    return { kind: "native", out, ws: current };
}

// Friendly KDE-style name for a proven desktop: `Desktop N` with the
// native one-based position in the proving enumeration (mirroring KWin's
// own `defaultName`, i18n `Desktop %1`). Position comes from the snapshot
// that proved the binding, never from reply order. A logical token
// (`[a-z0-9-]`) can never collide with this shape (space, uppercase).
function friendlyDesktopName(
    live: ReadonlyArray<{ readonly id: string; readonly name: string }>,
    bound: string,
): string | null {
    const at = live.findIndex((d) => d.id === bound);
    if (at < 0) {
        return null;
    }
    return `Desktop ${at + 1}`;
}

// Rename exactly the proven desktop while it still carries its logical
// token name. Adopted, unproven, already-renamed, and existing desktops
// never match (their names differ from the token). Best-effort after the
// causal created id is proven same-turn: any failure keeps the receipt,
// never re-creates, and never steals another desktop.
function renameProvenDesktop(
    env: ApplyEnv,
    live: ReadonlyArray<{ readonly id: string; readonly name: string }>,
    logical: string,
    bound: string | null,
): void {
    if (env.renameDesktop === undefined || bound === null) {
        return;
    }
    const entry = live.find((d) => d.id === bound);
    if (entry === undefined || entry.name !== logical) {
        return;
    }
    const friendly = friendlyDesktopName(live, bound);
    if (friendly === null || entry.name === friendly) {
        return;
    }
    try {
        env.renameDesktop(bound, friendly);
    } catch (error) {
        void error;
    }
}

// Pinned KWin native echo (window.cpp `finishInteractiveOutputChange`,
// called at the tail of `sendToOutput` and on `outputChanged`): moving a
// single-desktop window whose workspace is the old output's current onto a
// new output synchronously re-homes it onto the NEW output's current
// desktop. Proven T05 lag shape: the desktop echo lands synchronously while
// `readLiveMembership` still names the SOURCE output until native output
// propagation completes (destination reports later). Immediately after our
// own output setter inside the same armed operation, exactly
// (targetOut, capturedTargetCurrent) and exactly
// (sourceOut, capturedTargetCurrent) are the expected echoes of our own
// call, never external input. Tolerate ONLY those two: the
// source observed workspace must still be the source-output current, the
// captured target current must name a valid desktop, the fresh views must
// be unchanged, the same window must still be listed, and
// safety/lifetime/freshness must still hold. Anything else (third
// workspaces, refreshed currents, view races, overlay flips, missing
// views, unknown membership, native throws) fails closed through the
// existing superseded/hold paths. The caller then sets the requested
// target workspace on the same flight, never a retry and never a
// pre-switched destination view.
// Bounded gate tag for per-member migration diagnostics ("ok" only for
// the exact expected echo); callers treat any non-"ok" tag as a refusal
// with identical behavior.
type NativeEchoGate =
    | "ok"
    | "skipped"
    | "null-view"
    | "shape"
    | "src-current"
    | "bad-target"
    | "view-race"
    | "unlisted"
    | "stale";
function tolerateNativeOutputEcho(
    env: ApplyEnv,
    reply: WorldReply,
    entryObs: string,
    observed: ObservedWindow,
    srcViewBefore: string | null,
    tgtViewBefore: string | null,
    midHome: { out: string; ws: string },
    targetOut: string,
): NativeEchoGate {
    if (srcViewBefore === null || tgtViewBefore === null) {
        return "null-view";
    }
    // Exact expected echoes only: the synchronous target-output echo and
    // the proven same-flight source-output lag echo (T05 desktop lands
    // before output propagation). Any other output/desktop is a third
    // location.
    if (midHome.ws !== tgtViewBefore) {
        return "shape";
    }
    if (midHome.out !== targetOut && midHome.out !== observed.out) {
        return "shape";
    }
    // The echo only fires for a window homed on the source current.
    if (srcViewBefore !== observed.ws) {
        return "src-current";
    }
    // The captured target current must name a valid desktop.
    if (safeResolve(() => env.desktopById(tgtViewBefore)) === null) {
        return "bad-target";
    }
    // Fresh views must be unchanged: a raced view switch or an unreadable
    // view fails closed instead of adopting the echo.
    let srcNow: string | null = null;
    let tgtNow: string | null = null;
    try {
        srcNow = env.readLiveView(observed.out);
    } catch (error) {
        void error;
        srcNow = null;
    }
    try {
        tgtNow = env.readLiveView(targetOut);
    } catch (error) {
        void error;
        tgtNow = null;
    }
    if (srcNow !== srcViewBefore || tgtNow !== tgtViewBefore) {
        return "view-race";
    }
    let listed = false;
    try {
        listed = env.isStillListed(observed.ref);
    } catch (error) {
        void error;
        listed = false;
    }
    if (!listed) {
        return "unlisted";
    }
    return betweenStepsOk(env, reply, entryObs, observed) ? "ok" : "stale";
}

// Bounded per-member homing shape for migration diagnostics: pure string
// comparison over already-read homing, no new native reads, no raw ids.
type MigrationHomeShape = "target" | "source" | "partial" | "third" | "unreadable";
function migrationHomeShape(
    home: { out: string; ws: string } | null,
    observed: ObservedWindow,
    target: { out: string; ws: string },
): MigrationHomeShape {
    if (home === null) {
        return "unreadable";
    }
    if (home.out === target.out && home.ws === target.ws) {
        return "target";
    }
    if (home.out === observed.out && home.ws === observed.ws) {
        return "source";
    }
    if ((home.out === target.out && home.ws === observed.ws) ||
        (home.out === observed.out && home.ws === target.ws)) {
        return "partial";
    }
    return "third";
}

function liveViewShowsOn(env: ApplyEnv, out: string, wsNativeId: string): boolean {
    try {
        return env.readLiveView(out) === wsNativeId;
    } catch (error) {
        void error;
        return false;
    }
}

// Logical->native workspace resolution for actuation (D2): reply
// transfer, view, and migration rows name the stable core LOGICAL
// workspace id; native setters, live membership, and live views speak
// NATIVE desktop ids. Resolve through the accepted reply's own workspace
// rows for the exact output, never by ordinal or native string equality.
// Unbound or unknown targets resolve to null and hold (never guess).
function nativeWsOf(reply: WorldReply, out: string, logical: string): string | null {
    for (const row of reply.workspaces) {
        if (row.out === out && row.id === logical) {
            return row.bind !== "" ? row.bind : null;
        }
    }
    return null;
}

// Live-view proof for a logical transfer/view target: unknown or unbound
// targets never prove (callers hold).
function liveViewShowsLogical(env: ApplyEnv, reply: WorldReply, out: string, logical: string): boolean {
    const native = nativeWsOf(reply, out, logical);
    return native !== null && liveViewShowsOn(env, out, native);
}

// Log-only per-member migration trace: never throws, never actuates, never
// changes core settlement. All fields are bounded tags or counts, no raw ids.
// The message is a thunk so routine migration lines do no formatting work
// while the runtime debug-logging gate is off.
function traceMigrate(env: ApplyEnv, message: () => string): void {
    if (env.isDebugEnabled !== undefined && !env.isDebugEnabled()) {
        return;
    }
    try {
        env.log(message());
    } catch (error) {
        void error;
    }
}

// Follow-view after membership (D3): part of the same stable window
// transfer operation, already dispatch-recorded before the membership
// setter. Returns true only when the switch was actuated AND fresh visible
// proof arrived on the TARGET output; already-visible views report through
// the per-output live view instead so no phantom write is counted. Setter
// booleans are not proof: the target output's visible view decides. A
// desktop visible on the wrong output never proves.
function actuateViewForTransfer(
    env: ApplyEnv,
    reply: WorldReply,
    entryObs: string,
    transfer: WorldReplyTransfer,
): boolean {
    const { state } = env;
    if (!replyFresh(env, reply, entryObs)) {
        return false;
    }
    const targetNative = nativeWsOf(reply, transfer.out, transfer.ws);
    const wsRef = targetNative === null ? null : safeResolve(() => env.desktopById(targetNative));
    const outRef = safeResolve(() => env.resolveOutput(transfer.out));
    if (wsRef === null || outRef === null) {
        return false;
    }
    // Fresh same-turn native currents around the write; the observation
    // baseline is the entry observation's current for the target output.
    const viewPre = readViewRefNow(env, transfer.out);
    const viewBase = observationViewRef(env.observation, transfer.out);
    if (!replyFresh(env, reply, entryObs)) return false;
    let threw = false;
    let ok = false;
    try {
        ok = env.switchView(wsRef, outRef);
    } catch (error) {
        void error;
        threw = true;
    }
    const viewPost = readViewRefNow(env, transfer.out);
    if (state.boundGen !== reply.gen) return false;
    // One native view write ran: the mechanical disposition rides the next
    // report under the owning phase identity (the window follow parent or
    // the migration parent). The exact live native currents ride pre/post
    // with the observation-time baseline for core-side translation.
    state.recordViewAttempt({
        op: transfer.op, out: transfer.out, ws: transfer.ws,
        disposition: { kind: "called", setter: threw ? "threw" : ok ? "accepted" : "refused" },
        pre: viewPre, post: viewPost, base: viewBase,
        attemptMs: isCanonicalU64(state.lastClock) ? state.lastClock : "0",
    });
    return targetNative !== null && liveViewShowsOn(env, transfer.out, targetNative);
}

// Same-flight view switch for one migration's paired target/refill views
// (3b): the entry freshness check already passed immediately above, and
// the sibling switch's own synchronous `currentDesktopChanged` advanced
// the watermark in between. Rechecking entry freshness here would fail
// closed on our own actuation: the refill would arm possibly-executed
// without ever attempting, then never retry, wedging the parent (and the
// core twin) forever. Single-threaded run-to-completion means no external
// input interleaves between the two synchronous switches, so the entry
// check plus exact-output read-back proof is the complete safety case:
// wrong-output visibility never proves, throws stay ambiguous, and any
// view move holds instead of fighting (the core settles from fresh
// facts).
// Same-flight view-switch disposition: whether fresh proof shows the
// target, plus the mechanical setter disposition (`null` when no setter
// ran). The entry freshness check above is the freshness proof;
// read-back decides.
interface SameFlightView {
    proven: boolean;
    setter: FrameSetter | null;
}

function actuateViewSameFlightNative(
    env: ApplyEnv,
    gen: string,
    out: string,
    nativeWs: string,
): SameFlightView {
    const wsRef = safeResolve(() => env.desktopById(nativeWs));
    const outRef = safeResolve(() => env.resolveOutput(out));
    if (wsRef === null || outRef === null || env.state.boundGen !== gen) {
        return { proven: false, setter: null };
    }
    let threw = false;
    let ok = false;
    try {
        ok = env.switchView(wsRef, outRef, true);
    } catch (error) {
        void error;
        threw = true;
    }
    return {
        proven: liveViewShowsOn(env, out, nativeWs),
        setter: threw ? "threw" : ok ? "accepted" : "refused",
    };
}

function actuateViewSameFlight(
    env: ApplyEnv,
    reply: WorldReply,
    transfer: WorldReplyTransfer,
): SameFlightView {
    const targetNative = nativeWsOf(reply, transfer.out, transfer.ws);
    if (targetNative === null) {
        return { proven: false, setter: null };
    }
    return actuateViewSameFlightNative(env, reply.gen, transfer.out, targetNative);
}

// Shared follow-view handling for one window transfer whose membership
// proof already arrived: already-visible proceeds with no write counted,
// a proven switch proceeds with one view write, anything else holds the
// same operation (never a separate view identity). Proven native targets
// are recorded for last-moment external-input safety; the core owns
// settlement from the fresh view facts.
function settleFollowView(
    env: ApplyEnv,
    reply: WorldReply,
    entryObs: string,
    transfer: WorldReplyTransfer,
    win: string,
    result: ApplyResult,
): void {
    const { state } = env;
    // Follow-view target in native terms for safety bookkeeping (live
    // membership and views speak native; the reply row names logical).
    const targetNative = nativeWsOf(reply, transfer.out, transfer.ws);
    const appliedWs = targetNative ?? transfer.ws;
    if (!transfer.follow || (targetNative !== null && liveViewShowsOn(env, transfer.out, targetNative))) {
        state.noteAppliedWindowTarget(win, transfer.op, transfer.out, appliedWs);
    } else if (actuateViewForTransfer(env, reply, entryObs, transfer)) {
        result.viewWrites += 1;
        state.noteAppliedWindowTarget(win, transfer.op, transfer.out, appliedWs);
    } else {
        result.held += 1;
    }
}

function readFrame(env: ApplyEnv, ref: object): { x: number; y: number; w: number; h: number } | null {
    try {
        return env.readLiveRect(ref);
    } catch (error) {
        void error;
        return null;
    }
}

// False means the fresh setter fence failed, not that KWin refused the frame.
function applyTiledFrame(
    env: ApplyEnv,
    entryObs: string,
    observed: ObservedWindow,
    target: NonNullable<WorldReplyWindow["frame"]>,
    frameStamp: string | null,
    result: ApplyResult,
    expectLive?: { out: string; ws: string },
): boolean {
    const live = readFrame(env, observed.ref);
    if (live === null) {
        result.held += 1;
        return true;
    }
    if (sameRect(live, target)) {
        // Committed at the target: any held fence entry is spent.
        env.state.pendingWaylandResizes.delete(observed.win);
        return true;
    }
    // A pre-write dimension or target-size change retires any held
    // deferred-commit entry: the client committed at a different size
    // between attempts, or this write pursues a new target.
    let prior = env.state.pendingWaylandResizes.get(observed.win);
    if (prior !== undefined && (prior.preW !== live.w || prior.preH !== live.h
        || prior.targetW !== target[2] || prior.targetH !== target[3])) {
        env.state.pendingWaylandResizes.delete(observed.win);
        prior = undefined;
    }
    if (!preSetterOk(env, env.reply, entryObs, observed, true, expectLive)) {
        return false;
    }
    let setter: FrameSetter;
    try {
        setter = env.setGeometry(observed.ref, { x: target[0], y: target[1], w: target[2], h: target[3] })
            ? "accepted" : "refused";
    } catch (error) {
        void error;
        setter = "threw";
    }
    const readback = readFrame(env, observed.ref);
    let reportReadback: [number, number, number, number] | null
        = readback === null ? null : [readback.x, readback.y, readback.w, readback.h];
    if (setter === "accepted" && readback !== null) {
        if (readback.w !== live.w || readback.h !== live.h) {
            env.state.pendingWaylandResizes.delete(observed.win);
        } else if (target[2] !== live.w || target[3] !== live.h) {
            // False-clamp fence: an accepted size-changing write whose
            // immediate readback still shows the pre-write size is
            // pre-commit, not a refusal. On KDE an XDG Wayland resize
            // cannot land synchronously (pinned moveResizeInternal only
            // schedules the configure; the frame changes on the client
            // commit), while X11 writes land at the target and never
            // match this shape. Report no readback on the first such
            // attempt and until a retry at least the grace window later
            // finds the size still unchanged, so a client that really
            // refuses to shrink is still reported and learned.
            if (prior === undefined) {
                env.state.pendingWaylandResizes.set(observed.win, {
                    targetW: target[2], targetH: target[3],
                    preW: live.w, preH: live.h,
                    firstAttemptMs: frameStamp ?? "0",
                    wakeSpent: false,
                });
                reportReadback = null;
            } else if (!waylandGraceElapsed(prior.firstAttemptMs, frameStamp)) {
                reportReadback = null;
            }
        }
    }
    // Core owns clamp/suppression from this mechanical attempt plus the
    // next observed facts. A setter boolean is not proof of convergence.
    env.state.recordFrameAttempt({
        win: observed.win, target: [target[0], target[1], target[2], target[3]],
        disposition: { kind: "called", setter },
        readback: reportReadback,
        dpiBefore: null, dpiAfter: null, attemptMs: frameStamp, purpose: { kind: "layout" },
    });
    if (setter === "accepted") {
        result.geometryWrites += 1;
    } else if (readback === null || !sameRect(readback, target)) {
        result.held += 1;
    }
    return true;
}

function runApply(env: ApplyEnv, stamp: string, frameStamp: string | null): ApplyResult {
    const { state, observation, reply } = env;
    const result: ApplyResult = {
        geometryWrites: 0, membershipWrites: 0, viewWrites: 0,
        creations: 0, removals: 0, effects: 0, clears: 0, held: 0, stoppedMidApply: false,
    };
    // Watermark at apply start: mid-apply invalidation compares against
    // this dispatch fence, never against the dirty flag (self-sent dirty
    // must not stop multi-window geometry/membership).
    const entryObs = env.dispatchWatermark;
    // Spent-guard retirement on proven ends only (see
    // WorldAdapterState.pruneSpentForReply): ops the accepted reply
    // still publishes, outstanding evidence, and proven applied
    // targets keep their fences, so a late or duplicate repeat of a
    // live operation can never re-dispatch from an absent window.
    state.pruneSpentForReply(reply, observation.closed);
    // False-clamp fence pruning: a held deferred-commit entry lasts only
    // while its window keeps a layout row (frame_op "") at the same
    // target size. Held tiles still publish one; floating, float-placement,
    // and absent rows do not, so those retire the entry (GNOME mirror).
    if (state.pendingWaylandResizes.size > 0) {
        const layoutFrames = new Map<string, NonNullable<WorldReplyWindow["frame"]>>();
        for (const row of reply.windows) {
            if (row.frame !== null && row.frame_op === "") {
                layoutFrames.set(row.win, row.frame);
            }
        }
        for (const [win, held] of state.pendingWaylandResizes) {
            const frame = layoutFrames.get(win);
            if (frame === undefined || frame[2] !== held.targetW || frame[3] !== held.targetH) {
                state.pendingWaylandResizes.delete(win);
            }
        }
    }
    const rosterMembers = reply.rosterPlan === undefined
        ? null : new Set(reply.rosterPlan.members.map((member) => member.win));
    const byWin = new Map<string, ObservedWindow>();
    for (const domain of observation.domains) {
        for (const w of domain.windows) {
            if (!byWin.has(w.win)) {
                byWin.set(w.win, w);
            }
        }
    }
    // Minimized lifetimes carry full local carriers (live ref plus native
    // sticky) so conversion membership actuates on them; domain rows above
    // win the dedupe when a lifetime appears in both.
    for (const m of observation.minimized) {
        if (!byWin.has(m.win)) {
            byWin.set(m.win, m);
        }
    }
    const liveDesktopIds = new Set<string>();
    for (const t of observation.topology) {
        for (const id of t.order) {
            liveDesktopIds.add(id);
        }
    }
    // Give a commanded ordinary tiled crossing its native output send and
    // final placement before reflowing siblings. Keep other rows in order;
    // commandless transfers (including drag arrival) keep their old path.
    let crossings: Set<WorldReplyWindow> | undefined;
    if (!observation.gesture) {
        for (const transfer of reply.transfers) {
            if (transfer.kind !== "window" || transfer.cmdSeq === null || transfer.held || state.isDispatched(transfer.op)) {
                continue;
            }
            const observed = byWin.get(transfer.win);
            if (observed === undefined || observed.out === transfer.out || observed.minimized ||
                observed.fullscreen || observed.maximized || observed.sticky ||
                nativeWsOf(reply, transfer.out, transfer.ws) === null) {
                continue;
            }
            const row = reply.windows.find((w) => w.win === transfer.win);
            if (row !== undefined && row.out === transfer.out && row.ws === transfer.ws &&
                !row.floating && row.frame_op === "" && row.state.length === 0 &&
                row.frame_auth === "controlled" && row.frame_hold === "" &&
                row.member_auth === "controlled" && row.member_hold === "" &&
                (row.frame ?? row.alloc) !== null) {
                (crossings ??= new Set()).add(row);
            }
        }
    }
    const rows = crossings === undefined
        ? reply.windows
        : [...crossings, ...reply.windows.filter((row) => !crossings?.has(row))];
    for (const row of rows) {
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        const observed = byWin.get(row.win);
        if (observed === undefined) {
            result.held += 1;
            continue;
        }
        // Core owns float classification; local inference cannot veto a
        // tiled reply. Raw native overlays retain their safety veto.
        const coreFloating = row.floating === true;
        const safetyGuarded = observed.fullscreen || observed.maximized || observed.sticky;
        const frameControlled = row.frame_auth === "controlled" && row.frame_hold === "";
        const memberControlled = row.member_auth === "controlled" && row.member_hold === "";
        const targetFrame = row.frame ?? row.alloc;
        const transfer = reply.transfers.find((t) => t.kind === "window" && t.win === row.win);
        const targetNative = transfer === undefined ? null : nativeWsOf(reply, transfer.out, transfer.ws);
        const arrivalPending = rosterMembers?.has(row.win) || (transfer !== undefined &&
            (transfer.out !== observed.out || targetNative === null || targetNative !== observed.ws));
        if (arrivalPending) {
            // The destination frame must never be written at the source.
            // The same-flight crossing below requires fresh arrival proof.
        } else if (targetFrame !== null && frameControlled && !safetyGuarded && !coreFloating) {
            if (!applyTiledFrame(env, entryObs, observed, targetFrame, frameStamp, result)) {
                result.stoppedMidApply = true;
                break;
            }
        } else if (targetFrame !== null && frameControlled && (safetyGuarded || coreFloating)) {
            result.held += 1;
        }
        // Membership: only under a retained core window transfer naming this
        // window, reported under its stable operation id. No transfer
        // authorizes no move here. Read-back confirmation proceeds even for
        // held/dispatched operations; only unconfirmed ones hold without
        // repeating.
        if (!memberControlled || transfer === undefined || env.runRoster !== undefined) {
            continue;
        }
        const op = transfer.op;
        const targetOut = transfer.out;
        const targetWs = transfer.ws;
        // Native target for every setter, live comparison, and read-back
        // below (the reply row names the logical workspace). Unbound or
        // unknown targets hold with no attempt recorded.
        if (targetNative === null) {
            result.held += 1;
            continue;
        }
        let liveHome: { out: string; ws: string } | null = null;
        try {
            liveHome = env.readLiveMembership(observed.ref);
        } catch (error) {
            void error;
            liveHome = null;
        }
        if (liveHome === null) {
            result.held += 1;
            continue;
        }
        // Read-back confirmation first: already homed at the target
        // (observation lag after a previous flight, or external
        // convergence). Confirmation proceeds even for a held/dispatched
        // operation with no new native call; the follow view rides the
        // same operation when requested.
        if (liveHome.out === targetOut && liveHome.ws === targetNative) {
            // Spend a fresh no-call with live target proof, not the lagging
            // observed source. Held/dispatched confirmations must not replace
            // earlier call evidence or its stamp.
            if (!transfer.held && !state.isDispatched(op)) {
                if (!preSetterOk(env, reply, entryObs, observed, false, liveHome)) {
                    result.stoppedMidApply = true;
                    break;
                }
                state.markDispatched(op);
                state.recordMemberAttempt({
                    op, win: row.win, out: targetOut, ws: targetWs,
                    disposition: { kind: "already-at-target" },
                    pre: liveMemberRefOf(liveHome),
                    post: readMemberRefNow(env, observed.ref),
                    attemptMs: stamp,
                });
            }
            settleFollowView(env, reply, entryObs, transfer, row.win, result);
            continue;
        }
        if (transfer.held || state.isDispatched(op)) {
            result.held += 1;
            continue;
        }
        // Same-operation repeat after proven application elsewhere: the
        // fresh observation shows the window left the proven target, so the
        // repeat holds instead of re-actuating (never fights a user
        // switch-back; the core settles the stale repeat from fresh native
        // facts). A distinct operation id is always a fresh actuation.
        const appliedMem = state.appliedWindowTarget.get(row.win);
        if (appliedMem !== undefined && appliedMem.op === op &&
            (observed.out !== appliedMem.out || observed.ws !== appliedMem.ws)) {
            result.held += 1;
            continue;
        }
        const atSource = liveHome.out === observed.out && liveHome.ws === observed.ws;
        const partialProgress =
            (liveHome.out === targetOut && liveHome.ws === observed.ws) ||
            (liveHome.out === observed.out && liveHome.ws === targetNative);
        if (!atSource && !partialProgress) {
            // Fresh proof of newer external input elsewhere: the move
            // holds, never fought. The core settles supersession from the
            // fresh native facts.
            result.held += 1;
            continue;
        }
        if (!preSetterOk(env, reply, entryObs, observed, false)) {
            result.stoppedMidApply = true;
            break;
        }
        // Resolve before arming: unresolvable targets hold with no attempt
        // recorded, so the retained core target retries on a later report.
        const needOutMove = liveHome.out !== targetOut;
        // Minimized lifetimes actuate membership only, never an output
        // send: conversion never changes output, so a cross-output target
        // for a minimized window holds fail-closed here.
        if (observed.minimized && needOutMove) {
            result.held += 1;
            continue;
        }
        const outRef: object | null = needOutMove ? safeResolve(() => env.resolveOutput(targetOut)) : null;
        const wsRef = safeResolve(() => env.desktopById(targetNative));
        if ((needOutMove && outRef === null) || wsRef === null) {
            result.held += 1;
            continue;
        }
        // Fresh per-output currents BEFORE the native output call, so the
        // pinned synchronous echo below is verifiable (see
        // tolerateNativeOutputEcho). Nulls fail closed at the check.
        let echoSrcView: string | null = null;
        let echoTgtView: string | null = null;
        if (needOutMove) {
            try {
                echoSrcView = env.readLiveView(observed.out);
            } catch (error) {
                void error;
                echoSrcView = null;
            }
            try {
                echoTgtView = env.readLiveView(targetOut);
            } catch (error) {
                void error;
                echoTgtView = null;
            }
        }
        // Arm the dispatch record BEFORE the first native setter.
        state.markDispatched(op);
        let threw = false;
        let outOk = true;
        let outAttempted = false;
        if (needOutMove) {
            outAttempted = true;
            try {
                outOk = outRef !== null && env.sendToOutput(observed.ref, outRef);
            } catch (error) {
                void error;
                threw = true;
                outOk = false;
            }
            // Freshness between the output send and the desktop set, with
            // safe expected echoes: the homing may legitimately show the
            // new output already.
            if (!betweenStepsOk(env, reply, entryObs, observed)) {
                state.recordMemberAttempt({
                    op, win: row.win, out: targetOut, ws: targetWs,
                    disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                    pre: liveMemberRefOf(liveHome),
                    post: readMemberRefNow(env, observed.ref),
                    attemptMs: stamp,
                });
                result.held += 1;
                if (midApplyStopped(env, entryObs)) {
                    result.stoppedMidApply = true;
                    break;
                }
                continue;
            }
        }
        let wsOk = true;
        let wsAttempted = false;
        // Re-read before the desktop set: the output step may have converged
        // the homing already, or proven an external move.
        let midHome: { out: string; ws: string } | null = null;
        try {
            midHome = env.readLiveMembership(observed.ref);
        } catch (error) {
            void error;
            midHome = null;
        }
        if (midHome !== null && midHome.out === targetOut && midHome.ws === targetNative) {
            if (outAttempted) {
                if (outOk) {
                    result.membershipWrites += 1;
                }
                // The output setter ran and homing already shows the
                // target: record the real disposition (threw stays
                // ambiguous, refused-but-arrived stays refused).
                state.recordMemberAttempt({
                    op, win: row.win, out: targetOut, ws: targetWs,
                    disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                    pre: liveMemberRefOf(liveHome),
                    post: liveMemberRefOf(midHome),
                    attemptMs: stamp,
                });
            }
            // Keep KWin's native send semantics (output rules, focus, transients
            // and restore geometry). Once it proves exact homing, request only
            // the published final rectangle; never write a remapped size.
            if (outAttempted && outOk && targetFrame !== null && crossings?.has(row)) {
                applyTiledFrame(env, entryObs, observed, targetFrame, frameStamp, result, midHome);
            }
            settleFollowView(env, reply, entryObs, transfer, row.win, result);
            continue;
        }
        // The exact expected native echo of our own output setter is
        // tolerated (same flight continues to the desktop set below);
        // every other third location still proves external input.
        const echoGate: NativeEchoGate = outAttempted && !threw && outOk && midHome !== null
            ? tolerateNativeOutputEcho(env, reply, entryObs, observed, echoSrcView, echoTgtView, midHome, targetOut)
            : "skipped";
        const echoOk = echoGate === "ok";
        if (midHome === null || (!echoOk && ((midHome.out !== observed.out && midHome.out !== targetOut) || (midHome.ws !== observed.ws && midHome.ws !== targetNative)))) {
            // Third-location proof arrived between the two setters: hold
            // without fighting it. The recorded attempt (when the output
            // setter ran) plus the fresh native facts let the core settle
            // supersession; the dispatch record stays so this op never
            // re-actuates this generation.
            if (outAttempted) {
                state.recordMemberAttempt({
                    op, win: row.win, out: targetOut, ws: targetWs,
                    disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                    pre: liveMemberRefOf(liveHome),
                    post: liveMemberRefOf(midHome),
                    attemptMs: stamp,
                });
            }
            if (outAttempted && outOk) {
                result.membershipWrites += 1;
            }
            result.held += 1;
            continue;
        }
        if (midHome.ws !== targetNative) {
            wsAttempted = true;
            try {
                wsOk = wsRef !== null && env.setMembership(observed.ref, targetNative, wsRef);
            } catch (error) {
                void error;
                threw = true;
                wsOk = false;
            }
        }
        if ((outAttempted && outOk) || (wsAttempted && wsOk)) {
            result.membershipWrites += 1;
        }
        let proof: { out: string; ws: string } | null = null;
        try {
            proof = env.readLiveMembership(observed.ref);
        } catch (error) {
            void error;
            proof = null;
        }
        // The mechanical disposition plus the immediate homing readback
        // rides the next report when a setter ran. The exact live
        // WorkspaceRefs ride pre/post for core-side translation.
        if (outAttempted || wsAttempted) {
            const memberSetter: FrameSetter = threw
                ? "threw"
                : (outAttempted && !outOk) || (wsAttempted && !wsOk)
                    ? "refused"
                    : "accepted";
            state.recordMemberAttempt({
                op, win: row.win, out: targetOut, ws: targetWs,
                disposition: { kind: "called", setter: memberSetter }, pre: liveMemberRefOf(liveHome),
                post: liveMemberRefOf(proof),
                attemptMs: stamp,
            });
        }
        if (proof !== null && proof.out === targetOut && proof.ws === targetNative) {
            // The native send may first land on the target output's current
            // workspace. Only the exact post-desktop-set home permits the
            // final rectangle here; async/ambiguous arrivals use a later capture.
            if (outAttempted && outOk && !threw && wsOk && targetFrame !== null && crossings?.has(row)) {
                applyTiledFrame(env, entryObs, observed, targetFrame, frameStamp, result, proof);
            }
            settleFollowView(env, reply, entryObs, transfer, row.win, result);
        } else if (!threw && (!outAttempted || !outOk) && (!wsAttempted || !wsOk) && proof !== null && proof.out === observed.out && proof.ws === observed.ws) {
            // Fresh proof nothing happened plus explicit native refusal on
            // every attempted setter: the refused attempt row above already
            // rides the next report; the core owns refusal settlement.
            // Throws and partial writes stay ambiguous (held, never
            // repeated: the dispatch record stays).
            result.held += 1;
        } else {
            result.held += 1;
        }
        // Mid-apply invalidation stops remaining unsafe writes. The dirty
        // flag alone never stops here; only a moved watermark does.
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        if (outAttempted && outOk && !threw && wsOk && crossings?.has(row) &&
            (proof === null ||
                ((proof.out === observed.out || proof.out === targetOut) &&
                    (proof.ws === observed.ws || proof.ws === targetNative) &&
                    (proof.out !== targetOut || proof.ws !== targetNative)))) {
            env.awaitCrossingArrival?.({
                win: row.win, op, out: targetOut, ws: targetWs, native: targetNative,
            });
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 1b. Explicit retained float placement: window rows carrying a stable
    // core property operation id (`frame_op`, `op-<cmdSeq>`) place the exact
    // retained frame exactly once per operation. Ordinary floats carry "" and
    // never take frame writes here (the tiled path above already skips
    // floating windows, and no `Controlled` frame authority alone writes
    // float geometry). The correlated toggle-float result is provenance only
    // and never dispatches a second write. Each placement records its
    // dispatch BEFORE the native setter; the immediate pre-write and
    // post-write frames ride the next report as raw facts. Throws and
    // partial writes hold without repeating, and a provable post-apply
    // manual move holds instead of fighting the user (the core settles
    // from the attempt plus fresh facts). Unrelated later replies without
    // the token never steal the native float frame.
    for (const row of reply.windows as WorldReplyWindow[]) {
        const op = row.frame_op ?? "";
        if (op === "") {
            continue;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        // Freshness before spending: a stale reply never consumes the
        // one-shot token.
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        const observed = byWin.get(row.win);
        if (observed === undefined || row.frame === null) {
            // Window gone (or no placement rect): spend the operation so a
            // removed lifetime never wedges later replies. The core settles
            // closed lifetimes from explicit close observation.
            state.markFloatSpent(op, row.win);
            continue;
        }
        const rect: [number, number, number, number] = row.frame;
        const target = { x: rect[0], y: rect[1], w: rect[2], h: rect[3] };
        if (observed.minimized || observed.fullscreen || observed.maximized ||
            (observed.sticky && row.floating !== true)) {
            // Overlay guard: minimized, fullscreen, and maximized lifetimes
            // never take an explicit float frame write, and neither does a
            // sticky lifetime on a non-floating row. Sticky alone does not
            // hold a floating placement row: core tokens the sticky-on
            // placement on that row and keeps it published until a frame
            // attempt settles it, and the sticky receipt can land in an
            // earlier pass whose placement was held before dispatch - every
            // retry then observes sticky=true, so a blanket sticky hold
            // wedges the operation forever (E10). The one-shot spend and
            // the manual-change race gate below still protect a later user
            // move: the dispatch is recorded before the setter, duplicates
            // never re-place, and a live frame that drifted since capture
            // holds. Bare floating never blocks for the same reason:
            // the observer couples floating into fitExcluded, so testing
            // fitExcluded here would refuse every converged intentional
            // float its core-directed placement. Fixed-size windows ride
            // the setter truthfully (an explicit refusal records refused
            // evidence and the core settles it) instead of holding blind.
            result.held += 1;
            continue;
        }
        if (observation.gesture) {
            // Gesture barrier suspends the placement like any geometry
            // effect; the user owns the frame meanwhile. Unspent, so the
            // retained target retries after the barrier lifts.
            result.held += 1;
            continue;
        }
        if (state.isDispatched(op)) {
            result.held += 1;
            continue;
        }
        let liveRect: { x: number; y: number; w: number; h: number } | null = null;
        try {
            liveRect = env.readLiveRect(observed.ref);
        } catch (error) {
            void error;
            liveRect = null;
        }
        if (liveRect !== null && sameRect(liveRect, [target.x, target.y, target.w, target.h])) {
            state.markFloatSpent(op, row.win);
            state.noteAppliedWindowTarget(row.win, op, row.out, row.ws);
            state.noteFollowup();
            continue;
        }
        if (liveRect === null) {
            result.held += 1;
            continue;
        }
        // Manual-change race: the native frame moved since the observation
        // captured it. Never fight it; hold until the next stable
        // observation proves the outcome.
        if (liveRect.x !== observed.rect.x || liveRect.y !== observed.rect.y ||
            liveRect.w !== observed.rect.w || liveRect.h !== observed.rect.h) {
            result.held += 1;
            continue;
        }
        // Stable post-apply departure: this same operation already placed
        // (read-back proof recorded), but the stable native frame has left
        // the target. That is provable newer external input: hold instead
        // of fighting the user; the core settles from the recorded attempt
        // plus fresh facts. A stable frame that never reached the target
        // and was never placed simply holds above (the core keeps the
        // target until observation proves the outcome).
        {
            const appliedMem = state.appliedWindowTarget.get(row.win);
            if (appliedMem !== undefined && appliedMem.op === op &&
                (observed.rect.x !== target.x || observed.rect.y !== target.y ||
                    observed.rect.w !== target.w || observed.rect.h !== target.h)) {
                state.markFloatSpent(op, row.win);
                state.noteFollowup();
                continue;
            }
        }
        if (!preSetterOk(env, reply, entryObs, observed, true)) {
            // Stale homing/safety veto: stop before spending anything. A
            // stale reply never consumes the one-shot token, so a fresh
            // capture retries the still-undispatched desire.
            result.stoppedMidApply = true;
            break;
        }
        // Spend the one-shot token only after the final gate, immediately
        // before the native dispatch: a vetoed reply spends nothing.
        if (!state.markFloatSpent(op, row.win)) {
            // Already placed for this operation (including across duplicate
            // replies): never double-place.
            continue;
        }
        // Record the dispatch BEFORE the first native setter: one stable
        // operation actuates at most once this generation (duplicate
        // suppression, not a verdict). The raw attempt below rides until
        // the bound reply consumes it; the core owns settlement.
        state.markDispatched(op);
        let threw = false;
        let floatOk = false;
        try {
            floatOk = env.setGeometry(observed.ref, target);
        } catch (error) {
            void error;
            threw = true;
        }
        let proof: { x: number; y: number; w: number; h: number } | null = null;
        try {
            proof = env.readLiveRect(observed.ref);
        } catch (error) {
            void error;
            proof = null;
        }
        // One explicit placement write ran: the mechanical disposition
        // plus the immediate pre-write and post-write frames rides the
        // next report under the stable operation correlation. The setter
        // alone never proves completion; the core settles from this
        // evidence plus the fresh facts.
        state.recordFrameAttempt({
            win: row.win, target: [target.x, target.y, target.w, target.h],
            disposition: { kind: "called", setter: threw ? "threw" : floatOk ? "accepted" : "refused" },
            readback: proof === null ? null : [proof.x, proof.y, proof.w, proof.h],
            dpiBefore: null, dpiAfter: null, attemptMs: frameStamp,
            purpose: { kind: "float-placement", op, pre: [liveRect.x, liveRect.y, liveRect.w, liveRect.h] },
        });
        if (proof !== null && sameRect(proof, [target.x, target.y, target.w, target.h])) {
            result.geometryWrites += 1;
            state.noteAppliedWindowTarget(row.win, op, row.out, row.ws);
        } else if (!threw && proof !== null && sameRect(proof, [liveRect.x, liveRect.y, liveRect.w, liveRect.h])) {
            // Fresh proof nothing happened plus an explicit native refusal:
            // the refused attempt row above already rides the next report;
            // the core owns refusal settlement. Narrow hold only.
            result.held += 1;
        } else {
            // Throw or partial write: hold without repeating (already
            // spent and dispatch-recorded).
            result.held += 1;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 1c. Automatic maximize-clear (directional and born): window rows
    // carrying a controlled `state` target `{property:"maximized",
    // value:false, automaticClear:true}` clear through the native
    // nonactivating setter (`setMaximize(false, false)`) using the
    // executable reply root `rev` as authorization. Every dispatch
    // disposition rides the next report as one raw `StateAttempt`
    // (`kind:"state", property:"maximized", target:false, rev:reply.rev`);
    // the core owns confirmation, proven refusal, ambiguity, and
    // abandonment. Already-unmaximized is fresh observation, never an
    // invented attempt. Vetoes and unreadable/gesture races hold with no
    // row, so a later readable reply retries.
    for (const row of reply.windows as WorldReplyWindow[]) {
        const clearTarget = row.state.find(
            (t) => t.property === "maximized" && t.value === false &&
                t.auth === "controlled" && t.reason === "" && t.automaticClear === true,
        );
        if (clearTarget === undefined) {
            continue;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        const observed = byWin.get(row.win);
        if (observed === undefined) {
            continue;
        }
        if (state.isAutoClearSpent(row.win, reply.rev)) {
            // Already spent for this (or a newer) reply revision: never re-actuate.
            continue;
        }
        if (observation.gesture) {
            result.held += 1;
            continue;
        }
        if (!env.isStillListed(observed.ref)) {
            result.stoppedMidApply = true;
            break;
        }
        let safety: { minimized: boolean | null; fullscreen: boolean | null; maximized: boolean | null; sticky: boolean | null } | null = null;
        try {
            safety = env.readLiveSafety(observed.ref);
        } catch (error) {
            void error;
            safety = null;
        }
        // Unreadable safety fails closed with a narrow hold: the retained
        // desire retries on a later readable reply.
        if (safety === null || safety.maximized === null) {
            result.held += 1;
            continue;
        }
        const maximizedNow = safety.maximized;
        if (maximizedNow === false) {
            // Already unmaximized: fresh observation proves the outcome.
            // No invented attempt; the core settles from the staged
            // observation itself. The follow-up carries the fresh facts.
            state.noteFollowup();
            continue;
        }
        if (safety.fullscreen === true) {
            // Fullscreen overlay veto: never clear under a fullscreen (game)
            // lane. Hold with no row: no setter ran and no post state was
            // read, so there is nothing truthful to report.
            result.held += 1;
            continue;
        }
        if (safety.minimized === true || safety.sticky === true) {
            // Minimized/sticky lifetimes take no automatic clear write.
            result.held += 1;
            continue;
        }
        // Freshness of the dispatched observation: a homing that drifted
        // since capture (or an unreadable one) holds here.
        let liveHome: { out: string; ws: string } | null = null;
        try {
            liveHome = env.readLiveMembership(observed.ref);
        } catch (error) {
            void error;
            liveHome = null;
        }
        if (liveHome === null || liveHome.out !== observed.out || liveHome.ws !== observed.ws) {
            result.held += 1;
            continue;
        }
        // Manual-change race: the native frame left the observed frame.
        // Never fight the user; hold for the next stable observation.
        let liveRect: { x: number; y: number; w: number; h: number } | null = null;
        try {
            liveRect = env.readLiveRect(observed.ref);
        } catch (error) {
            void error;
            liveRect = null;
        }
        if (liveRect === null ||
            liveRect.x !== observed.rect.x || liveRect.y !== observed.rect.y ||
            liveRect.w !== observed.rect.w || liveRect.h !== observed.rect.h) {
            result.held += 1;
            continue;
        }
        if (env.clearMaximized === undefined) {
            // No native clear capability in this host (offline doubles):
            // hold with no invented evidence.
            result.held += 1;
            continue;
        }
        // Final freshness/identity/safety gate immediately before invoking:
        // re-read safety, homing, liveness, and the watermark after every
        // veto and read above.
        let finalSafety: { minimized: boolean | null; fullscreen: boolean | null; maximized: boolean | null; sticky: boolean | null } | null = null;
        try {
            finalSafety = env.readLiveSafety(observed.ref);
        } catch (error) {
            void error;
            finalSafety = null;
        }
        let finalHome: { out: string; ws: string } | null = null;
        try {
            finalHome = env.readLiveMembership(observed.ref);
        } catch (error) {
            void error;
            finalHome = null;
        }
        let finalListed = false;
        try {
            finalListed = env.isStillListed(observed.ref);
        } catch (error) {
            void error;
            finalListed = false;
        }
        if (
            finalSafety === null || finalSafety.maximized !== true ||
            finalSafety.fullscreen === true || finalSafety.minimized === true || finalSafety.sticky === true ||
            finalHome === null || finalHome.out !== observed.out || finalHome.ws !== observed.ws ||
            !finalListed || !replyFresh(env, reply, entryObs)
        ) {
            result.held += 1;
            continue;
        }
        if (state.isAutoClearSpent(row.win, reply.rev)) {
            // Reentrant apply or prior delivery already spent this revision.
            continue;
        }
        state.markAutoClearSpent(row.win, reply.rev);
        let threw = false;
        let ok = false;
        let post: boolean | null = null;
        try {
            ok = env.clearMaximized(observed.ref);
        } catch (error) {
            void error;
            threw = true;
        }
        try {
            const afterSafety = env.readLiveSafety(observed.ref);
            post = afterSafety === null ? null : afterSafety.maximized;
        } catch (error) {
            void error;
            post = null;
        }
        // One native clear ran: the mechanical disposition plus the fresh
        // pre/post maximized states rides the next report on the state
        // attempt lane authorized by the reply root rev.
        state.recordStateAttempt({
            win: row.win,
            property: "maximized",
            target: false,
            rev: reply.rev,
            disposition: { kind: "called", setter: threw ? "threw" : ok ? "accepted" : "refused" },
            pre: maximizedNow,
            post,
            attemptMs: stamp,
        });
        if (ok && !threw) {
            result.clears += 1;
        }
        if (post !== false) {
            result.held += 1;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 2. Native creation: explicit core desires only (`nativeCreations`,
    // at most one entry per outstanding stable op). An unbound workspace
    // row without a desire row authorizes nothing and never creates. Each
    // desire executes at most once per stable op: spent BEFORE the native
    // call (synchronous KWin signals make the call reentrant), then the
    // raw receipt rides the next report lane until the core incorporates
    // it. The fast path records same-turn before/after plus the causal
    // created id from the unique fresh delta; when the same-turn post-call
    // readback is unavailable, execution evidence is preserved locally as
    // incomplete (never fabricated) and completes once against the first
    // successful later full native-order readback, uncorrelated. Core owns
    // binding; the adapter never maps native ids to logical ids and never
    // guesses by ordinal or name. Dependent membership writes stay blocked
    // until the core publishes the bind.
    // Removal only after a fresh all-window occupancy/min-count/pin/mapping
    // visibility gate; unknown occupancy keeps.
    state.incorporateCreationBindings(reply);
    for (const desire of env.runRoster === undefined ? reply.nativeCreations : []) {
        const op = desire.op;
        const logical = desire.ws;
        const out = desire.out;
        if (op === "" || logical === "" || out === "") {
            result.held += 1;
            continue;
        }
        if (state.creationSpent.has(op)) {
            // Already executed for this stable op (receipt retained or
            // incorporated): never re-execute.
            continue;
        }
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        // Fresh complete pre-attempt enumeration per individual desire:
        // each desire in the same reply starts from current native truth,
        // never the shared stale observation, so a sibling creation never
        // leaks into this desire's baseline. Unreadable holds with no
        // native call and no receipt, so a later readable inventory can
        // proceed (the desire is retained core-side).
        let before: Array<{ readonly id: string; readonly name: string }> | null = null;
        try {
            before = env.listDesktops?.() ?? null;
        } catch (error) {
            void error;
            before = null;
        }
        if (before === null) {
            result.held += 1;
            continue;
        }
        const beforeIds = before.map((d) => d.id);
        // Spend the stable op BEFORE the native call: synchronous desktop
        // signals fire inside the call, and a reentrant apply must see the
        // op as executed rather than firing a second desktop.
        if (!state.markCreationSpent(op)) {
            continue;
        }
        state.markDispatched(op);
        // Zero-based append position in [0, count] (virtualdesktops.cpp
        // clamp); the logical token rides as the native name only as a
        // diagnostic (identity comes from the id delta, never the name).
        let threw = false;
        try {
            env.createDesktop(beforeIds.length, logical);
        } catch (error) {
            void error;
            threw = true;
        }
        // Post-call proof: read the full ids immediately after the call
        // in the same JS turn; a unique fresh delta proves the created id.
        // No delta (cap no-op, delayed visibility) records an uncorrelated
        // receipt; several fresh ids never bind here (the core holds
        // ambiguous rather than guessing). Position is never identity.
        // When this readback is unavailable, nothing is emitted: the
        // execution evidence is preserved locally as incomplete and the
        // next capture completes it once against the first successfully
        // observed full native order, uncorrelated (causality is lost
        // across the JS turn).
        let after: Array<{ readonly id: string; readonly name: string }> | null = null;
        try {
            after = env.listDesktops?.() ?? null;
        } catch (error) {
            void error;
            after = null;
        }
        if (after === null) {
            state.deferCreationReceipt({
                op, ws: logical, out,
                setter: threw ? "threw" : "accepted",
                before: beforeIds,
                attemptMs: stamp,
            });
            result.held += 1;
        } else {
            const afterIds = after.map((d) => d.id);
            const beforeSet = new Set(beforeIds);
            const fresh = afterIds.filter((id) => !beforeSet.has(id));
            const created = fresh.length === 1 ? (fresh[0] as string) : null;
            state.recordCreationAttempt({
                op, ws: logical, out,
                setter: threw ? "threw" : "accepted",
                before: beforeIds, after: afterIds, created,
                attemptMs: stamp,
            });
            if (created !== null) {
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    env.noteCreationReadback?.(op, logical, created);
                }
                renameProvenDesktop(env, after, logical, created);
                result.creations += 1;
            } else {
                result.held += 1;
            }
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // Adapter-owned native-desktop floor (host concern, never core
    // policy): pad fresh native inventory up to `minDesktops` with no core
    // desire. Core adopts padding through ordinary observation; no receipt
    // rides the report lane (no core op exists). Fresh complete
    // enumeration per padding step, never the stale observation:
    // synchronous KWin signals make the call reentrant, so a reentrant
    // apply sees the grown inventory and never double-pads. Unreadable
    // inventory, a stale reply, a throw, or a no-growth step holds.
    if (env.runRoster === undefined && env.listDesktops !== undefined && env.minDesktops > 0) {
        for (;;) {
            if (!replyFresh(env, reply, entryObs)) {
                result.stoppedMidApply = true;
                break;
            }
            let fresh: Array<{ readonly id: string; readonly name: string }> | null = null;
            try {
                fresh = env.listDesktops();
            } catch (error) {
                void error;
                fresh = null;
            }
            if (fresh === null) {
                result.held += 1;
                break;
            }
            if (fresh.length >= env.minDesktops) {
                break;
            }
            if (!fresh.every((desktop) => isOpaqueId(desktop.id))) {
                result.held += 1;
                break;
            }
            const beforeIds = fresh.map((desktop) => desktop.id);
            let threw = false;
            try {
                env.createDesktop(fresh.length, `Desktop ${fresh.length + 1}`);
            } catch (error) {
                void error;
                threw = true;
            }
            if (threw) {
                result.held += 1;
                break;
            }
            let after: Array<{ readonly id: string; readonly name: string }> | null = null;
            try {
                after = env.listDesktops();
            } catch (error) {
                void error;
                after = null;
            }
            if (after === null) {
                result.held += 1;
                break;
            }
            const afterIds = after.map((desktop) => desktop.id);
            const beforeSet = new Set(beforeIds);
            const delta = afterIds.filter((id) => !beforeSet.has(id));
            if (delta.length !== 1 || afterIds.length <= beforeIds.length) {
                result.held += 1;
                break;
            }
            result.creations += 1;
            liveDesktopIds.add(delta[0] as string);
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                env.noteCreationReadback?.(null, null, delta[0] as string);
            }
            if (midApplyStopped(env, entryObs)) {
                result.stoppedMidApply = true;
                break;
            }
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // Native removal dedup: one native binding may repeat per
    // output, so several rows can name the same native binding. Every
    // gate below keys on the native id only, so the first row decides and
    // repeats skip silently (no duplicate native call, no double hold).
    const removalSeen = new Set<string>();
    const removalDispatched = new Set<string>();
    for (const ws of env.runRoster === undefined ? reply.workspaces : []) {
        if (ws.exist || ws.bind === "" || ws.hold !== "") {
            continue;
        }
        if (removalSeen.has(ws.bind)) {
            continue;
        }
        removalSeen.add(ws.bind);
        // Desired absence is eligibility only: re-enumerate occupants
        // (including unmanaged/floating/minimized/fullscreen/maximized via
        // the fresh desktop occupant count), visibility, pins, mappings, and
        // minimum count. Unknown occupancy keeps. Outstanding transfers or
        // desired window rows referencing this workspace retain it
        // (transaction lifetime): removal must not race an in-flight
        // send/view/migration. Desired omission alone never removes.
        const referenced = reply.transfers.some((t) => t.out === ws.out && t.ws === ws.id) ||
            reply.windows.some((w) => w.out === ws.out && w.ws === ws.id);
        if (referenced) {
            result.held += 1;
            continue;
        }
        // Fresh per-removal gates against the current reply and watermark:
        // a removal decided on stale enumeration never runs. Truncated or
        // otherwise incomplete observation never authorizes blind removal:
        // the omitted tail could occupy this workspace.
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        if (!observation.complete) {
            result.held += 1;
            continue;
        }
        const pinned = observation.bindings.some((b) => b.native === ws.bind && b.pin);
        if (pinned) {
            result.held += 1;
            continue;
        }
        const occupants = env.desktopOccupants(ws.bind);
        if (!occupants.readable) {
            result.held += 1;
            continue;
        }
        if (occupants.total > 0) {
            result.held += 1;
            continue;
        }
        const visible = env.desktopVisible(ws.bind);
        if (visible === null || visible) {
            result.held += 1;
            continue;
        }
        let removalIds = liveDesktopIds;
        if (env.listDesktops !== undefined) {
            let fresh = null;
            try {
                fresh = env.listDesktops();
            } catch (error) {
                void error;
            }
            if (fresh === null) {
                result.held += 1;
                continue;
            }
            removalIds = new Set(fresh.map((desktop) => desktop.id));
            for (const id of removalDispatched) removalIds.delete(id);
        }
        if ((observation.topology.length > 0 || env.listDesktops !== undefined) &&
            (!removalIds.has(ws.bind) || removalIds.size <= env.minDesktops)) {
            result.held += 1;
            continue;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        let removed = false;
        try {
            removed = env.removeDesktop(ws.bind);
        } catch (error) {
            void error;
            removed = false;
        }
        if (removed) {
            result.removals += 1;
            removalDispatched.add(ws.bind);
            liveDesktopIds.delete(ws.bind);
        } else {
            result.held += 1;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 3. Output views: retained core view transfer targets only (never
    // invented here). Each switch records its dispatch under the stable
    // transfer operation id first; the mechanical disposition plus fresh
    // same-turn native currents rides the next report. Throws stay held;
    // refusals hold with the refused row. The core owns settlement.
    for (const t of env.runRoster === undefined ? reply.transfers : []) {
        if (t.kind !== "view") {
            continue;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        // Paired migration-refill children stay owned by 3b while their
        // parent migration is outstanding in this reply: switching the
        // source view before member arrival proof would hide unmoved
        // members. Once the parent is gone (absent here), this normal
        // path actuates the child.
        const refillParentPending =
            t.parent !== null &&
            reply.transfers.some((m) => m.kind === "migration" && m.op === t.parent);
        if (refillParentPending) {
            continue;
        }
        const topo = observation.topology.find((entry) => entry.out === t.out);
        // Native target for proof and setters (the reply row names the
        // logical workspace). Unbound or unknown targets hold.
        const targetNative = nativeWsOf(reply, t.out, t.ws);
        // Read-back confirmation first: the TARGET output actually showing
        // the target proceeds with no new native call. Any-output
        // visibility never counts: the target output exact view decides.
        // Proven native targets are recorded for last-moment safety.
        if (targetNative !== null && liveViewShowsOn(env, t.out, targetNative)) {
            state.noteAppliedViewTarget(t.out, t.op, targetNative);
            continue;
        }
        if (t.held || state.isDispatched(t.op)) {
            result.held += 1;
            continue;
        }
        // Same-operation repeat after the output demonstrably left the
        // proven view: hold instead of re-actuating (never fights a user
        // switch-back; the core settles the stale repeat from fresh native
        // facts). Distinct operations always actuate.
        const appliedView = state.appliedViewTarget.get(t.out);
        if (appliedView !== undefined && appliedView.op === t.op &&
            topo !== undefined && topo.current !== appliedView.ws) {
            result.held += 1;
            continue;
        }
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        const wsRef = targetNative === null ? null : safeResolve(() => env.desktopById(targetNative));
        const outRef = safeResolve(() => env.resolveOutput(t.out));
        if (wsRef === null || outRef === null) {
            result.held += 1;
            continue;
        }
        // Fresh same-turn native currents around the write; the baseline
        // is the entry observation's current for the target output.
        const viewPre = readViewRefNow(env, t.out);
        const viewBase = observationViewRef(observation, t.out);
        if (!replyFresh(env, reply, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        // Recorded as a view op: an unproven standalone view stays
        // fenced until applied (see unprovenViewOps).
        state.markDispatched(t.op, true);
        let threw = false;
        let ok = false;
        try {
            ok = env.switchView(wsRef, outRef, t.parent === null ? undefined : true);
        } catch (error) {
            void error;
            threw = true;
        }
        const viewPost = readViewRefNow(env, t.out);
        if (state.boundGen !== reply.gen) {
            result.stoppedMidApply = true;
            break;
        }
        // One native view write ran: the mechanical disposition rides the
        // next report under the owning view identity. The exact live
        // native currents ride pre/post with the observation-time
        // baseline for core-side translation.
        state.recordViewAttempt({
            op: t.op, out: t.out, ws: t.ws,
            disposition: { kind: "called", setter: threw ? "threw" : ok ? "accepted" : "refused" },
            pre: viewPre, post: viewPost, base: viewBase,
            attemptMs: stamp,
        });
        if (targetNative !== null && liveViewShowsOn(env, t.out, targetNative)) {
            result.viewWrites += 1;
            state.noteAppliedViewTarget(t.out, t.op, targetNative);
        } else {
            // Unproven (refused or threw): the recorded attempt row rides
            // the next report; the core settles from it plus fresh facts.
            // The dispatch record stays, so this op never re-actuates.
            result.held += 1;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 3b. Whole-workspace migration: one retained migration transfer moves
    // the full member set plus the follow views (the target output shows the
    // migrated workspace, the source refills to the core-retained refill
    // view). Members come from the core-published desired rows homed at the
    // target under a controlled target scope (never the requester-only
    // terminal, which external clients cannot expose to the actuator): a
    // missing, held, or untouched scope authorizes no view and no refill,
    // while an empty desired set under a controlled scope is
    // complete and proceeds to the view gates below. The source output
    // comes only from core-published authority: the advisory correlated
    // result, else the paired refill child. Never from native-derived
    // member homing: observed homing is evidence, not the refill target.
    // Each member actuates membership-only (D8: no geometry writes for
    // fullscreen members; tiled frames converge on later reports), exactly
    // once per stable operation id: confirmed members proceed without new
    // calls, dispatched ones hold without repeats, third-location proof
    // holds the whole migration. Views prove only when every member is
    // homed AND both views show; partial progress holds truthfully under
    // the same stable id.
    for (const t of env.runRoster === undefined ? reply.transfers : []) {
        if (t.kind !== "migration") {
            continue;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
        // Core-published actuation scope for the target cell: the exact
        // workspace authority first, else the covering output authority
        // the core publishes when every workspace status on that output is
        // uniform (world_publish compresses uniform statuses to
        // AuthorityScope::Output). Controlled actuates, and Untouched
        // (core-owned floating workspaces) actuates only when its output
        // row exists unheld and no gesture barrier is up. A narrower
        // exact workspace Hold never falls back to a broader
        // Controlled: missing scopes, Hold, and Untouched with a
        // held/missing output or an active gesture authorize no write and
        // no retirement: holds with no view, never missing-equals-empty.
        // No member/frame authority bypass: the row gates below keep
        // their own Controlled checks.
        const exactAuthority = reply.scopes.find((s) =>
            s.scope.kind === "workspace" && s.scope.out === t.out && s.scope.ws === t.ws,
        )?.auth;
        const coveringAuthority = reply.scopes.find((s) =>
            s.scope.kind === "output" && s.scope.out === t.out,
        )?.auth;
        const scopeAuthority = exactAuthority ?? coveringAuthority;
        const outputUnheld = reply.outputs.some((o) => o.out === t.out && o.hold === "");
        const scopeActuatable = scopeAuthority === "controlled" ||
            (scopeAuthority === "untouched" && outputUnheld && !observation.gesture);
        if (!scopeActuatable) {
            result.held += 1;
            continue;
        }
        // Desired member rows homed at the target: never the requester-only
        // terminal, which cannot reach an external client's actuator. An
        // empty desired set under the controlled scope above is complete and
        // proceeds to the view gates; any member not yet observable holds
        // without inventing writes for unknown ids.
        const members = (reply.windows as WorldReplyWindow[])
            .filter((w) => w.out === t.out && w.ws === t.ws);
        // Advisory source provenance for the refill view only (never member
        // authority): the correlated result when it names this transfer's
        // target, else the paired child or observed homing below.
        const advisorySourceOut = env.takeResult !== null && env.takeResult.op === "migrate-workspace" &&
            env.takeResult.targetOut === t.out && env.takeResult.targetWs === t.ws
            ? env.takeResult.sourceOut
            : null;
        if (members.some((w) => !byWin.has(w.win))) {
            // Not every member is observable yet (actuation lag or a stale
            // snapshot): hold without inventing writes for unknown ids.
            result.held += 1;
            continue;
        }
        // Native target for every live comparison and setter below (the
        // reply row names the logical workspace). Unbound or unknown
        // targets hold with no attempt recorded.
        const targetNative = nativeWsOf(reply, t.out, t.ws);
        if (targetNative === null) {
            result.held += 1;
            continue;
        }
        const targetLogical = { out: t.out, ws: targetNative };
        // Paired refill child: the core-chosen refill view for THIS
        // migration only (explicit typed parent edge). Any other view to
        // the source (stale selects, policy views) is never chosen as
        // the refill.
        const pairedRefill = reply.transfers.find(
            (v) => v.kind === "view" && v.parent === t.op && v.ws !== "",
        );
        // Source output for the refill view: the paired refill child's
        // typed output, else the correlated result if no child is present.
        // No native-derived fallback: member homing never authorizes the
        // refill. Never the target where members already arrived.
        let sourceOut: string | null =
            pairedRefill !== undefined && pairedRefill.out !== ""
                ? pairedRefill.out
                : advisorySourceOut;
        if (sourceOut === t.out) {
            // Members already homed at the target: observed homing no
            // longer names the source, and the target must never refill
            // itself with a remaining row. The refill waits for a reply
            // that names the source (paired child or correlated result).
            sourceOut = null;
        }
        if (t.held || state.isDispatched(t.op)) {
            // Late full-membership proof proceeds without member replay
            // (proof before hold); anything less holds without another
            // native call. The dispatch record stays either way.
            let lateProof = members.length > 0;
            for (const memberRow of members) {
                const observed = byWin.get(memberRow.win);
                let home: { out: string; ws: string } | null = null;
                try {
                    home = observed !== undefined ? env.readLiveMembership(observed.ref) : null;
                } catch (error) {
                    void error;
                    home = null;
                }
                if (home === null || home.out !== t.out || home.ws !== targetNative) {
                    lateProof = false;
                    break;
                }
            }
            if (!lateProof) {
                result.held += 1;
                continue;
            }
        }
        const liveHomeOf = (ref: object): { out: string; ws: string } | null => {
            try {
                return env.readLiveMembership(ref);
            } catch (error) {
                void error;
                return null;
            }
        };
        // Third-location proof for any member: newer external input moved
        // it somewhere unexpected; the migration holds as a whole rather
        // than fighting per-member battles. The core settles supersession
        // from the fresh native facts; the dispatch record stays.
        let superseded = false;
        let unauthorizedUnhomed = false;
        let scanIdx = -1;
        for (const memberRow of members) {
            scanIdx += 1;
            const observed = byWin.get(memberRow.win);
            if (observed === undefined) {
                continue;
            }
            const home = liveHomeOf(observed.ref);
            const pre = migrationHomeShape(home, observed, targetLogical);
            if (home === null) {
                traceMigrate(env, () => `omnitiler:world:migrate-prescan op=${t.op} idx=${scanIdx}/${members.length} pre=${pre} branch=held-unreadable`);
                result.held += 1;
                superseded = true;
                break;
            }
            if (home.out === t.out && home.ws === targetNative) {
                traceMigrate(env, () => `omnitiler:world:migrate-prescan op=${t.op} idx=${scanIdx}/${members.length} pre=${pre} branch=already-homed`);
                continue;
            }
            const memberControlled = memberRow.member_auth === "controlled" && memberRow.member_hold === "";
            if (!memberControlled) {
                traceMigrate(env, () => `omnitiler:world:migrate-prescan op=${t.op} idx=${scanIdx}/${members.length} pre=${pre} branch=held-unauthorized`);
                unauthorizedUnhomed = true;
                break;
            }
            const atSource = home.out === observed.out && home.ws === observed.ws;
            const partialProgress =
                (home.out === t.out && home.ws === observed.ws) ||
                (home.out === observed.out && home.ws === targetNative);
            if (!atSource && !partialProgress) {
                traceMigrate(env, () => `omnitiler:world:migrate-prescan op=${t.op} idx=${scanIdx}/${members.length} pre=${pre} branch=superseded`);
                superseded = true;
                break;
            }
            traceMigrate(env, () => `omnitiler:world:migrate-prescan op=${t.op} idx=${scanIdx}/${members.length} pre=${pre} branch=pending`);
        }
        if (superseded || unauthorizedUnhomed) {
            result.held += 1;
            if (midApplyStopped(env, entryObs)) {
                result.stoppedMidApply = true;
                break;
            }
            continue;
        }
        // Record the dispatch ONCE per stable operation before the first
        // member setter; every setter below rides the same identity. The
        // record stays this generation (at-most-once dispatch); the raw
        // attempt rows plus fresh facts let the core settle.
        let armed = false;
        let failed = false;
        let unproven = false;
        let actIdx = -1;
        for (const memberRow of members) {
            actIdx += 1;
            const id = memberRow.win;
            const observed = byWin.get(id);
            if (observed === undefined) {
                continue;
            }
            let home = liveHomeOf(observed.ref);
            const pre = migrationHomeShape(home, observed, targetLogical);
            // Fresh same-turn native pre for every attempt row below: the
            // exact live homing before any setter in this iteration.
            const memberPre = liveMemberRefOf(home);
            if (home === null) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=null tgtView=null echo=skipped set=skipped proof=unreadable branch=failed-home-unreadable`);
                result.held += 1;
                failed = true;
                break;
            }
            if (home.out === t.out && home.ws === targetNative) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=na tgtView=na echo=skipped set=skipped proof=target branch=already-homed`);
                state.noteAppliedWindowTarget(id, t.op, t.out, targetNative);
                continue;
            }
            const memberControlled = memberRow.member_auth === "controlled" && memberRow.member_hold === "";
            if (!memberControlled) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=na tgtView=na echo=skipped set=skipped proof=${pre} branch=held-unauthorized`);
                result.held += 1;
                unproven = true;
                continue;
            }
            if (!preSetterOk(env, reply, entryObs, observed, false)) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=na tgtView=na echo=skipped set=skipped proof=${pre} branch=failed-preset`);
                result.stoppedMidApply = true;
                break;
            }
            const needOutMove = home.out !== t.out;
            const outRef: object | null = needOutMove ? safeResolve(() => env.resolveOutput(t.out)) : null;
            const wsRef = safeResolve(() => env.desktopById(targetNative));
            if ((needOutMove && outRef === null) || wsRef === null) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=na tgtView=na echo=skipped set=skipped proof=${pre} branch=failed-resolve`);
                result.held += 1;
                failed = true;
                break;
            }
            if (!armed) {
                armed = true;
                state.markDispatched(t.op);
            }
            // Fresh per-output currents BEFORE the native output call, so
            // the pinned synchronous echo below is verifiable per member.
            // Nulls fail closed at the check.
            let echoSrcView: string | null = null;
            let echoTgtView: string | null = null;
            if (needOutMove && outRef !== null) {
                try {
                    echoSrcView = env.readLiveView(observed.out);
                } catch (error) {
                    void error;
                    echoSrcView = null;
                }
                try {
                    echoTgtView = env.readLiveView(t.out);
                } catch (error) {
                    void error;
                    echoTgtView = null;
                }
            }
            let threw = false;
            let outOk = false;
            if (needOutMove && outRef !== null) {
                try {
                    outOk = env.sendToOutput(observed.ref, outRef);
                } catch (error) {
                    void error;
                    threw = true;
                }
                if (!betweenStepsOk(env, reply, entryObs, observed)) {
                    traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=${echoSrcView === null ? "null" : "ok"} tgtView=${echoTgtView === null ? "null" : "ok"} echo=skipped set=skipped proof=${pre} branch=failed-between`);
                    state.recordMemberAttempt({
                        op: t.op, win: id, out: t.out, ws: t.ws,
                        disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                        pre: memberPre,
                        post: readMemberRefNow(env, observed.ref),
                        attemptMs: stamp,
                    });
                    result.held += 1;
                    failed = true;
                    break;
                }
            }
            try {
                home = env.readLiveMembership(observed.ref);
            } catch (error) {
                void error;
                home = null;
            }
            if (home !== null && home.out === t.out && home.ws === targetNative) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=${echoSrcView === null ? "null" : "ok"} tgtView=${echoTgtView === null ? "null" : "ok"} echo=skipped set=skipped proof=target branch=homed-no-write`);
                if (needOutMove && outRef !== null) {
                    result.membershipWrites += 1;
                    state.recordMemberAttempt({
                        op: t.op, win: id, out: t.out, ws: t.ws,
                        disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                        pre: memberPre,
                        post: liveMemberRefOf(home),
                        attemptMs: stamp,
                    });
                }
                state.noteAppliedWindowTarget(id, t.op, t.out, targetNative);
                continue;
            }
            // The exact expected native echo of our own output setter is
            // tolerated (the same flight continues to the desktop set
            // below); a throw or any other third location still fails
            // closed for the whole migration.
            const echoGate: NativeEchoGate = needOutMove && outOk && !threw && home !== null
                ? tolerateNativeOutputEcho(env, reply, entryObs, observed, echoSrcView, echoTgtView, home, t.out)
                : "skipped";
            const echoOk = echoGate === "ok";
            const midShape = migrationHomeShape(home, observed, targetLogical);
            if (home === null || (!echoOk && ((home.out !== observed.out && home.out !== t.out) ||
                (home.ws !== observed.ws && home.ws !== targetNative)))) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=${echoSrcView === null ? "null" : "ok"} tgtView=${echoTgtView === null ? "null" : "ok"} echo=${echoGate} set=skipped proof=${midShape} branch=superseded`);
                if (needOutMove && outRef !== null) {
                    state.recordMemberAttempt({
                        op: t.op, win: id, out: t.out, ws: t.ws,
                        disposition: { kind: "called", setter: threw ? "threw" : outOk ? "accepted" : "refused" },
                        pre: memberPre,
                        post: liveMemberRefOf(home),
                        attemptMs: stamp,
                    });
                }
                result.held += 1;
                superseded = true;
                break;
            }
            let setTag = "skipped";
            if (home.ws !== targetNative && wsRef !== null) {
                try {
                    if (env.setMembership(observed.ref, targetNative, wsRef)) {
                        result.membershipWrites += 1;
                        setTag = "done-true";
                    } else {
                        setTag = "done-false";
                    }
                } catch (error) {
                    void error;
                    setTag = "threw";
                }
            }
            let proof: { out: string; ws: string } | null = null;
            try {
                proof = env.readLiveMembership(observed.ref);
            } catch (error) {
                void error;
                proof = null;
            }
            // One setter ran: the disposition rides the next report under
            // the stable migration identity. No setter ran means no row.
            if ((needOutMove && outRef !== null) || setTag !== "skipped") {
                const migrateSetter: FrameSetter = threw || setTag === "threw"
                    ? "threw"
                    : setTag === "done-false" || (needOutMove && !outOk)
                        ? "refused"
                        : "accepted";
                state.recordMemberAttempt({
                    op: t.op, win: id, out: t.out, ws: t.ws,
                    disposition: { kind: "called", setter: migrateSetter }, pre: memberPre,
                    post: liveMemberRefOf(proof),
                    attemptMs: stamp,
                });
            }
            const proofShape = migrationHomeShape(proof, observed, targetLogical);
            if (proof !== null && proof.out === t.out && proof.ws === targetNative) {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=${echoSrcView === null ? "null" : "ok"} tgtView=${echoTgtView === null ? "null" : "ok"} echo=${echoGate} set=${setTag} proof=${proofShape} branch=homed`);
                state.noteAppliedWindowTarget(id, t.op, t.out, targetNative);
            } else {
                traceMigrate(env, () => `omnitiler:world:migrate-member op=${t.op} idx=${actIdx}/${members.length} pre=${pre} srcView=${echoSrcView === null ? "null" : "ok"} tgtView=${echoTgtView === null ? "null" : "ok"} echo=${echoGate} set=${setTag} proof=${proofShape} branch=held-unproven`);
                result.held += 1;
                unproven = true;
            }
            if (midApplyStopped(env, entryObs)) {
                result.stoppedMidApply = true;
                break;
            }
        }
        if (result.stoppedMidApply || superseded) {
            if (result.stoppedMidApply) {
                break;
            }
            continue;
        }
        // Follow views under the same stable operation: the target output
        // shows the migrated workspace; the source refills only to the
        // paired refill child. Absence of a paired child authorizes no
        // source view: the adapter never invents a refill. NO follow/refill
        // view switches until ALL fresh member arrival proof is in: a
        // partial failure or stale membership leaves every view untouched
        // so unmoved members stay visible.
        // Each proves independently on its exact output; views proceed
        // only with all members homed and both views shown. Wrong-output
        // visibility never proves.
        const membersProven = !failed && !unproven;
        const targetShown = liveViewShowsLogical(env, reply, t.out, t.ws);
        let refillChild = pairedRefill;
        // Newer external input abandoned a proven refill child: drop it
        // for this apply with no replacement and no re-actuation. The
        // proven-target record stays so later repeats keep holding; the
        // core settles from the fresh view facts.
        let refillAbandoned = false;
        if (refillChild !== undefined && sourceOut !== null) {
            const appliedView = state.appliedViewTarget.get(sourceOut);
            const topoNow = observation.topology.find((entry) => entry.out === sourceOut);
            if (appliedView !== undefined && appliedView.op === refillChild.op &&
                topoNow !== undefined && topoNow.current !== appliedView.ws) {
                refillChild = undefined;
                refillAbandoned = true;
                // Dropping a core-retained refill without actuating it is a
                // dispatch-suppression decision the core must observe
                // promptly: schedule one follow-up capture carrying the
                // fresh facts so the refill retires instead of wedging.
                // Self-extinguishing (the branch stops firing once the
                // refill retires), so no steady-state hot loop.
                state.noteFollowup();
            }
        }
        // Both views proven-then-abandoned (user switch, not lag): the
        // refill above was just superseded as abandoned AND the target
        // output also left its applied view under this same migration.
        // Retrying the target alone would fight the user's switch while
        // core settles it as external input, so skip it with no
        // replacement and no attempt row. Target-only lag (refill still
        // shown) still retries below.
        let targetAbandoned = false;
        if (refillAbandoned) {
            const appliedTarget = state.appliedViewTarget.get(t.out);
            const topoTgt = observation.topology.find((entry) => entry.out === t.out);
            if (appliedTarget !== undefined && appliedTarget.op === t.op &&
                topoTgt !== undefined && topoTgt.current !== appliedTarget.ws) {
                targetAbandoned = true;
            }
        }
        let refillWs: string | null = null;
        let refillOp = t.op;
        if (refillChild !== undefined) {
            refillWs = refillChild.ws;
            refillOp = refillChild.op;
        }
        const refillNative = refillWs === null || refillChild === undefined
            ? refillWs
            : nativeWsOf(reply, refillChild.out, refillChild.ws);
        const refillShown = refillWs === null || (sourceOut !== null && refillNative !== null && liveViewShowsOn(env, sourceOut, refillNative));
        let viewsProven = targetShown && refillShown;
        if (membersProven && !viewsProven && replyFresh(env, reply, entryObs)) {
            if (!targetShown && !targetAbandoned) {
                // Same-flight switch: the entry check above is the
                // freshness proof; read-back decides.
                const targetPre = readViewRefNow(env, t.out);
                const targetBase = observationViewRef(observation, t.out);
                const targetView = actuateViewSameFlight(env, reply, t);
                if (state.boundGen !== reply.gen) {
                    result.stoppedMidApply = true;
                    break;
                }
                if (targetView.setter !== null) {
                    // One native target-view write ran under the stable
                    // migration identity: mechanical fact only. The exact
                    // live native currents ride pre/post with the
                    // observation-time baseline.
                    state.recordViewAttempt({
                        op: t.op, out: t.out, ws: t.ws,
                        disposition: { kind: "called", setter: targetView.setter }, pre: targetPre,
                        post: readViewRefNow(env, t.out),
                        base: targetBase,
                        attemptMs: stamp,
                    });
                }
                if (targetView.proven) {
                    result.viewWrites += 1;
                }
            }
            if (refillWs !== null && refillChild !== undefined && sourceOut !== null && refillNative !== null && !liveViewShowsOn(env, sourceOut, refillNative)) {
                if (state.isDispatched(refillOp)) {
                    // Never retry a dispatched refill view under a fresh
                    // revision: hold for proof instead of a second call.
                    result.held += 1;
                } else {
                    // Stable child op identity records the dispatch
                    // BEFORE the view setter. Same-flight switch: the
                    // entry check above already proved freshness, so the
                    // target switch's own synchronous signal cannot fail
                    // this attempt closed. The recorded attempt rides;
                    // the core owns settlement.
                    state.markDispatched(refillOp);
                    const refillPre = readViewRefNow(env, sourceOut);
                    const refillBase = observationViewRef(observation, sourceOut);
                    const refillView = actuateViewSameFlight(env, reply, { ...refillChild, follow: false });
                    if (state.boundGen !== reply.gen) {
                        result.stoppedMidApply = true;
                        break;
                    }
                    if (refillView.setter !== null) {
                        state.recordViewAttempt({
                            op: refillOp, out: refillChild.out, ws: refillChild.ws,
                            disposition: { kind: "called", setter: refillView.setter }, pre: refillPre,
                            post: readViewRefNow(env, sourceOut),
                            base: refillBase,
                            attemptMs: stamp,
                        });
                    }
                    if (refillView.proven) {
                        result.viewWrites += 1;
                        state.noteAppliedViewTarget(sourceOut, refillOp, refillNative ?? refillWs);
                    } else {
                        result.held += 1;
                    }
                }
            }
            viewsProven = liveViewShowsLogical(env, reply, t.out, t.ws) &&
                (refillWs === null || (sourceOut !== null && refillNative !== null && liveViewShowsOn(env, sourceOut, refillNative)));
        }
        // All members homed is rechecked from the per-member proofs above:
        // any held member blocks the views without another native call.
        // Proven native targets are recorded for last-moment safety; the
        // core settles the transfer from staged observations plus attempts.
        if (!failed && !unproven && viewsProven) {
            if (sourceOut !== null) {
                state.noteAppliedViewTarget(t.out, t.op, targetNative);
            }
        } else {
            result.held += 1;
        }
        if (midApplyStopped(env, entryObs)) {
            result.stoppedMidApply = true;
            break;
        }
    }
    if (result.stoppedMidApply) {
        return result;
    }
    // 4. Retained focus request readiness (before any spend): a
    // selection-backed explicit request proves its frozen afterShown
    // arrival set from this latest snapshot first. The proof consumes
    // only the frozen projection (members/views/selected/departing plus
    // the issuing watermark): never later reply rows, never retained
    // transfers (the parent transfer may already have settled), and
    // never the command ticket. A not-ready verdict leaves the envelope
    // unspent with no row, so a later latest snapshot reevaluates the
    // same id. Only true safety no-calls spend.
    // Fresh exact native foreground id at the call site (the live active
    // window through the stable internalId, opaque or null). Capture-time
    // observation is never reused here: every focus row stamps the
    // foreground read at its actual action/no-call instant. Null means
    // unknown (unreadable/absent or an offline double without the reader),
    // never a guess.
    const readFgNow = (): string | null => {
        try {
            const id = env.readActiveWindowId?.() ?? null;
            return typeof id === "string" && isOpaqueId(id) ? id : null;
        } catch (error) {
            void error;
            return null;
        }
    };
    // Fresh exact native id for one live ref (the internalId CONSTANT
    // source), or null when unreadable/unavailable. Binds the expected
    // subject id to the ref's actual lifetime wherever the listing alone
    // could mislead across a reentrant probe.
    const readWinIdNow = (ref: object): string | null => {
        try {
            const id = env.readWindowId?.(ref) ?? null;
            return typeof id === "string" && id !== "" ? id : null;
        } catch (error) {
            void error;
            return null;
        }
    };
    // Setter-independent foreground proof: the fresh post id names the
    // target AND the target lifetime still lists AND the ref's actual
    // lifetime id names the target. A throw or a native refusal that
    // nonetheless left the target foreground still proves (the core
    // classifies proof from the ids, never from the setter disposition).
    // Unknown never proves: a missing reader (offline doubles) or an
    // unreadable production id (null) fails closed to false. The raw
    // post rides regardless; only the bit gates.
    const fgProvenFor = (post: string | null, target: ObservedWindow): boolean => {
        if (post === null || post !== target.win) {
            return false;
        }
        try {
            if (!env.isStillListed(target.ref)) {
                return false;
            }
        } catch (error) {
            void error;
            return false;
        }
        const selfId = readWinIdNow(target.ref);
        return selfId !== null && selfId === target.win;
    };
    // The broker-owned observation counter shared by every arrival sample
    // this apply mints. Never the local native-invalidation fence (which
    // moves synchronously under setters and native input) and never
    // assumed equal to it: the two counters are deliberately divergent in
    // flight (reply.obs names the issuing observation, the fence names the
    // current local watermark). Null when not canonical; then no bracket
    // mints. The mechanical write stamp below stays the original
    // broker-epoch dispatch clock (state.lastClock), never wall-clock.
    const bracketObs: string | null = isCanonicalU64(reply.obs) ? reply.obs : null;
    // One identity-bound visibility read at the broker watermark: RAW
    // native minimized/hostHidden plus the shown witness from the narrow
    // synchronous visibility read (null when unreadable or when the
    // double provides no reader), and the lifetime match from the live
    // listing bound to the ref's actual id. Suppression is never owned
    // on this host. Null only when the local fence moved mid-read: the
    // bracket discards, never half-reads.
    const sampleVisibility = (win: string, ref: object): WorldVisibilitySample | null => {
        if (bracketObs === null || midApplyStopped(env, entryObs)) {
            return null;
        }
        let listed: boolean | null = null;
        try {
            listed = env.isStillListed(ref);
        } catch (error) {
            void error;
            listed = null;
        }
        // Bind the expected subject id to the ref's actual lifetime: when
        // the reader names a different lifetime than the subject, the
        // lifetime demonstrably mismatches even though the ref still lists
        // (a reentrant probe may have replaced the lifetime under a stable
        // wrapper). Only a proven mismatch rides false; an unreadable id
        // (missing reader or null production read) or a throwing list
        // rides null (unknown), never matched.
        const selfId = readWinIdNow(ref);
        let lifetimeMatched: boolean | null = null;
        if (listed === null) {
            lifetimeMatched = null;
        } else if (!listed) {
            lifetimeMatched = false;
        } else {
            lifetimeMatched = selfId === null ? null : (selfId !== win ? false : true);
        }
        let visibility: { minimized: boolean | null; hostHidden: boolean | null; visible: boolean | null } | null = null;
        try {
            visibility = env.readLiveVisibility?.(ref) ?? null;
        } catch (error) {
            void error;
            visibility = null;
        }
        const minimized = visibility?.minimized ?? null;
        const hostHidden = visibility?.hostHidden ?? null;
        const visible = visibility?.visible ?? null;
        if (midApplyStopped(env, entryObs)) {
            return null;
        }
        return {
            obs: bracketObs,
            lifetimeMatched,
            visible,
            suppressionOwned: false,
            minimized,
            hostHidden,
        };
    };
    // One raw readiness bracket for one arrival subject: before/after
    // visibility reads around the synchronous native-home and frame
    // reads, all under the local fence. A fence move discards the bracket
    // (null); an unreadable home/frame rides null as unknown evidence,
    // never a guess. A listing plus subject-id mismatch rides
    // lifetimeMatched false (the id binds the ref's actual lifetime);
    // only a throwing list rides null.
    const sampleBracket = (win: string, ref: object): WorldArrivalBracket | null => {
        if (bracketObs === null) {
            return null;
        }
        const before = sampleVisibility(win, ref);
        if (before === null) {
            return null;
        }
        let home: { out: string; ws: string } | null = null;
        try {
            const live = env.readLiveMembership(ref);
            home = live !== null && isOpaqueId(live.out) && isOpaqueId(live.ws)
                ? { out: live.out, ws: live.ws }
                : null;
        } catch (error) {
            void error;
            home = null;
        }
        if (midApplyStopped(env, entryObs)) {
            return null;
        }
        let frame: [number, number, number, number] | null = null;
        try {
            const live = env.readLiveRect(ref);
            frame = live !== null &&
                Number.isInteger(live.x) && Number.isInteger(live.y) &&
                Number.isInteger(live.w) && Number.isInteger(live.h)
                ? [live.x, live.y, live.w, live.h]
                : null;
        } catch (error) {
            void error;
            frame = null;
        }
        const after = sampleVisibility(win, ref);
        if (after === null) {
            return null;
        }
        return { win, obs: bracketObs, before, home, frame, after };
    };
    // Selection readiness for one explicit request carrying frozen
    // afterShown dependencies: the proof consumes ONLY the frozen
    // projection, never later rows or transfers. Every frozen member
    // must resolve through the native observed lifetime map (an absent
    // member proves nothing and defers), bracket with a live home still
    // naming the frozen scope (translated through the reply's live
    // workspace bindings; an unbound scope never proves, never a
    // literal fallback) and a readable live frame (no observed rect
    // at all defers). Both bracket visibility
    // samples must prove the frozen shown state: a bound lifetime, no
    // minimized/hostHidden flag, and a positive shown witness (an
    // invisible, minimized, host-hidden, or unreadable member, or a
    // lifetime mismatch, proves nothing and defers). A member homed in a
    // departing scope defers. Every frozen views/selected scope must
    // show live on its exact output. Anything merely absent or stale
    // defers (`not-ready`): the envelope stays unspent with no row, so
    // a later latest snapshot reevaluates the same id. A moved local
    // fence stops (`stopped`): the caller spends it as a truthful
    // superseded no-call.
    const checkSelectionReady = (
        after: WorldAfterShown, resolve: (out: string, logical: string) => string | null,
    ): { status: "proven" | "not-ready" | "stopped"; arrival: WorldArrivalBracket[] } => {
        if (!isCanonicalU64(reply.obs) || !isCanonicalU64(after.obs) || compareU64(reply.obs, after.obs) < 0) {
            return { status: "not-ready", arrival: [] };
        }
        const arrival: WorldArrivalBracket[] = [];
        for (const m of after.members) {
            if (after.departing.some((s) => s.out === m.out && s.ws === m.ws)) {
                return { status: "not-ready", arrival: [] };
            }
            const observed = byWin.get(m.win);
            if (observed === undefined) {
                return { status: "not-ready", arrival: [] };
            }
            const bracket = sampleBracket(m.win, observed.ref);
            if (bracket === null) {
                return { status: midApplyStopped(env, entryObs) ? "stopped" : "not-ready", arrival: [] };
            }
            const native = resolve(m.out, m.ws);
            if (native === null || bracket.home === null || bracket.home.out !== m.out || bracket.home.ws !== native) {
                return { status: "not-ready", arrival: [] };
            }
            if (bracket.frame === null) {
                return { status: "not-ready", arrival: [] };
            }
            // Frozen shown proof: both samples must bind the expected
            // lifetime, show no minimized/hostHidden flag, and carry the
            // positive shown witness. Anything else (invisible, minimized,
            // host-hidden, unreadable, or mismatched lifetime) defers.
            const shownProven = (s: WorldVisibilitySample): boolean =>
                s.lifetimeMatched === true && s.minimized === false &&
                s.hostHidden === false && s.visible === true;
            if (!shownProven(bracket.before) || !shownProven(bracket.after)) {
                return { status: "not-ready", arrival: [] };
            }
            arrival.push(bracket);
        }
        for (const scope of [...after.views, ...after.selected]) {
            const native = resolve(scope.out, scope.ws);
            if (native === null || !liveViewShowsOn(env, scope.out, native)) {
                return { status: "not-ready", arrival: [] };
            }
        }
        return { status: "proven", arrival };
    };
    // Narrow pre-setter failure reason: a listing/homing mismatch names
    // focus-identity-stale; anything else (unreadable safety) names focus-unreadable.
    const preSetterReason = (target: ObservedWindow, expected: { out: string; ws: string }): FocusNoCallReason => {
        try {
            if (!env.isStillListed(target.ref)) {
                return "focus-identity-stale";
            }
        } catch (error) {
            void error;
            return "focus-unreadable";
        }
        try {
            const live = env.readLiveMembership(target.ref);
            if (live === null || live.out !== expected.out || live.ws !== expected.ws) {
                // A provably pinned window legitimately has no native
                // membership row: that mismatch is not a stale identity.
                // The pinned lane failed on its remaining proof
                // (safety/view/listing), which rides focus-unreadable.
                let pinnedOut: string | null = null;
                try {
                    pinnedOut = env.readLivePinnedMembership?.(target.ref)?.out ?? null;
                } catch (error) {
                    void error;
                    pinnedOut = null;
                }
                return pinnedOut === expected.out ? "focus-unreadable" : "focus-identity-stale";
            }
        } catch (error) {
            void error;
            return "focus-unreadable";
        }
        return "focus-unreadable";
    };
    // 5. Retained focus request: ONE generic consumer keyed by the opaque
    // request id, never cause-specific. Only the latest publication
    // applies (an issuing reply may be skipped outright); the bound id
    // spends once before the native attempt or the safety no-call, even
    // then. A null envelope (or a newer publication on the next reply)
    // cancels unstarted old work through the bounded current-record/
    // retired-revision accounting in the adapter state; stale envelopes
    // and late callbacks cannot reactivate it. No adapter supersession
    // policy: commands, view changes and fences retire core-side and arrive
    // here as null/newer envelopes. A readiness deferral for a
    // selection-backed explicit request never spends: it stays unstarted
    // (no row, no hold) for a later latest snapshot of the same id. Only
    // declared mechanical last-moment safety spends below (native
    // lifetime, freshness, session binding, live visibility reads, and
    // the close-lane foreground baseline for positive-close only:
    // admission and hover keep no unknown-foreground verdict core-side,
    // so only the close lane inherits it here). Explicit-command relies
    // on the live mechanical gates. Raw focusFeedback only (exact
    // id/target/issuing-rev, arrival only when afterShown is non-null);
    // never retried.
    const consumeFocus = (
        focusReq: WorldFocusRequest,
        resolve: (out: string, logical: string) => string | null,
    ): void => {
        if (state.observeFocusEnvelope(focusReq, reply.gen) !== "fresh") return;
        const readFocusPre = (view?: { out: string; native: string | null }): string | null =>
            env.readFocusEvidence === undefined ? readFgNow() : env.readFocusEvidence(view) || null;
        const deferFocus = (): boolean => {
            if (!state.focusChanges.pending()) {
                return false;
            }
            result.stoppedMidApply = true;
            return true;
        };
        const spend = (): boolean => focusPublicationCurrent(state, reply) && state.spendFocus(focusReq.id);
        if (deferFocus()) {
            return;
        }
        if (focusReq.kind === "clear") {
            // clearFocus is false on this host, so core never mints a
            // clear here; a received clear is refused terminally
            // through the ordinary feedback lane (target:null, spent
            // once) and never actuated. Behaviour is otherwise
            // unchanged.
            if (!spend()) {
                result.stoppedMidApply = true;
                return;
            }
            const fg = readFocusPre();
            state.recordFocusFeedback({
                id: focusReq.id,
                target: null,
                rev: focusReq.rev,
                disposition: { kind: "not-called", reason: "focus-unsupported" },
                pre: fg,
                post: fg,
                foregroundProven: false,
                arrival: [],
                attemptMs: stamp,
            });
            state.noteFollowup();
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                traceFocusEval(env, focusReq, "no-call", "unsupported");
            }
            result.held += 1;
            return;
        }
        // Readiness remains independent of intent. Only a terminal
        // mechanical stop without new intent evidence spends.
        let preArrival: WorldArrivalBracket[] | null = null;
        if (focusReq.afterShown !== null) {
            const ready = checkSelectionReady(focusReq.afterShown, resolve);
            if (ready.status === "not-ready") {
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    traceFocusEval(env, focusReq, "deferred", "not-ready");
                }
                return;
            }
            if (ready.status === "stopped") {
                const stoppedFg = readFocusPre();
                if (deferFocus() || !spend()) {
                    result.stoppedMidApply = true;
                    return;
                }
                state.recordFocusFeedback({
                    id: focusReq.id,
                    target: focusReq.target,
                    rev: focusReq.rev,
                    disposition: { kind: "not-called", reason: "focus-superseded" },
                    pre: stoppedFg,
                    post: stoppedFg,
                    foregroundProven: false,
                    arrival: [],
                    attemptMs: stamp,
                });
                state.noteFollowup();
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    traceFocusEval(env, focusReq, "no-call", "superseded");
                }
                result.stoppedMidApply = true;
                return;
            }
            preArrival = ready.arrival;
        }
        const recordFocusCalled = (
            setter: FrameSetter,
            reason: FocusCalledReason,
            pre: string | null,
            post: string | null,
            proven: boolean,
            arrival: WorldArrivalBracket[],
        ): void => {
            state.recordFocusFeedback({
                id: focusReq.id,
                target: focusReq.target,
                rev: focusReq.rev,
                disposition: { kind: "called", setter },
                reason,
                pre,
                post,
                foregroundProven: proven,
                arrival,
                attemptMs: stamp,
            });
            state.noteFollowup();
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                const traceReason = setter === "accepted"
                    ? (reason === "" ? "setter-accepted" : reason)
                    : (reason === "" ? setter : reason);
                traceFocusEval(env, focusReq, "called", traceReason);
            }
        };
        const terminalNoCall = (
            reason: FocusNoCallReason, pre: string | null, post: string | null,
            proven = false, arrival: WorldArrivalBracket[] = [],
        ): void => {
            if (!deferFocus() && spend()) {
                state.recordFocusFeedback({
                    id: focusReq.id,
                    target: focusReq.target,
                    rev: focusReq.rev,
                    disposition: { kind: "not-called", reason },
                    pre,
                    post,
                    foregroundProven: proven,
                    arrival,
                    attemptMs: stamp,
                });
                state.noteFollowup();
                if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                    const decision = reason === "focus-no-reason" ? "equality" : "no-call";
                    const traceReason = reason === "focus-no-reason"
                        ? "already-target"
                        : reason === "focus-foreground-unproven"
                            ? "focus-unproven"
                            : reason.slice(6);
                    traceFocusEval(env, focusReq, decision, traceReason);
                }
            }
        };
        const focusTarget = byWin.get(focusReq.target);
        // Activation scope is frozen by the core. The observation supplies
        // the subject's lifetime, not its current home: an earlier setter in
        // this apply may have moved it. Translate the request's own scope
        // through the accepted reply and check that exact home live.
        // The captured home must still name the request scope, except when
        // this evaluation's positively proven arrival bracket already names
        // that exact target at that exact resolved native destination (a
        // same-apply transfer that landed before focus). Direct and
        // positive-close requests without arrival never bypass the
        // captured-home check, and the live home check below stays
        // mandatory even for a bracketed target.
        const focusNative = resolve(focusReq.out, focusReq.ws);
        const capturedHomed = focusTarget !== undefined && focusNative !== null &&
            focusTarget.out === focusReq.out && focusTarget.ws === focusNative;
        const arrivalProvesDestination = preArrival !== null && preArrival.some((b) =>
            b.win === focusReq.target && b.home !== null &&
            b.home.out === focusReq.out && b.home.ws === focusNative);
        if (focusTarget === undefined || focusNative === null || (!capturedHomed && !arrivalProvesDestination)) {
            const fg = readFocusPre();
            terminalNoCall("focus-identity-stale", fg, fg);
            result.held += 1;
        } else if (observation.gesture || !replyFresh(env, reply, entryObs)) {
            if (midApplyStopped(env, entryObs) || observation.gesture) {
                // A moved local fence supersedes (foreground stamps the
                // fresh live read); a gesture barrier holds the scope.
                const moved = midApplyStopped(env, entryObs) && !observation.gesture;
                const fg = readFocusPre();
                terminalNoCall(moved ? "focus-superseded" : "focus-scope-held", fg, fg);
                result.held += 1;
            } else {
                const fg = readFocusPre();
                terminalNoCall("focus-superseded", fg, fg);
                result.stoppedMidApply = true;
            }
        } else {
            // Arrival brackets sampled BEFORE the spend from the frozen
            // afterShown members only (never rebuilt from later rows);
            // every other focus rides empty. Brackets are factual
            // accounting for the core's frozen arrival set, never adapter
            // verdicts.
            // The probes above are reentrant native reads: a probe may
            // have moved the local fence (or replaced the lifetime under
            // the ref). Recheck freshness and the pre-setter gate
            // immediately before the baseline fork; a moved fence emits a
            // truthful superseded no-call with no actuation, never a write
            // behind external input. A subject-id mismatch against the
            // ref's actual lifetime fails the same way as a stale identity.
            const arrival = preArrival ?? [];
            const expected = { out: focusReq.out, ws: focusNative };
            const view = env.readLiveView(focusReq.out);
            const pre = readFocusPre({ out: focusReq.out, native: view });
            const selfId = readWinIdNow(focusTarget.ref);
            const lifetimeOk = selfId === focusTarget.win || (selfId === null && env.readWindowId === undefined);
            const safe = preSetterOk(env, reply, entryObs, focusTarget, false, expected, env.readFocusEvidence !== undefined, true);
            const finalView = env.readFocusEvidence === undefined ? view : env.readLiveView(focusReq.out);
            const equal = pre === focusReq.target && selfId === focusTarget.win && safe;
            // Reads above can emit native input synchronously, including
            // the final foreground/lifetime read. No native work after this
            // fence until the one-shot focus call.
            if (deferFocus()) {
                return;
            }
            if (!lifetimeOk || !safe || (env.readFocusEvidence !== undefined &&
                (view !== focusNative || finalView !== focusNative)) || !replyFresh(env, reply, entryObs)) {
                const moved = midApplyStopped(env, entryObs);
                const fg = readFocusPre({ out: focusReq.out, native: finalView });
                // A moved fence supersedes; a replaced lifetime under a
                // still-current fence names the stale identity; anything
                // else rides the narrow listing/homing/safety reason.
                const reason: FocusNoCallReason = moved
                    ? "focus-superseded"
                    : !lifetimeOk
                        ? "focus-identity-stale"
                        : preSetterReason(focusTarget, expected);
                terminalNoCall(reason, pre, fg, false, arrival);
                result.stoppedMidApply = true;
            } else if (equal) {
                // Native fallback already at the winner: zero setters, the
                // target equality satisfies first. The sampled arrival
                // still rides: the core settles the frozen arrival set
                // from factual brackets, never from setter disposition.
                terminalNoCall("focus-no-reason", pre, pre, true, arrival);
            } else if (focusReq.cause === "positive-close" && pre === null) {
                // Positive-close only: unknown foreground never dispatches
                // blind. Informative safety no-call, spent, never retried.
                // Admission and hover keep no unknown-foreground verdict
                // (the core retires only the close lane on it), so they
                // rely on the live mechanical gates instead.
                terminalNoCall("focus-foreground-unproven", pre, pre, false, arrival);
                result.held += 1;
            } else if (focusReq.cause === "positive-close" && observation.foregroundKnown !== true) {
                // Positive-close only: the dispatch observation never
                // proved a foreground, so a stable-looking fresh read proves
                // nothing. Informative safety no-call, spent, never retried.
                terminalNoCall("focus-foreground-unproven", pre, pre, false, arrival);
                result.held += 1;
            } else if (focusReq.cause === "positive-close" && env.readFocusEvidence === undefined &&
                pre !== observation.focusedGlobal) {
                // Positive-close only: the fresh read moved since the
                // captured baseline, so newer native input intervened.
                // Never steal focus back; informative safety no-call,
                // spent, never retried.
                terminalNoCall("focus-foreground-changed", pre, pre, false, arrival);
                result.held += 1;
            } else if (spend()) {
                let ok = false;
                let threw = false;
                try {
                    ok = env.focusWindow(focusTarget.ref, { win: focusReq.target, ...expected, view: view ?? focusNative });
                } catch (error) {
                    void error;
                    threw = true;
                }
                // Fresh exact post at the action instant, never inferred
                // from the setter disposition; unknown post never proves.
                const post = readFgNow();
                const proven = fgProvenFor(post, focusTarget);
                if (env.isDebugEnabled === undefined || env.isDebugEnabled()) {
                    env.log(`omnitiler:world:focus-request-attempt req=${reply.req} rev=${reply.rev} target=${focusReq.target} reason=${focusReq.cause}`);
                }
                if (threw || !ok || !proven || env.isDebugEnabled === undefined || env.isDebugEnabled()) {
                    env.log(`omnitiler:world:focus-request-result req=${reply.req} rev=${reply.rev} target=${focusReq.target} reason=${focusReq.cause} outcome=${threw ? "threw" : ok ? "setter-accepted" : "setter-refused"} proven=${proven ? "true" : "false"}`);
                }
                if (!threw && ok && proven) {
                    recordFocusCalled("accepted", "", pre, post, true, arrival);
                    result.effects += 1;
                } else if (threw) {
                    recordFocusCalled("threw", "", pre, post, proven, arrival);
                    result.held += 1;
                } else if (!ok) {
                    recordFocusCalled("refused", "native-refused", pre, post, proven, arrival);
                    result.held += 1;
                } else {
                    recordFocusCalled("accepted", "focus-unproven", pre, post, false, arrival);
                    result.held += 1;
                }
                if (midApplyStopped(env, entryObs)) {
                    result.stoppedMidApply = true;
                }
            }
        }
    };
    const planFocus = reply.rosterPlan?.focus ?? null;
    const memberArrived = (win: string, out: string, native: string): boolean => {
        const row = reply.windows.find((window) => window.win === win);
        const observed = byWin.get(win);
        const frame = row?.frame ?? row?.alloc;
        if (row === undefined || observed === undefined || frame == null || row.floating ||
            row.frame_auth !== "controlled" || row.frame_hold !== "" || row.frame_op !== "") return true;
        return applyTiledFrame(env, entryObs, observed, frame, frameStamp, result, { out, ws: native });
    };
    env.runRoster?.((request, resolve) => {
        if (reply.focusRequest?.id !== request.id) return true;
        consumeFocus(request, resolve);
        return state.observeFocusEnvelope(request, reply.gen) !== "fresh";
    }, memberArrived, result);
    if (planFocus === null || reply.focusRequest?.id !== planFocus.id) {
        if (reply.focusRequest !== null) {
            consumeFocus(reply.focusRequest, (out, logical) => nativeWsOf(reply, out, logical));
        } else {
            state.observeFocusEnvelope(null, reply.gen);
            if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
                focusTraceLast.delete(state);
            }
        }
    }
    return result;
}

export function applyWorldReply(env: ApplyEnv): ApplyResult {
    let windowListPass = false;
    try {
        env.beginWindowListPass?.();
        windowListPass = true;
    } catch (error) {
        void error;
    }
    try {
        return applyWorldReplyPass(env);
    } finally {
        if (windowListPass) {
            try {
                env.endWindowListPass?.();
            } catch (error) {
                void error;
            }
        }
    }
}

// Complete a pre-focus stop with a terminal safety no-call only when no
// new evidence needs core adjudication. The stamp is captured before
// reentrant native work.
function applyWorldReplyPass(env: ApplyEnv): ApplyResult {
    // Original broker dispatch-clock reading, never wall-clock; "0" means
    // unreported (mapped to null for frame attempts; other lanes keep "0").
    // Captured before native setters can reenter and move it.
    const stamp = isCanonicalU64(env.state.lastClock) ? env.state.lastClock : "0";
    const frameStamp = stamp === "0" ? null : stamp;
    const result = runApply(env, stamp, frameStamp);
    if (!result.stoppedMidApply) {
        return result;
    }
    const { state, reply } = env;
    const readFgNow = (): string | null => {
        try {
            const id = env.readActiveWindowId?.() ?? null;
            return typeof id === "string" && isOpaqueId(id) ? id : null;
        } catch (error) {
            void error;
            return null;
        }
    };
    const focusReq = reply.rosterPlan?.focus?.id === reply.focusRequest?.id ? null : reply.focusRequest;
    if (focusReq !== null && focusPublicationCurrent(state, reply) &&
        state.observeFocusEnvelope(focusReq, reply.gen) === "fresh") {
        if (state.focusChanges.pending()) {
            return result;
        }
        const fg = env.readFocusEvidence === undefined ? readFgNow() : env.readFocusEvidence() || null;
        if (state.focusChanges.pending() || !focusPublicationCurrent(state, reply) || !state.spendFocus(focusReq.id)) {
            return result;
        }
        state.recordFocusFeedback({
            id: focusReq.id,
            target: focusReq.kind === "window" ? focusReq.target : null,
            rev: focusReq.rev,
            disposition: { kind: "not-called", reason: "focus-superseded" },
            pre: fg,
            post: fg,
            foregroundProven: false,
            arrival: [],
            attemptMs: stamp,
        });
        state.noteFollowup();
        if (typeof __OMNITILER_TRACE__ === "string" && __OMNITILER_TRACE__ === "1") {
            traceFocusEval(env, focusReq, "no-call", "superseded");
        }
        result.held += 1;
    }
    return result;
}
