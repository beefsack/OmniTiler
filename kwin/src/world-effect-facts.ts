// Native effect presentation-facts lane (Stage 3 ingress): owns the
// latest versioned snapshot the held effect waiter delivered for the
// bound generation, the single held `WaitPresentationFacts` waiter per
// generation (nonce/generation fencing, host watchdog, host-deadline
// recovery chain), and the presentation-proof state machine that proves
// a native event's facts before the expedited dispatch may ride them.
// One lane per adapter lifetime; the entry wires narrow callbacks for
// the state it still owns (bound generation, invalidation watermark,
// stopped/discover flags) and for the dispatch/settings/subscriber
// seams the lane reports into. No polling, no self re-arm beyond the
// one host-deadline recovery chain.
import { WORLD_MAX_REPLY_BYTES, isCanonicalU64, utf8ByteLength } from "../../ts/world-client/src/index";
import type { PresentationSnapshot } from "./world-observe";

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
// server-side). The host watchdog reuses the entry host deadline (passed
// in as `hostDeadlineMs`; world-entry WAIT_HOST_DEADLINE_MS).
export const EFFECT_FACTS_LEASE_MS = 20000;

export type WorldEffectCallDbus = (
    service: string, path: string, iface: string, method: string,
    payload: string, callback: (reply: unknown) => void,
) => void;

export interface WorldEffectFactsLaneDeps {
    readonly log: (message: string) => void;
    readonly scheduleOnce: (delayMs: number, callback: () => void) => () => void;
    readonly token: (value: unknown) => string;
    readonly isStopped: () => boolean;
    readonly isDiscoverOutstanding: () => boolean;
    readonly getBoundGen: () => string | null;
    readonly invalidate: () => void;
    readonly getEffectCallDbus: () => WorldEffectCallDbus | undefined;
    readonly notifyEffectUnknown: () => void;
    readonly notifyEffectReset: () => void;
    readonly scheduleDispatch: () => void;
    readonly cancelScheduledDispatch: () => void;
    readonly sendSettings: (reason: string, force: boolean) => void;
    readonly hostDeadlineMs: number;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    readonly isDebugEnabled?: () => boolean;
}

export interface WorldEffectFactsLane {
    readonly getEffectSnapshot: () => PresentationSnapshot | null;
    readonly isPresentationDispatchReady: () => boolean;
    readonly clearPresentationDispatchReady: () => void;
    readonly armEffectWaiter: (samplePresentation?: boolean) => void;
    readonly requestPresentationProof: () => void;
    readonly cancelEffectRecovery: () => void;
    readonly resetForGeneration: () => void;
    readonly stopEffectWaiter: () => void;
}

export function createWorldEffectFactsLane(deps: WorldEffectFactsLaneDeps): WorldEffectFactsLane {
    const {
        log, scheduleOnce, token, isStopped, isDiscoverOutstanding, getBoundGen, invalidate,
        getEffectCallDbus, notifyEffectUnknown, notifyEffectReset, scheduleDispatch,
        cancelScheduledDispatch, sendSettings, hostDeadlineMs, isDebugEnabled,
    } = deps;
    const debugOn = (): boolean => isDebugEnabled?.() ?? true;
    let presentationDispatchReady = false;
    // Content-gated changed-line diagnostic (never timers): the facts
    // lane logs only regime transitions, so per-frame invalidation bumps
    // stay silent while effect restarts, chord toggles, and style
    // changes remain diagnosable.
    let lastEffectChangedLog = "";
    // Native effect presentation-facts snapshot (Stage 3 ingress): the
    // latest versioned snapshot the held effect waiter delivered for the
    // bound generation, or null when unknown (effect absent, stale, or
    // malformed). Every capture carries it verbatim; the observer hides
    // presentation on null instead of guessing defaults. It also supplies
    // the six live Appearance settings values; null omits them all.
    let effectSnapshot: PresentationSnapshot | null = null;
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

    const cancelEffectRecovery = (): void => {
        try {
            effectRetryCancel?.();
        } catch (error) {
            void error;
        }
        effectRetryCancel = null;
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
                    notifyEffectUnknown();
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
                notifyEffectReset();
            } catch (error) {
                void error;
            }
        }
        lastKnownEffectInstance = next.instance;
    };

    const queuePresentationProof = (): void => {
        presentationProof = "queued";
        presentationProbeCancel = scheduleOnce(0, () => {
            presentationProbeCancel = null;
            if (isStopped() || presentationProof !== "queued") return;
            if (isDiscoverOutstanding()) {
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
        if (effectSnapshot === null || getBoundGen() === null || isDiscoverOutstanding()) return;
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
        if (isStopped() || effectRetryCancel !== null) {
            return;
        }
        effectRetryCancel = scheduleOnce(hostDeadlineMs, () => {
            effectRetryCancel = null;
            if (isStopped() || effectWaiterOutstanding) {
                return;
            }
            if (getBoundGen() === null || isDiscoverOutstanding()) {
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
        if (isStopped()) {
            return;
        }
        if (nonce !== effectWaiterNonce || gen !== effectWaiterGen) {
            log("omnitiler:world:effect-facts-stale recovery=ignore");
            return;
        }
        effectWaiterOutstanding = false;
        effectWaiterGen = null;
        if (gen !== getBoundGen()) {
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
                invalidate();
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
                invalidate();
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
                invalidate();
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
                `${getBoundGen() ?? ""}\u0000${parsed.instance}\u0000${parsed.chord ? 1 : 0}\u0000${parsed.borderGap}\u0000${parsed.borderWidth}\u0000${parsed.underlayExtension}\u0000${parsed.borderRadius}\u0000${parsed.borderEnabled}\u0000${parsed.underlayEnabled}`;
            if (effectChangeKey !== lastEffectChangedLog) {
                lastEffectChangedLog = effectChangeKey;
                if (debugOn()) {
                    log(`omnitiler:world:effect-facts-changed instance=${token(parsed.instance)} rev=${token(parsed.rev)}`);
                }
            }
        }
        if (parsed.changed || samplePresentation) {
            invalidate();
            scheduleDispatch();
        }
    };

    function armEffectWaiter(samplePresentation = false): void {
        if (isStopped() || effectWaiterOutstanding) {
            return;
        }
        if (getBoundGen() === null || isDiscoverOutstanding()) {
            return;
        }
        // The facts lane is opt-in transport: without the effect seam the
        // lane stays unknown (hide) and nothing is armed, so offline
        // doubles without an effect service observe zero lane impact.
        const effectCall = getEffectCallDbus();
        if (effectCall === undefined) {
            return;
        }
        // Non-null: the guard above already returned when unbound (the
        // entry getter is a plain boundGen read with no reentry between).
        const gen = getBoundGen() as string;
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
        effectWatchdogCancel = scheduleOnce(hostDeadlineMs, () => {
            if (settled || isStopped() || nonce !== effectWaiterNonce) {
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
                invalidate();
                scheduleDispatch();
            }
            armEffectWaiter();
        });
        try {
            effectCall(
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
                invalidate();
                scheduleDispatch();
            }
            log("omnitiler:world:effect-facts-transport recovery=host-deadline-unknown");
            scheduleEffectRecovery();
        }
    }

    // Generation rotation (discover bind): drop the old effect identity
    // before the post-discovery observation, in the entry's original
    // statement order.
    const resetForGeneration = (): void => {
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
    };
    // Stop teardown (entry calls `cancelEffectRecovery` separately,
    // before the presentation subscriber stops, exactly as before):
    // drop the held waiter slot and clear the snapshot so a late facts
    // callback no-ops on the fence.
    const stopEffectWaiter = (): void => {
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
    };

    return {
        getEffectSnapshot: () => effectSnapshot,
        isPresentationDispatchReady: () => presentationDispatchReady,
        clearPresentationDispatchReady: () => {
            presentationDispatchReady = false;
        },
        armEffectWaiter,
        requestPresentationProof,
        cancelEffectRecovery,
        resetForGeneration,
        stopEffectWaiter,
    };
}
