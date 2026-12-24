// Intent apply gate (owned mode only): holds every reply-dependent
// native write until the broker intent write lands, so a broker
// death cannot strand a stale stored home behind a completed
// actuation (design section 4, contract intent lane). KWin
// semantics (world-entry holdIntentApply/startIntentWrite): one
// write flight at a time, latest accepted reply wins, a failed
// write drops the held apply, keeps the desired target, and the
// next accepted reply retries - retry on every later accepted
// reply while unequal, with no timer and no forced recapture
// (contract: retry on every later accepted reply, no timer or
// recovery signal). On failure the gate only wakes a capture
// that is already owed. Each flight is tagged with its
// generation: a stale-generation settlement never drops a newer
// held apply submitted under the current generation.

import type { WorldIntentDesire, WorldIntentStore } from "../../ts/world-client/src/index";

export type IntentApplyDisposition = "applied" | "held" | "dropped";

// Reply-local licences (pager-click / sole-close scopes) captured
// at submit time: entered around this reply's apply only -
// including a later resumed apply - and exited in a finally, so
// an unrelated apply never sees them.
export interface IntentApplyHooks {
    readonly enter?: () => void;
    readonly exit?: () => void;
}

export interface IntentApplyGateDeps {
    readonly store: WorldIntentStore;
    readonly generation: () => string | null;
    // Fresh-capture kick when a held apply resumes stale (the
    // generation itself is unchanged): the covering capture
    // re-derives targets under current facts.
    readonly recapture: () => void;
    // Wake a capture that is already owed (flight-end drain);
    // never forces a new capture.
    readonly wakeOwed: () => void;
    readonly log: (message: string) => void;
}

interface HeldApply {
    readonly apply: () => void;
    // Live freshness recheck at resume: not disposed, settings
    // generation unchanged, invalid floor not advanced past the
    // captured cut. Supplied by the capture loop per submit.
    readonly isCurrent: () => boolean;
    readonly gen: string | null;
    readonly hooks: IntentApplyHooks | undefined;
}

export class IntentApplyGate {
    private readonly deps: IntentApplyGateDeps;
    private flightActive = false;
    private flightGen: string | null = null;
    private held: HeldApply | null = null;
    private disposed = false;

    constructor(deps: IntentApplyGateDeps) {
        this.deps = deps;
    }

    dispose(): void {
        this.disposed = true;
        this.held = null;
    }

    // Submit one accepted reply's actuation. The desire target is
    // replaced inside here (generation-fenced by the store
    // itself). Returns "applied" when the writes ran synchronously,
    // "held" while the intent write is in flight, "dropped" when
    // this reply's writes must not run (disposed).
    submit(
        desires: ReadonlyArray<WorldIntentDesire>,
        apply: () => void,
        isCurrent: () => boolean,
        hooks?: IntentApplyHooks,
    ): IntentApplyDisposition {
        if (this.disposed) {
            return "dropped";
        }
        const gen = this.deps.generation();
        this.deps.store.setDesired(desires, gen);
        const held: HeldApply = { apply, isCurrent, gen, hooks };
        if (this.flightActive) {
            // One flight at a time; the newest accepted reply
            // replaces any older held apply (its targets are
            // superseded by definition).
            this.held = held;
            return "held";
        }
        if (!this.deps.store.needsWrite()) {
            this.runHeld(held);
            return "applied";
        }
        this.held = held;
        this.startPersist(gen);
        return "held";
    }

    private startPersist(gen: string | null): void {
        this.flightActive = true;
        this.flightGen = gen;
        this.deps.store.persist((ok: boolean): void => {
            this.settleFlight(ok);
        });
    }

    private settleFlight(ok: boolean): void {
        this.flightActive = false;
        const settledGen = this.flightGen;
        this.flightGen = null;
        if (this.disposed) {
            this.held = null;
            return;
        }
        const currentGen = this.deps.generation();
        if (settledGen !== currentGen) {
            // Stale-generation settlement: it must not drop a
            // newer held apply submitted under the current
            // generation. Keep that apply and converge its write
            // (or resume it when the store reports nothing owed).
            this.deps.log("event=intent-write-stale-settled");
            const held = this.held;
            if (held !== null && held.gen === currentGen) {
                if (this.deps.store.needsWrite()) {
                    this.startPersist(currentGen);
                    return;
                }
                this.held = null;
                this.resume(held);
                return;
            }
            this.held = null;
            if (!ok) {
                this.wakeOwedQuietly();
            }
            return;
        }
        if (!ok) {
            // Failed persistence never authorizes dependent native
            // writes: drop the held reply, keep the desired
            // target, and let the next accepted reply drive the
            // covering write. No timer retry, no forced recapture.
            this.held = null;
            this.deps.log("event=intent-write-failed apply-dropped");
            this.wakeOwedQuietly();
            return;
        }
        if (this.deps.store.needsWrite()) {
            // Desired moved during the flight: persist the
            // converged snapshot next and keep holding the
            // latest reply. With no held reply there is nothing
            // to converge yet - the next accepted reply re-enters
            // submit and writes then.
            if (this.held !== null) {
                this.startPersist(currentGen);
            }
            return;
        }
        const held = this.held;
        this.held = null;
        if (held === null) {
            return;
        }
        this.resume(held);
    }

    private wakeOwedQuietly(): void {
        try {
            this.deps.wakeOwed();
        } catch (error) {
            void error;
        }
    }

    private resume(held: HeldApply): void {
        if (this.deps.generation() !== held.gen) {
            // Rebind/generation rotation owns the next capture;
            // never recapture under a dead generation.
            this.deps.log("event=intent-apply-stale-gen dropped");
            return;
        }
        let current = false;
        try {
            current = held.isCurrent() === true;
        } catch (error) {
            void error;
            current = false;
        }
        if (!current) {
            this.deps.log("event=intent-apply-stale dropped");
            try {
                this.deps.recapture();
            } catch (error) {
                void error;
            }
            return;
        }
        this.runHeld(held);
    }

    private runHeld(held: HeldApply): void {
        try {
            held.hooks?.enter?.();
        } catch (error) {
            void error;
        }
        try {
            held.apply();
        } catch (error) {
            void error;
            this.deps.log("event=intent-apply-failed");
        } finally {
            try {
                held.hooks?.exit?.();
            } catch (error) {
                void error;
            }
        }
    }
}
