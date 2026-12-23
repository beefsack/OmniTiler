// Broker WaitWorldWake lane (B1): owns the single long-held
// `WaitWorldWake` waiter per adapter generation (nonce/generation fencing,
// cursor last delivered wake, host watchdog, host-deadline recovery chain)
// and the wake-owed latch the entry's capture paths consume. One lane per
// adapter lifetime; the entry wires narrow callbacks for the state it
// still owns (bound generation, invalidation watermark, stopped/discover
// flags) and for the discovery/dispatch/intent-drop seams the lane
// reports into. No polling, no re-arm beyond the one host-deadline
// recovery chain.
import {
    WORLD_MAX_REPLY_BYTES,
    WORLD_MAX_REQUEST_BYTES,
    utf8ByteLength,
} from "../../ts/world-client/src/index";
import {
    buildWaitRequest,
    isWorldRejection,
    isWorldWaitReply,
    parseWorldReply,
    type WorldWaitReply,
} from "../../ts/world-client/src/index";

// Broker wait route; re-exported from world-entry so existing importers
// keep the world-entry API unchanged.
export const WORLD_WAIT_METHOD = "WaitWorldWake";

export type WorldWaitCallDbus = (
    service: string, path: string, iface: string, method: string,
    payload: string, callback: (reply: unknown) => void,
) => void;

export interface WorldWaitLaneDeps {
    readonly log: (message: string) => void;
    readonly token: (value: unknown) => string;
    readonly scheduleOnce: (delayMs: number, callback: () => void) => () => void;
    readonly isStopped: () => boolean;
    readonly isDiscoverOutstanding: () => boolean;
    readonly getBoundGen: () => string | null;
    readonly getCurrentInvalid: () => string;
    readonly adapter: string;
    readonly callDbus: WorldWaitCallDbus;
    readonly dbusService: string;
    readonly dbusObject: string;
    readonly dbusInterface: string;
    readonly rediscover: () => void;
    readonly dropDeadGenerationIntents: () => void;
    readonly killPending: (cause: string) => void;
    readonly dispatch: (isCatchup: boolean) => void;
    readonly isGenerationMismatch: (reply: string) => boolean;
    readonly hostDeadlineMs: number;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    readonly isDebugEnabled?: () => boolean;
}

export interface WorldWaitLane {
    readonly armWait: () => void;
    readonly cancelWaitRecovery: () => void;
    readonly cancelWaitWatchdog: () => void;
    readonly fenceForSelectorChange: () => void;
    readonly noteBoundGeneration: (changed: boolean) => void;
    readonly holdForDiscovery: () => void;
    readonly isWakePendingCapture: () => boolean;
    readonly clearWakePendingCapture: () => void;
    readonly clearWaitOnStop: () => void;
}

export function createWorldWaitLane(deps: WorldWaitLaneDeps): WorldWaitLane {
    const {
        log, token, scheduleOnce, isStopped, isDiscoverOutstanding, getBoundGen,
        getCurrentInvalid, adapter, callDbus, dbusService, dbusObject, dbusInterface,
        rediscover, dropDeadGenerationIntents, killPending, dispatch,
        isGenerationMismatch, hostDeadlineMs, isDebugEnabled,
    } = deps;
    const debugOn = (): boolean => isDebugEnabled?.() ?? true;
    // External-command wait lifecycle (B1): one outstanding long-held
    // WaitWorldWake per generation. waitCursor is the last delivered wake
    // cursor ("0" before the first wake): it advances only on a delivered
    // wake, persists across same-generation rediscovery, and resets on a
    // new generation, so a lost reply re-armed with the old cursor can
    // never skip unseen work. waitHoldForDiscovery blocks re-arming while
    // a generation-mismatch recovery is outstanding. wakePendingCapture
    // marks a wake owed a capture when it arrived mid-flight; the entry's
    // sendCapture consumes it on start and wakeFollowup drains it at
    // flight end, so no wake is lost to single-flight contention.
    let waitCursor = "0";
    let waitNonceCounter = 0;
    let waitNonce = "";
    let waitGen: string | null = null;
    let waitOutstanding = false;
    let waitWatchdogCancel: (() => void) | null = null;
    let waitRetryCancel: (() => void) | null = null;
    let waitHoldForDiscovery = false;
    let wakePendingCapture = false;

    const cancelWaitRecovery = (): void => {
        try {
            waitRetryCancel?.();
        } catch (error) {
            void error;
        }
        waitRetryCancel = null;
    };
    const cancelWaitWatchdog = (): void => {
        try {
            waitWatchdogCancel?.();
        } catch (error) {
            void error;
        }
        waitWatchdogCancel = null;
    };
    const holdForDiscovery = (): void => {
        waitHoldForDiscovery = true;
        wakePendingCapture = false;
    };
    const fenceForSelectorChange = (): void => {
        holdForDiscovery();
        waitOutstanding = false;
        waitNonce = "";
        cancelWaitWatchdog();
        cancelWaitRecovery();
    };
    // Opening the discovery hold clears it here; the discover path must
    // re-arm the waiter (armWait) after this or the lane stays down.
    const noteBoundGeneration = (changed: boolean): void => {
        waitHoldForDiscovery = false;
        if (changed) {
            waitCursor = "0";
            wakePendingCapture = false;
        }
    };
    const isWakePendingCapture = (): boolean => wakePendingCapture;
    const clearWakePendingCapture = (): void => {
        wakePendingCapture = false;
    };
    const clearWaitOnStop = (): void => {
        waitOutstanding = false;
        waitHoldForDiscovery = false;
        wakePendingCapture = false;
    };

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
        if (isStopped() || waitRetryCancel !== null) {
            return;
        }
        waitRetryCancel = scheduleOnce(hostDeadlineMs, () => {
            waitRetryCancel = null;
            if (isStopped() || waitOutstanding) {
                return;
            }
            if (getBoundGen() === null) {
                if (!isDiscoverOutstanding()) {
                    rediscover();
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
        if (isStopped()) {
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
                if (getBoundGen() === gen) {
                    dropDeadGenerationIntents();
                    killPending("generation-mismatch");
                    holdForDiscovery();
                    log("omnitiler:world:generation-mismatch recovery=rediscover");
                    rediscover();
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
                if (getBoundGen() === gen) {
                    dropDeadGenerationIntents();
                    killPending("generation-mismatch");
                    holdForDiscovery();
                    log("omnitiler:world:generation-mismatch recovery=rediscover");
                    rediscover();
                } else {
                    log("omnitiler:world:wait-stale recovery=rearm");
                    armWait();
                }
                return;
            }
            if (parsed.gen !== gen || parsed.gen !== getBoundGen() || nonce !== waitNonce) {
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
        if (waitReply.gen !== getBoundGen() || waitReply.gen !== gen || nonce !== waitNonce) {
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
        if (isStopped() || waitOutstanding || waitHoldForDiscovery) {
            return;
        }
        const gen = getBoundGen();
        if (gen === null || isDiscoverOutstanding()) {
            return;
        }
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
        const payload = buildWaitRequest(adapter, gen, nonce, waitCursor);
        if (utf8ByteLength(payload) > WORLD_MAX_REQUEST_BYTES) {
            // Unreachable with bounded fields; fail closed without a loop.
            waitOutstanding = false;
            return;
        }
        let settled = false;
        waitWatchdogCancel = scheduleOnce(hostDeadlineMs, () => {
            if (settled || isStopped() || nonce !== waitNonce) {
                return;
            }
            settled = true;
            waitOutstanding = false;
            waitWatchdogCancel = null;
            if (getBoundGen() === null) {
                // Unbound: no wait to re-arm, rediscover instead
                // (guarded against a duplicate in-flight discover).
                log("omnitiler:world:wait-host-timeout recovery=rediscover");
                if (!isDiscoverOutstanding()) {
                    rediscover();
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
        if (debugOn()) {
            log(`omnitiler:world:wait nonce=${token(nonce)} nwinv=${getCurrentInvalid()} cursor=${token(waitCursor)}`);
        }
        try {
            callDbus(
                dbusService, dbusObject, dbusInterface,
                WORLD_WAIT_METHOD, payload, (reply: unknown) => {
                    if (settled || isStopped() || nonce !== waitNonce) {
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

    return {
        armWait,
        cancelWaitRecovery,
        cancelWaitWatchdog,
        fenceForSelectorChange,
        noteBoundGeneration,
        holdForDiscovery,
        isWakePendingCapture,
        clearWakePendingCapture,
        clearWaitOnStop,
    };
}
