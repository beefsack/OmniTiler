// Thin GNOME World v4 protocol client over an injected async transport.
// Only host-neutral shared codecs from ts/world-client are used: the
// handshake/settings builders and parsers, the capture envelope builder,
// the wait envelope builder, and the strict reply parsers. No KWin-only
// fact, type, or raw lane crosses this boundary: captures carry plain
// inner report JSON (never nativeGesture/cursorWindow/nativeInvalidWitness
// raw lanes), capabilities/identity are the shell-supplied truthful
// values (ProcessId declared unavailable), clocks come only from broker
// replies, and feedback/attempt rows are exactly what the shell puts in
// its inner report. This module never observes or actuates native state.

import {
    buildCaptureEnvelope,
    buildHandshakeRequest,
    buildLifecycleHint,
    buildResumeRequest,
    buildSettingsRequest,
    buildWaitRequest,
    compareU64,
    encodeInlineCommands,
    INTENT_READ_METHOD,
    INTENT_STORE_TIMEOUT_MS,
    INTENT_WRITE_METHOD,
    incrementU64,
    isCanonicalU64,
    isCoreWorldReply,
    isOpaqueId,
    isWorldRejection,
    isWorldWaitReply,
    MAX_INLINE_COMMANDS,
    parseHandshakeReply,
    parseLifecycleBoundError,
    parseLifecycleReply,
    parseLifecycleSetupError,
    parseResumeReply,
    parseSettingsReply,
    parseSetupError,
    parseWorldReply,
    utf8ByteLength,
    WORLD_MAX_REQUEST_BYTES,
    type ApplicationIdentity,
    type ConnectionError,
    type HandshakeReply,
    type HostCapabilities,
    type LifecycleHintKind,
    type LifecycleReply,
    type LifecycleSetupError,
    type ResumeReply,
    type SettingsReply,
    type WorldInlineCommandEntry,
    type WorldReply,
    type WorldRejection,
    type WorldWaitReply,
} from "../../ts/world-client/src/index";
import {
    GnomeTransportError,
    PLANNER_DESCRIBE_METHOD,
    PLANNER_DISCOVER_METHOD,
    PLANNER_TRUSTED_OWNER,
    PLANNER_WAIT_METHOD,
    PLANNER_SERVICE,
    type GnomeDbusTransport,
} from "./dbus-client";

export { PLANNER_CALL_TIMEOUT_MS, PLANNER_WAIT_TIMEOUT_MS } from "./dbus-client";

export type GnomeClientTransportKind =
    | "busy"
    | "unavailable"
    | "timeout"
    | "cancelled"
    | "oversized"
    | "malformed"
    | "not-bound"
    | "superseded"
    | "unauthorized"
    | "unsupported";

export type GnomeClientOutcome<T> =
    | { readonly status: "ok"; readonly value: T }
    | { readonly status: "rejected"; readonly kind: string; readonly message: string; readonly gen: string }
    | { readonly status: "transport"; readonly kind: GnomeClientTransportKind; readonly message: string };

// GN5 resume outcomes, spelled so the bind sequencer never has to
// guess: `ok` adopts the grant (awaiting-proof until the first
// correlated accepted capture commits); `refused` is the broker's
// definite setup refusal (nothing adopted, handshake next);
// `lost` means a resume request WAS sent but no usable grant was
// adopted (timeout, malformed or uncorrelated reply, superseded
// flight) - a lost grant has no replay, so the caller must
// handshake explicitly and never retry resume; `transport` means
// nothing was sent (local gate), so a later event may retry.
export type GnomeResumeOutcome =
    | { readonly status: "ok"; readonly value: ResumeReply }
    | { readonly status: "refused"; readonly kind: LifecycleSetupError["kind"]; readonly message: string; readonly gen: string }
    | { readonly status: "lost"; readonly kind: string; readonly message: string }
    | { readonly status: "transport"; readonly kind: GnomeClientTransportKind; readonly message: string };

export interface GnomeCaptureOutcome {
    readonly reply: WorldReply;
    readonly clock: string;
    readonly exactBytes: string;
    // True when a newer native invalidation was noted while this capture
    // was in flight. The broker reply is still consumed (clock/floor
    // advance from it, inline outcomes stay positional), but the shell
    // must not apply its desired state: re-observe and capture fresh.
    readonly staleReply: boolean;
}

// Capture-lane admission evidence: `not-admitted` means the broker
// provably never admitted this capture (a known pre-send refusal, a
// pre-evaluation transport busy/not-ready, or a gen+source+
// nativeInvalid triple-correlated bound refusal other than
// `source-reused`); `ambiguous` means admission is unknown, so only
// exact-byte replay (or a fail-closed drop) is safe, never a fresh
// retry. Every non-ok outcome of `capture`/`resendLastCapture`
// carries it; `resendLastCapture` outcomes are always `ambiguous`
// because a refusal on the replay flight resolves nothing about
// the original attempt.
export type GnomeCaptureAdmission = "not-admitted" | "ambiguous";

export type GnomeCaptureClientOutcome =
    | { readonly status: "ok"; readonly value: GnomeCaptureOutcome }
    | { readonly status: "rejected"; readonly kind: string; readonly message: string; readonly gen: string; readonly admission: GnomeCaptureAdmission }
    | { readonly status: "transport"; readonly kind: GnomeClientTransportKind; readonly message: string; readonly admission: GnomeCaptureAdmission };

export type GnomeSettingsValues = ReadonlyArray<readonly [string, unknown]>;

export interface GnomeWorldClientOptions {
    readonly transport: GnomeDbusTransport;
    readonly identity: ApplicationIdentity;
    readonly capabilities: HostCapabilities;
    // Fresh opaque adapter lifetime per construction/rebind/reset. The
    // shell injects GLib.uuid_string_random in GJS; tests inject a
    // counter. Default (no provider) mints a random opaque id.
    readonly adapterIdProvider?: () => string;
    readonly onBound?: () => void;
    // The reset reason that ended the session (broker exit,
    // owner replacement, generation mismatch, ...): the shell
    // fences visibility release by it (section 7 release paths).
    readonly onSessionLost?: (reason: string) => void;
    // A timeout or transport failure on any in-flight call (hung
    // broker, section 7): the shell releases hidden windows and
    // rebinds; the call itself still surfaces its normal transport
    // outcome to its caller. Superseded-epoch and disposed calls
    // never notify, and local cancellations do not either.
    readonly onTransportFailure?: (method: string, kind: string) => void;
    readonly onPlannerAppeared?: () => void;
    // Gio timeout_msec values forwarded to the transport (the single
    // timeout stack). Defaults: 2 s data calls, 25 s parked wait.
    readonly callTimeoutMs?: number;
    readonly waitTimeoutMs?: number;
}

interface PendingWait {
    readonly epoch: number;
    readonly nonce: string;
    readonly gen: string;
}

function defaultAdapterId(): string {
    const scope = globalThis as { crypto?: { randomUUID?: () => string } };
    const uuid = scope.crypto?.randomUUID?.();
    if (typeof uuid === "string" && uuid !== "") {
        return uuid;
    }
    return `gnome-${Math.floor(Math.random() * 0xffffffff).toString(16)}`;
}

// Opaque-id minting: provider output must already be a valid Id. A
// provider returning an invalid spelling fails closed to a random
// fallback rather than sending a malformed handshake.
function mintAdapterId(provider: (() => string) | undefined): string {
    let candidate: string | null = null;
    try {
        candidate = provider?.() ?? null;
    } catch (error) {
        void error;
        candidate = null;
    }
    if (candidate !== null && isOpaqueId(candidate)) {
        return candidate;
    }
    const fallback = defaultAdapterId();
    return isOpaqueId(fallback) ? fallback : "gnome-world-adapter";
}

function transportOutcome(error: unknown): GnomeClientOutcome<never> {
    if (error instanceof GnomeTransportError) {
        const kind: GnomeClientTransportKind = error.kind === "not-ready" ? "unavailable" : error.kind;
        return { status: "transport", kind, message: error.message };
    }
    return { status: "transport", kind: "unavailable", message: "service unavailable" };
}

function rejectionOf(parsed: WorldRejection): GnomeClientOutcome<never> {
    return { status: "rejected", kind: parsed.kind, message: parsed.message, gen: parsed.gen };
}

function rejectedOutcome(error: ConnectionError): GnomeClientOutcome<never> {
    return { status: "rejected", kind: error.kind, message: error.message, gen: error.gen };
}

function localTransport(kind: GnomeClientTransportKind, message: string): GnomeClientOutcome<never> {
    return { status: "transport", kind, message };
}

function captureTransport(
    kind: GnomeClientTransportKind,
    message: string,
    admission: GnomeCaptureAdmission,
): GnomeCaptureClientOutcome {
    return { status: "transport", kind, message, admission };
}

function captureRejection(
    kind: string,
    message: string,
    gen: string,
    admission: GnomeCaptureAdmission,
): GnomeCaptureClientOutcome {
    return { status: "rejected", kind, message, gen, admission };
}

// Transport failure on a capture flight. Only busy (the broker's
// single-flight guard refuses before evaluation) and the original
// not-ready kind (never sent) are known pre-evaluation; generic
// unavailable/disconnected/no-reply, timeout, oversized-reply and
// every other post-send failure leave admission unknown. Replay
// flights pass fresh=false and are always ambiguous.
function captureTransportOutcome(error: unknown, fresh: boolean): GnomeCaptureClientOutcome {
    if (error instanceof GnomeTransportError) {
        const kind: GnomeClientTransportKind = error.kind === "not-ready" ? "unavailable" : error.kind;
        const admission: GnomeCaptureAdmission =
            fresh && (error.kind === "busy" || error.kind === "not-ready") ? "not-admitted" : "ambiguous";
        return { status: "transport", kind, message: error.message, admission };
    }
    return { status: "transport", kind: "unavailable", message: "service unavailable", admission: "ambiguous" };
}

// The GNOME capability fence: ProcessId is unavailable on Wayland/
// Flatpak (pid 0 / sandboxed). A shell supplying a processId identity
// while hiding the fact (or vice versa) would fabricate own-process
// truth; both spellings refuse before any byte is sent. Window rows
// likewise must carry processId null (shell observe duty; the shared
// producer spells whatever it is given, so the conformance suite pins
// null rows through the real broker).
export function checkGnomeProcessIdDeclarations(
    identity: ApplicationIdentity,
    capabilities: HostCapabilities,
): boolean {
    const unavailable = capabilities.unavailableFacts;
    if (unavailable.indexOf("processId") < 0) {
        return false;
    }
    if (identity.processId !== null) {
        return false;
    }
    // The shared handshake grammar also couples a null executable to
    // a declared "executable" unavailability (and a present value to
    // its absence). Pin the GNOME spelling of that coupling here so
    // the client refuses locally instead of at the builder: GNOME
    // declares both processId and executable unavailable with null
    // identity fields, never a fabricated own-process/executable.
    if (identity.executable === null && unavailable.indexOf("executable") < 0) {
        return false;
    }
    if (identity.executable !== null && unavailable.indexOf("executable") >= 0) {
        return false;
    }
    return true;
}

export class GnomeWorldClient {
    private readonly transport: GnomeDbusTransport;
    private identity: ApplicationIdentity;
    private capabilities: HostCapabilities;
    private readonly adapterIdProvider: (() => string) | undefined;
    private readonly onBound: (() => void) | undefined;
    private readonly onSessionLost: ((reason: string) => void) | undefined;
    private readonly onTransportFailure: ((method: string, kind: string) => void) | undefined;
    private readonly onPlannerAppeared: (() => void) | undefined;
    private readonly callTimeoutMs: number;
    private readonly waitTimeoutMs: number;

    private adapter: string;
    private gen: string | null = null;
    // Unique planner owner pinned at bind. Every later call fences
    // send and receive against it; a different (or vanished) owner
    // supersedes the session instead of straddling two brokers.
    private boundOwner: string | null = null;
    private clock: string | null = null;
    private settingsRev = "0";
    private sourceSeq = "0";
    private requestCounter = 0;
    private floor = "0";
    private epoch = 0;
    private disposed = false;
    private captureFlight = false;
    // Identity of the current capture flight. A settle path releases
    // the flight only when its token still matches, so a reset/
    // cancelled capture can never clear a newer capture's flight.
    private captureFlightToken: object | null = null;
    private lastCaptureBytes: string | null = null;
    private lastCaptureSource: string | null = null;
    // Inline batch size the retained capture was sent with (0 when
    // commandless). Replay fences its reply against this count.
    private lastCaptureInlineCount = 0;
    // The watermark the retained capture was sent under. Replay
    // staleness compares the current floor against THIS watermark,
    // never against the floor at replay time.
    private lastCaptureWatermark: string | null = null;
    private pendingWait: PendingWait | null = null;
    private waitCursor = "0";
    private plannerPresent = false;
    // Unique planner owner from the latest non-duplicate appeared
    // edge. A re-announcement of this same owner is inert; a
    // different owner is a replacement (see watchBusNames).
    private plannerOwner: string | null = null;
    private unwatchPlanner: (() => void) | null = null;
    private unwatchOwner: (() => void) | null = null;
    private sessionLostNotified = false;
    // Selected `org.gnome.Shell` owner: latest non-duplicate
    // appearance (`trustedOwner`) and the owner pinned at the
    // current bind when one was known then (`boundTrustedOwner`).
    // Direct replacement (#22) or loss of the pinned owner while
    // bound retires the session exactly like a vanish.
    private trustedOwner: string | null = null;
    private boundTrustedOwner: string | null = null;
    // GN5 proof gate: true from resume adoption until the first
    // correlated accepted capture commits. While true, waits and
    // inline-carrying captures refuse locally and handshake refuses
    // to abandon the slot; settings (the freshness release) and
    // the commandless proof capture itself stay legal.
    private proofPending = false;
    // Local resume gate: set once a resume request is actually
    // SENT (never by a pre-send local refusal), never cleared for
    // this client instance. A sent resume is never retried - a
    // refusal or a lost grant goes to an explicit handshake.
    private resumeSent = false;

    constructor(options: GnomeWorldClientOptions) {
        this.transport = options.transport;
        this.identity = options.identity;
        this.capabilities = options.capabilities;
        this.adapterIdProvider = options.adapterIdProvider;
        this.onBound = options.onBound;
        this.onSessionLost = options.onSessionLost;
        this.onTransportFailure = options.onTransportFailure;
        this.onPlannerAppeared = options.onPlannerAppeared;
        this.callTimeoutMs = options.callTimeoutMs ?? 2000;
        this.waitTimeoutMs = options.waitTimeoutMs ?? 25000;
        this.adapter = mintAdapterId(this.adapterIdProvider);
        this.watchBusNames();
    }

    get bound(): boolean {
        return this.gen !== null && !this.disposed;
    }

    get generation(): string | null {
        return this.gen;
    }

    get adapterId(): string {
        return this.adapter;
    }

    // Last broker-supplied dispatch clock. Never local time: null until
    // a bound capture reply lands, reset with the lifetime.
    get brokerClock(): string | null {
        return this.clock;
    }

    get plannerAppeared(): boolean {
        return this.plannerPresent;
    }

    // True while a resumed generation awaits its first-capture
    // proof commit. The shell must send settings then a
    // commandless capture; no wait may park until the proof lands.
    get awaitingProof(): boolean {
        return this.proofPending;
    }

    // True once a resume request has actually been sent by this
    // client instance. Bind retries must handshake from here,
    // never re-send resume.
    get resumeAttempted(): boolean {
        return this.resumeSent;
    }

    private watchBusNames(): void {
        this.unwatchPlanner = this.transport.watchName(
            PLANNER_SERVICE,
            (owner) => {
                // Same-owner re-announcement: inert (no appearance, no
                // reset), whether bound or not.
                if (owner === this.plannerOwner) {
                    return;
                }
                const boundToDifferent =
                    this.gen !== null && this.boundOwner !== null && owner !== this.boundOwner;
                this.plannerOwner = owner;
                this.plannerPresent = true;
                if (boundToDifferent) {
                    // Appeared-with-new-owner while bound: the bound
                    // lifetime belonged to the old owner. Retire it
                    // whether or not a vanish preceded the appearance;
                    // Gio's vanish+appear pairing is never relied on.
                    // reset notifies session loss (once per bind).
                    this.reset("planner-owner-replaced");
                }
                // First appearance and owner replacement both (re)bind
                // under the new owner; a replacement while unbound just
                // re-arms the binder against the new owner.
                this.onPlannerAppeared?.();
            },
            () => {
                this.plannerPresent = false;
                this.plannerOwner = null;
                if (this.gen !== null) {
                    this.reset("planner-vanished");
                }
            },
        );
        this.unwatchOwner = this.transport.watchName(
            PLANNER_TRUSTED_OWNER,
            (owner) => {
                // Owner appearance alone never binds. Same-owner
                // re-announcement is inert; a different owner while
                // bound to a pinned trusted owner is a direct
                // replacement (#22): retire the session and fence
                // in-flight work now, with no vanish edge owed and
                // no rebind callback (recovery stays event-driven,
                // no idle retry). A first appearance after a bind
                // that pinned no trusted owner (initial watch
                // ordering race) is adopted as the bound owner.
                if (owner === this.trustedOwner) {
                    return;
                }
                const pinned = this.boundTrustedOwner;
                this.trustedOwner = owner;
                if (this.gen !== null && pinned !== null && owner !== pinned) {
                    this.reset("trusted-owner-replaced");
                } else if (this.gen !== null && pinned === null) {
                    this.boundTrustedOwner = owner;
                }
            },
            () => {
                this.trustedOwner = null;
                if (this.gen !== null) {
                    this.reset("owner-vanished");
                }
            },
        );
    }

    private nextRequestId(prefix: string): string {
        this.requestCounter += 1;
        const suffix = this.requestCounter.toString(36);
        const candidate = `${prefix}-${suffix}`;
        return isOpaqueId(candidate) ? candidate : `${prefix}-fallback`;
    }

    private failSessionLost(reason: string): void {
        if (this.sessionLostNotified || this.disposed) {
            return;
        }
        this.sessionLostNotified = true;
        try {
            this.onSessionLost?.(reason);
        } catch (error) {
            void error;
        }
    }

    /**
     * Drop everything lifetime-bound. A fresh opaque adapter is minted
     * so no stale correlation can collide with the next lifetime; the
     * settings revision restarts only under a new handshake (the shell
     * re-sends settings immediately after).
     */
    reset(reason?: string): void {
        this.epoch += 1;
        const wasBound = this.gen !== null;
        this.gen = null;
        this.boundOwner = null;
        this.boundTrustedOwner = null;
        this.proofPending = false;
        try {
            this.transport.cancelInFlight();
        } catch (error) {
            void error;
        }
        this.clock = null;
        this.settingsRev = "0";
        this.sourceSeq = "0";
        this.floor = "0";
        this.waitCursor = "0";
        this.captureFlight = false;
        this.captureFlightToken = null;
        this.clearCaptureReplay();
        this.pendingWait = null;
        this.adapter = mintAdapterId(this.adapterIdProvider);
        if (wasBound) {
            this.failSessionLost(
                typeof reason === "string" && reason !== "" ? reason : "session-lost",
            );
        }
    }

    /**
     * Fixed-capability change (selector scope, dynamic roster, ...):
     * declarations are immutable per lifetime, so this is a reset plus
     * new declarations. The shell must handshake + settings again;
     * captures before that refuse not-bound locally.
     */
    rebindCapabilities(identity: ApplicationIdentity, capabilities: HostCapabilities): void {
        this.identity = identity;
        this.capabilities = capabilities;
        this.reset("rebind");
    }

    /**
     * Latest-only native-invalidation floor. The shell notes every
     * native event here, even mid-flight. Returns false when the note
     * is at or below the current floor (stale callback, ignored).
     */
    noteNativeInvalid(watermark: string): boolean {
        if (!isCanonicalU64(watermark)) {
            return false;
        }
        if (compareU64(watermark as string, this.floor) <= 0) {
            return false;
        }
        this.floor = watermark as string;
        return true;
    }

    get nativeInvalidFloor(): string {
        return this.floor;
    }

    // Single timeout stack: the Gio timeout_msec inside the transport
    // call. This client owns no timer of its own. fenceGeneration is
    // the intent lane's generation captured at send (undefined on
    // every other lane): a same-owner re-handshake adopts a new gen
    // with no epoch bump, so the epoch guard alone cannot fence it.
    private async transportCall(method: string, payload: string, timeoutMs: number, fenceGeneration?: string | null): Promise<string> {
        const epoch = this.epoch;
        try {
            return await this.transport.call(method, payload, { timeoutMs });
        } catch (error) {
            const failure = error instanceof GnomeTransportError
                ? error
                : new GnomeTransportError("unavailable", "service unavailable");
            if (!this.disposed && epoch === this.epoch && failure.kind !== "cancelled"
                && (fenceGeneration === undefined || fenceGeneration === this.gen)) {
                try {
                    this.onTransportFailure?.(method, failure.kind);
                } catch (notifyError) {
                    void notifyError;
                }
            }
            throw failure;
        }
    }

    // Intent-store lane (Read/WriteFloatIntent only), at the store's
    // 2 s bound on the single Gio timeout stack. The generation
    // captured at send fences the failure notification alongside
    // transportCall's epoch guard. Other methods refuse locally, unsent.
    async callIntentRequest(method: string, payload: string): Promise<string> {
        if (method !== INTENT_READ_METHOD && method !== INTENT_WRITE_METHOD) {
            throw new GnomeTransportError("unsupported", "intent lane only");
        }
        return this.transportCall(method, payload, INTENT_STORE_TIMEOUT_MS, this.gen);
    }

    private clearCaptureReplay(): void {
        this.lastCaptureBytes = null;
        this.lastCaptureSource = null;
        this.lastCaptureWatermark = null;
        this.lastCaptureInlineCount = 0;
    }

    // Positional inline fence: a capture that carried a nonempty
    // bounded inline batch must be answered with exactly one
    // positional result per command, in order; a commandless
    // capture must carry no inline lane at all. Anything else is a
    // correlation failure and refuses before clock/floor advance.
    private inlineFenceFailure(sentInlineCount: number, reply: WorldReply): boolean {
        if (sentInlineCount === 0) {
            return reply.inlineResults !== undefined;
        }
        return reply.inlineResults === undefined || reply.inlineResults.length !== sentInlineCount;
    }

    // GN5 bound lifecycle refusals on the capture lane, parsed with
    // the strict lifecycle bound codec (duplicate scan, closed
    // kinds). Non-null only for lifecycle kinds: a correlated
    // resume-proof-failed seals the session locally (reset, like
    // generation-mismatch); a correlated lifecycle-unavailable
    // leaves the proof slot open and advances the broker position
    // like any correlated bound refusal; lifecycle-shaped but
    // strict-malformed or uncorrelated refusals move nothing.
    private lifecycleBoundOutcome(
        text: string,
        kind: string,
        gen: string,
        source: string,
        watermark: string,
        exactReplay: boolean,
    ): GnomeCaptureClientOutcome | null {
        if (kind !== "resume-proof-failed" && kind !== "lifecycle-unavailable") {
            return null;
        }
        const bound = parseLifecycleBoundError(text);
        if (bound === null || bound.gen !== gen || bound.source !== source || bound.nativeInvalid !== watermark) {
            return captureTransport("malformed", "lifecycle bound refusal malformed", "ambiguous");
        }
        const admission: GnomeCaptureAdmission = exactReplay ? "ambiguous" : "not-admitted";
        if (bound.kind === "resume-proof-failed") {
            this.reset("resume-proof-failed");
            return captureRejection(bound.kind, bound.message, bound.gen, admission);
        }
        this.clearCaptureReplay();
        if (compareU64(bound.nativeInvalid, this.floor) > 0) {
            this.floor = bound.nativeInvalid;
        }
        this.clock = bound.clock;
        return captureRejection(bound.kind, bound.message, bound.gen, admission);
    }

    private beginFlight(): object {
        const token: object = {};
        this.captureFlightToken = token;
        this.captureFlight = true;
        return token;
    }

    private releaseFlight(token: object): void {
        if (this.captureFlightToken === token) {
            this.captureFlightToken = null;
            this.captureFlight = false;
        }
    }

    private ownerAtSend(): string | null {
        if (this.boundOwner === null) {
            return null;
        }
        return this.transport.currentOwner === this.boundOwner ? this.boundOwner : null;
    }

    private ownerFenceFailure(owner: string | null): GnomeClientOutcome<never> | null {
        if (owner === null || this.transport.currentOwner !== owner) {
            return localTransport("superseded", "planner owner changed");
        }
        return null;
    }

    // Trusted-owner fence for bind flights (handshake/resume) that
    // start unbound: a replacement while bound resets (epoch
    // fence), but mid-flight there is no session to reset, so the
    // flight itself must refuse. A null snapshot means no trusted
    // owner had been seen at send time; the first appearance
    // during the flight is adopted at commit, not fenced.
    private trustedChangedSince(trustedAtSend: string | null): boolean {
        return trustedAtSend !== null && this.trustedOwner !== trustedAtSend;
    }

    async handshake(): Promise<GnomeClientOutcome<HandshakeReply>> {
        if (this.disposed) {
            return localTransport("unavailable", "client disposed");
        }
        if (this.proofPending) {
            // Never abandon a resumed proof slot with a handshake:
            // the slot commits on the accepted capture or seals on
            // its bound refusal (which resets), and only then may
            // the caller handshake explicitly.
            return localTransport("busy", "awaiting resume proof");
        }
        if (!checkGnomeProcessIdDeclarations(this.identity, this.capabilities)) {
            return localTransport("malformed", "processId declaration mismatch");
        }
        const owner = this.transport.currentOwner;
        if (owner === null) {
            return localTransport("unavailable", "planner not present");
        }
        const req = this.nextRequestId("hs");
        const payload = buildHandshakeRequest(this.adapter, req, this.identity, this.capabilities);
        if (payload === null) {
            return localTransport("malformed", "handshake request refused");
        }
        const epoch = this.epoch;
        const trustedAtSend = this.trustedOwner;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_DISCOVER_METHOD, payload, this.callTimeoutMs);
        } catch (error) {
            return transportOutcome(error);
        }
        if (this.disposed || epoch !== this.epoch) {
            return localTransport("superseded", "session superseded");
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return ownerFailure;
        }
        if (this.trustedChangedSince(trustedAtSend)) {
            return localTransport("superseded", "trusted owner changed");
        }
        const setupError = parseSetupError(text);
        if (setupError !== null) {
            return rejectedOutcome(setupError);
        }
        const reply = parseHandshakeReply(text);
        if (reply === null) {
            return localTransport("malformed", "handshake reply malformed");
        }
        if (reply.adapter !== this.adapter || reply.req !== req) {
            return localTransport("malformed", "handshake reply correlation mismatch");
        }
        if (reply.ready || reply.gen === null || reply.kind !== "") {
            // ready:true never binds here (mirrors the shared parser
            // note); a refusal kind surfaces as rejected above via the
            // setup lane, so anything else is malformed for binding.
            if (reply.kind !== "") {
                return { status: "rejected", kind: reply.kind, message: reply.kind, gen: "" };
            }
            return localTransport("malformed", "handshake reply does not bind");
        }
        this.gen = reply.gen;
        this.boundOwner = owner;
        this.boundTrustedOwner = this.trustedOwner;
        this.proofPending = false;
        this.clock = null;
        this.settingsRev = "0";
        this.sourceSeq = "0";
        this.floor = "0";
        this.waitCursor = "0";
        this.clearCaptureReplay();
        this.sessionLostNotified = false;
        try {
            this.onBound?.();
        } catch (error) {
            void error;
        }
        return { status: "ok", value: reply };
    }

    /**
     * GN5 retained-session resume from this (new enable) lifetime.
     * Sends the closed resume arm on DiscoverWorld under this
     * lifetime's fresh adapter; on a correlated grant it adopts
     * the new generation at the granted floors (source/settings/
     * clock) with a fresh epoch and enters awaiting-proof. Sends
     * nothing while bound, awaiting proof, unowned, or after any
     * earlier sent resume: a refusal or a lost grant is terminal
     * for resume here and the caller handshakes explicitly.
     */
    async resume(workspaceCount: number): Promise<GnomeResumeOutcome> {
        if (this.disposed) {
            return { status: "transport", kind: "unavailable", message: "client disposed" };
        }
        if (this.proofPending) {
            return { status: "transport", kind: "busy", message: "awaiting resume proof" };
        }
        if (this.gen !== null) {
            return { status: "transport", kind: "busy", message: "already bound" };
        }
        if (this.resumeSent) {
            return { status: "lost", kind: "resume-already-attempted", message: "resume already attempted; handshake explicitly" };
        }
        if (!checkGnomeProcessIdDeclarations(this.identity, this.capabilities)) {
            return { status: "transport", kind: "malformed", message: "processId declaration mismatch" };
        }
        const owner = this.transport.currentOwner;
        if (owner === null) {
            return { status: "transport", kind: "unavailable", message: "planner not present" };
        }
        const req = this.nextRequestId("resume");
        const payload = buildResumeRequest(this.adapter, req, this.identity, this.capabilities, workspaceCount);
        if (payload === null) {
            return { status: "transport", kind: "malformed", message: "resume request refused" };
        }
        const epoch = this.epoch;
        const trustedAtSend = this.trustedOwner;
        // The request is sent from here: latch the local gate even
        // if the reply is lost, so no retry can re-send resume.
        this.resumeSent = true;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_DISCOVER_METHOD, payload, this.callTimeoutMs);
        } catch (error) {
            const failure = error instanceof GnomeTransportError
                ? error
                : new GnomeTransportError("unavailable", "service unavailable");
            return {
                status: "lost",
                kind: failure.kind === "not-ready" ? "unavailable" : failure.kind,
                message: failure.message,
            };
        }
        if (this.disposed || epoch !== this.epoch) {
            return { status: "lost", kind: "superseded", message: "session superseded" };
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return { status: "lost", kind: "superseded", message: "planner owner changed" };
        }
        if (this.trustedChangedSince(trustedAtSend)) {
            return { status: "lost", kind: "superseded", message: "trusted owner changed" };
        }
        const setupError = parseLifecycleSetupError(text);
        if (setupError !== null) {
            return { status: "refused", kind: setupError.kind, message: setupError.message, gen: setupError.gen };
        }
        const reply = parseResumeReply(text);
        if (reply === null) {
            return { status: "lost", kind: "malformed", message: "resume reply malformed" };
        }
        if (reply.adapter !== this.adapter || reply.req !== req) {
            return { status: "lost", kind: "malformed", message: "resume reply correlation mismatch" };
        }
        // Fresh epoch: anything captured before adoption (waits,
        // flights, replay) is fenced by the bump below plus the
        // cleared lanes. The adapter stays the requesting one -
        // the broker bound the grant to it.
        this.epoch += 1;
        this.gen = reply.gen;
        this.boundOwner = owner;
        this.boundTrustedOwner = this.trustedOwner;
        this.settingsRev = reply.settingsRev;
        this.sourceSeq = reply.sourceFloor;
        this.clock = reply.clock;
        this.floor = "0";
        this.waitCursor = "0";
        this.pendingWait = null;
        this.captureFlight = false;
        this.captureFlightToken = null;
        this.clearCaptureReplay();
        this.proofPending = true;
        this.sessionLostNotified = false;
        try {
            this.onBound?.();
        } catch (error) {
            void error;
        }
        return { status: "ok", value: reply };
    }

    /**
     * GN5 lifecycle hint for the retiring binding (teardown):
     * snapshots adapter/generation/owner synchronously, sends the
     * closed hint arm untracked (null cancellable, no auto-start)
     * and validates the acknowledgement purely against that
     * snapshot. Never mutates session state: the caller retires
     * locally without waiting, and dispose/reset racing the reply
     * cannot fence or resurrect anything. Unbound (or owner
     * changed) sends nothing.
     */
    async lifecycleHint(kind: LifecycleHintKind): Promise<GnomeClientOutcome<LifecycleReply>> {
        if (this.disposed) {
            return localTransport("unavailable", "client disposed");
        }
        const gen = this.gen;
        if (gen === null) {
            return localTransport("not-bound", "no bound generation");
        }
        if (this.boundOwner === null || this.transport.currentOwner !== this.boundOwner) {
            return localTransport("superseded", "planner owner changed");
        }
        const adapter = this.adapter;
        const req = this.nextRequestId("hint");
        const payload = buildLifecycleHint(kind, adapter, req, gen);
        if (payload === null) {
            return localTransport("malformed", "lifecycle hint refused");
        }
        let text: string;
        try {
            text = await this.transport.sendLifecycleHint(payload);
        } catch (error) {
            return transportOutcome(
                error instanceof GnomeTransportError
                    ? error
                    : new GnomeTransportError("unavailable", "service unavailable"),
            );
        }
        const setupError = parseSetupError(text);
        if (setupError !== null) {
            return rejectedOutcome(setupError);
        }
        const reply = parseLifecycleReply(text);
        if (reply === null) {
            return localTransport("malformed", "lifecycle reply malformed");
        }
        if (reply.adapter !== adapter || reply.req !== req || reply.gen !== gen) {
            return localTransport("malformed", "lifecycle reply correlation mismatch");
        }
        return { status: "ok", value: reply };
    }

    async settings(values: GnomeSettingsValues): Promise<GnomeClientOutcome<SettingsReply>> {
        if (this.disposed) {
            return localTransport("unavailable", "client disposed");
        }
        const gen = this.gen;
        if (gen === null) {
            return localTransport("not-bound", "no bound generation");
        }
        const next = incrementU64(this.settingsRev);
        if (next === null) {
            return localTransport("malformed", "settings revision exhausted");
        }
        const req = this.nextRequestId("set");
        const payload = buildSettingsRequest(this.adapter, gen, req, next, values);
        if (payload === null) {
            return localTransport("malformed", "settings request refused");
        }
        const owner = this.ownerAtSend();
        if (owner === null) {
            return localTransport("superseded", "planner owner changed");
        }
        this.settingsRev = next;
        const epoch = this.epoch;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_DISCOVER_METHOD, payload, this.callTimeoutMs);
        } catch (error) {
            return transportOutcome(error);
        }
        if (this.disposed || epoch !== this.epoch || this.gen !== gen) {
            return localTransport("superseded", "session superseded");
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return ownerFailure;
        }
        const setupError = parseSetupError(text);
        if (setupError !== null) {
            if (setupError.kind === "generation-mismatch") {
                this.reset("settings-generation-mismatch");
            }
            return rejectedOutcome(setupError);
        }
        const reply = parseSettingsReply(text);
        if (reply === null) {
            return localTransport("malformed", "settings reply malformed");
        }
        if (reply.adapter !== this.adapter || reply.gen !== gen || reply.req !== req || reply.rev !== next) {
            return localTransport("malformed", "settings reply correlation mismatch");
        }
        return { status: "ok", value: reply };
    }

    private inlineJson(commands: readonly WorldInlineCommandEntry[] | undefined): string | null | undefined {
        if (commands === undefined || commands.length === 0) {
            return undefined;
        }
        // Ordered bounded batch: the shared v4 cap is a local refuse,
        // never a truncation (dropping commands would silently
        // renumber the positional results the caller depends on).
        if (commands.length > MAX_INLINE_COMMANDS) {
            return null;
        }
        // Serialized by the shared typed inline encoder: proofless
        // entries keep their plain spelling, entries carrying a
        // `rendererInput` proof are canonicalized, and any invalid
        // proof refuses the whole batch (null) instead of encoding
        // or silently dropping the proof.
        try {
            const text = encodeInlineCommands(commands);
            if (text === null) {
                return null;
            }
            return utf8ByteLength(text) > WORLD_MAX_REQUEST_BYTES ? null : text;
        } catch (error) {
            void error;
            return null;
        }
    }

    async capture(
        innerReportJson: string,
        opts?: { readonly inlineCommands?: readonly WorldInlineCommandEntry[]; readonly nativeInvalid?: string },
    ): Promise<GnomeCaptureClientOutcome> {
        // Every refusal above the send below is a known pre-send
        // failure: nothing was transmitted, so admission is
        // definitively not-admitted.
        if (this.disposed) {
            return captureTransport("unavailable", "client disposed", "not-admitted");
        }
        const gen = this.gen;
        if (gen === null) {
            return captureTransport("not-bound", "no bound generation", "not-admitted");
        }
        if (this.captureFlight) {
            return captureTransport("busy", "capture already in flight", "not-admitted");
        }
        if (this.proofPending && opts?.inlineCommands !== undefined && opts.inlineCommands.length > 0) {
            // The proof capture is commandless by construction;
            // refuse locally so no source is consumed and the
            // slot stays open for the commandless capture.
            return captureTransport("malformed", "proof capture must be commandless", "not-admitted");
        }
        const watermark = opts?.nativeInvalid ?? this.floor;
        if (!isCanonicalU64(watermark)) {
            return captureTransport("malformed", "nativeInvalid watermark malformed", "not-admitted");
        }
        if (compareU64(watermark as string, this.floor) < 0) {
            // Send fence: never send a cut frozen below the latest
            // noted invalidation under a fresh source.
            return captureTransport("malformed", "capture watermark below latest invalidation", "not-admitted");
        }
        const owner = this.ownerAtSend();
        if (owner === null) {
            return captureTransport("superseded", "planner owner changed", "not-admitted");
        }
        const inline = this.inlineJson(opts?.inlineCommands);
        if (inline === null) {
            return captureTransport("malformed", "inline commands refused", "not-admitted");
        }
        const sentInlineCount = inline === undefined ? 0 : (opts?.inlineCommands?.length ?? 0);
        const seq = incrementU64(this.sourceSeq);
        if (seq === null) {
            return captureTransport("malformed", "capture sequence exhausted", "not-admitted");
        }
        const source = this.nextRequestId("src");
        const envelope = buildCaptureEnvelope(
            this.adapter,
            gen,
            source,
            seq,
            watermark as string,
            innerReportJson,
            inline ?? undefined,
        );
        if (utf8ByteLength(envelope) > WORLD_MAX_REQUEST_BYTES) {
            return captureTransport("oversized", "request exceeds size bound", "not-admitted");
        }
        this.sourceSeq = seq;
        this.lastCaptureBytes = envelope;
        this.lastCaptureSource = source;
        this.lastCaptureWatermark = watermark as string;
        this.lastCaptureInlineCount = sentInlineCount;
        const flightToken = this.beginFlight();
        const epoch = this.epoch;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_DESCRIBE_METHOD, envelope, this.callTimeoutMs);
        } catch (error) {
            this.releaseFlight(flightToken);
            if (this.disposed || epoch !== this.epoch) {
                return captureTransport("superseded", "session superseded", "ambiguous");
            }
            return captureTransportOutcome(error, true);
        }
        this.releaseFlight(flightToken);
        if (this.disposed || epoch !== this.epoch || this.gen !== gen) {
            return captureTransport("superseded", "session superseded", "ambiguous");
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return captureTransport("superseded", "planner owner changed", "ambiguous");
        }
        const parsed = parseWorldReply(text);
        if (parsed === null) {
            return captureTransport("malformed", "capture reply malformed", "ambiguous");
        }
        if (isWorldRejection(parsed)) {
            const lifecycleOutcome = this.lifecycleBoundOutcome(text, parsed.kind, gen, source, watermark as string, false);
            if (lifecycleOutcome !== null) {
                return lifecycleOutcome;
            }
            const correlated =
                parsed.gen === gen && parsed.source === source && parsed.nativeInvalid === watermark;
            if (parsed.kind === "generation-mismatch") {
                this.reset("capture-generation-mismatch");
            } else if (correlated) {
                // Triple-correlated bound refusal (gen + source +
                // sent watermark): the broker refused this source,
                // so exact replay is dead, and the refusal still
                // proves the broker clock/floor position; advance
                // both from broker truth.
                this.clearCaptureReplay();
                if (isCanonicalU64(parsed.nativeInvalid) && isCanonicalU64(parsed.clock)) {
                    if (compareU64(parsed.nativeInvalid, this.floor) > 0) {
                        this.floor = parsed.nativeInvalid;
                    }
                    this.clock = parsed.clock;
                }
            }
            return captureRejection(
                parsed.kind,
                parsed.message,
                parsed.gen,
                correlated && parsed.kind !== "source-reused" ? "not-admitted" : "ambiguous",
            );
        }
        if (
            !isCoreWorldReply(parsed) ||
            parsed.adapter !== this.adapter ||
            parsed.gen !== gen ||
            parsed.source !== source ||
            parsed.req !== source
        ) {
            return captureTransport("malformed", "capture reply correlation mismatch", "ambiguous");
        }
        const reply: WorldReply = parsed;
        if (!isCanonicalU64(reply.nativeInvalid) || !isCanonicalU64(reply.clock)) {
            return captureTransport("malformed", "capture reply binding malformed", "ambiguous");
        }
        if (reply.nativeInvalid !== (watermark as string)) {
            return captureTransport("malformed", "capture reply watermark mismatch", "ambiguous");
        }
        if (this.inlineFenceFailure(sentInlineCount, reply)) {
            return captureTransport("malformed", "capture reply inline correlation mismatch", "ambiguous");
        }
        const staleAtReceive = compareU64(this.floor, watermark as string) > 0;
        // Consume the broker position even for a stale reply: the
        // source was admitted, so a fresh capture must acknowledge it
        // from the broker floor, never resend a consumed source.
        if (compareU64(reply.nativeInvalid, this.floor) > 0) {
            this.floor = reply.nativeInvalid;
        }
        this.clock = reply.clock;
        this.clearCaptureReplay();
        // Safe commit: every fence above passed on the correlated
        // accepted capture, so a ready reply opens a pending proof
        // gate. A pre-ready reply proved nothing: the gate stays
        // shut for the caller to retire the resumed binding.
        if (reply.ready) {
            this.proofPending = false;
        }
        return {
            status: "ok",
            value: { reply, clock: reply.clock, exactBytes: envelope, staleReply: staleAtReceive },
        };
    }

    /**
     * Exact-byte replay of the last transport-lost capture. Legal only
     * while still bound to the same generation; the broker replays the
     * remembered reply before any drain, so a consumed source never
     * re-executes. After any bound broker reply this refuses. Every
     * non-ok outcome here is admission-ambiguous: a refusal on this
     * flight resolves nothing about the original attempt, so it must
     * never license a fresh retry.
     */
    async resendLastCapture(): Promise<GnomeCaptureClientOutcome> {
        if (this.disposed) {
            return captureTransport("unavailable", "client disposed", "ambiguous");
        }
        const gen = this.gen;
        const bytes = this.lastCaptureBytes;
        const source = this.lastCaptureSource;
        const watermark = this.lastCaptureWatermark;
        const sentInlineCount = this.lastCaptureInlineCount;
        if (gen === null) {
            return captureTransport("not-bound", "no bound generation", "ambiguous");
        }
        if (bytes === null || source === null || watermark === null || this.captureFlight) {
            return captureTransport("malformed", "no transport-lost capture to resend", "ambiguous");
        }
        if (this.proofPending && sentInlineCount > 0) {
            return captureTransport("malformed", "proof capture must be commandless", "ambiguous");
        }
        const owner = this.ownerAtSend();
        if (owner === null) {
            return captureTransport("superseded", "planner owner changed", "ambiguous");
        }
        const flightToken = this.beginFlight();
        const epoch = this.epoch;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_DESCRIBE_METHOD, bytes, this.callTimeoutMs);
        } catch (error) {
            this.releaseFlight(flightToken);
            if (this.disposed || epoch !== this.epoch) {
                return captureTransport("superseded", "session superseded", "ambiguous");
            }
            return captureTransportOutcome(error, false);
        }
        this.releaseFlight(flightToken);
        if (this.disposed || epoch !== this.epoch || this.gen !== gen) {
            return captureTransport("superseded", "session superseded", "ambiguous");
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return captureTransport("superseded", "planner owner changed", "ambiguous");
        }
        const parsed = parseWorldReply(text);
        if (parsed === null) {
            return captureTransport("malformed", "capture reply malformed", "ambiguous");
        }
        if (isWorldRejection(parsed)) {
            const lifecycleOutcome = this.lifecycleBoundOutcome(text, parsed.kind, gen, source, watermark, true);
            if (lifecycleOutcome !== null) {
                return lifecycleOutcome;
            }
            if (parsed.kind === "generation-mismatch") {
                this.reset("capture-generation-mismatch");
            } else if (parsed.gen === gen && parsed.source === source && parsed.nativeInvalid === watermark) {
                // Triple-correlated bound refusal on replay: replay
                // is dead, but the original admission stays unknown.
                this.clearCaptureReplay();
                if (isCanonicalU64(parsed.nativeInvalid) && isCanonicalU64(parsed.clock)) {
                    if (compareU64(parsed.nativeInvalid, this.floor) > 0) {
                        this.floor = parsed.nativeInvalid;
                    }
                    this.clock = parsed.clock;
                }
            }
            return captureRejection(parsed.kind, parsed.message, parsed.gen, "ambiguous");
        }
        if (
            !isCoreWorldReply(parsed) ||
            parsed.adapter !== this.adapter ||
            parsed.gen !== gen ||
            parsed.source !== source ||
            parsed.req !== source
        ) {
            return captureTransport("malformed", "capture reply correlation mismatch", "ambiguous");
        }
        const reply: WorldReply = parsed;
        if (!isCanonicalU64(reply.nativeInvalid) || !isCanonicalU64(reply.clock)) {
            return captureTransport("malformed", "capture reply binding malformed", "ambiguous");
        }
        if (reply.nativeInvalid !== watermark) {
            return captureTransport("malformed", "capture reply watermark mismatch", "ambiguous");
        }
        if (this.inlineFenceFailure(sentInlineCount, reply)) {
            return captureTransport("malformed", "capture reply inline correlation mismatch", "ambiguous");
        }
        // Staleness is judged against the ORIGINAL sent watermark:
        // native input noted between the original timeout and this
        // replay still supersedes the reply.
        const staleAtReceive = compareU64(this.floor, watermark) > 0;
        if (compareU64(reply.nativeInvalid, this.floor) > 0) {
            this.floor = reply.nativeInvalid;
        }
        this.clock = reply.clock;
        this.clearCaptureReplay();
        if (reply.ready) {
            this.proofPending = false;
        }
        return {
            status: "ok",
            value: { reply, clock: reply.clock, exactBytes: bytes, staleReply: staleAtReceive },
        };
    }

    /**
     * Parked wake wait (broker CLI commands arrive between host
     * events between captures). At most one waiter per generation;
     * `wake` advances the cursor (shell captures to drain), `lease`
     * re-parks with the same cursor, `superseded` stands down to a
     * fresh nonce. Transport loss resets nothing else; a
     * `generation-mismatch` rejection resets the bound lifetime like
     * the capture/settings lanes (the broker rotated under the parked
     * wait), retiring the old authority so recovery re-handshakes
     * without depending on an owner vanish.
     */
    async waitWake(opts?: { readonly timeoutMs?: number }): Promise<GnomeClientOutcome<WorldWaitReply>> {
        if (this.disposed) {
            return localTransport("unavailable", "client disposed");
        }
        const gen = this.gen;
        if (gen === null) {
            return localTransport("not-bound", "no bound generation");
        }
        if (this.proofPending) {
            // No parked wait implies active authority before the
            // proof commits; the shell parks only after capture.
            return localTransport("busy", "awaiting resume proof");
        }
        if (this.pendingWait !== null) {
            return localTransport("busy", "wait already parked");
        }
        const nonce = this.nextRequestId("wait");
        const payload = buildWaitRequest(this.adapter, gen, nonce, this.waitCursor);
        const owner = this.ownerAtSend();
        if (owner === null) {
            return localTransport("superseded", "planner owner changed");
        }
        const epoch = this.epoch;
        const pending: PendingWait = { epoch, nonce, gen };
        this.pendingWait = pending;
        let text: string;
        try {
            text = await this.transportCall(PLANNER_WAIT_METHOD, payload, opts?.timeoutMs ?? this.waitTimeoutMs);
        } catch (error) {
            if (this.pendingWait === pending) {
                this.pendingWait = null;
            }
            if (this.disposed || epoch !== this.epoch) {
                return localTransport("superseded", "session superseded");
            }
            return transportOutcome(error);
        }
        if (this.pendingWait === pending) {
            this.pendingWait = null;
        }
        if (this.disposed || epoch !== this.epoch || this.gen !== gen) {
            return localTransport("superseded", "session superseded");
        }
        const ownerFailure = this.ownerFenceFailure(owner);
        if (ownerFailure !== null) {
            return ownerFailure;
        }
        const parsed = parseWorldReply(text);
        if (parsed === null) {
            return localTransport("malformed", "wait reply malformed");
        }
        if (isWorldRejection(parsed)) {
            if (parsed.kind === "generation-mismatch") {
                this.reset("wait-generation-mismatch");
            }
            return rejectionOf(parsed);
        }
        if (!isWorldWaitReply(parsed)) {
            return localTransport("malformed", "wait reply malformed");
        }
        const wait: WorldWaitReply = parsed;
        if (wait.gen !== gen) {
            return localTransport("malformed", "wait reply generation mismatch");
        }
        if (wait.outcome === "wake" || wait.outcome === "lease") {
            if (!isCanonicalU64(wait.cursor)) {
                return localTransport("malformed", "wait cursor malformed");
            }
            if (compareU64(wait.cursor, this.waitCursor) >= 0) {
                this.waitCursor = wait.cursor;
            }
        }
        return { status: "ok", value: wait };
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disposed = true;
        this.epoch += 1;
        this.gen = null;
        this.boundOwner = null;
        this.boundTrustedOwner = null;
        this.proofPending = false;
        this.pendingWait = null;
        this.captureFlight = false;
        this.captureFlightToken = null;
        try {
            this.transport.cancelInFlight();
        } catch (error) {
            void error;
        }
        try {
            this.transport.dispose();
        } catch (error) {
            void error;
        }
        try {
            this.unwatchPlanner?.();
        } catch (error) {
            void error;
        }
        try {
            this.unwatchOwner?.();
        } catch (error) {
            void error;
        }
        this.unwatchPlanner = null;
        this.unwatchOwner = null;
    }
}
