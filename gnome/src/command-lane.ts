// Cut selection, reprove, and admission classification for one
// capture round keyed to the exact cut. Retries and drains
// ride later full rounds under fresh facts, never frozen ones.

import { MAX_INLINE_COMMANDS, type WorldInlineCommandEntry, type WorldReply } from "../../ts/world-client/src/index";
import { MAX_DEFINITIVE_RETRIES, readLiveFocusStamp, type QueuedInlineCommand, type RetainedCommandCut, type RuntimeState } from "./runtime-state";
import type { GnomeCaptureClientOutcome } from "./world-client";

export type OwnFocusAdvance = { readonly from: string | null; readonly to: string };

export interface CommandCutSelection {
    readonly entries: readonly QueuedInlineCommand[];
    // The verified advance a new cut's first send spent, if any.
    // A retained cut carries its own pin instead; later cuts
    // never borrow either one.
    readonly advance: OwnFocusAdvance | null;
    // The retained cut these entries belong to, if reselected.
    readonly retained: RetainedCommandCut | null;
}

// An entry is implicit-subject exactly when its wire subject is
// the closed CurrentFocus marker; every other entry (explicit
// workspace/window targets, no-subject selects and migration)
// is independent of the foreground cut fence.
export function isImplicitSubjectCommand(command: WorldInlineCommandEntry): boolean {
    if (!("win" in command)) {
        return false;
    }
    const win = command.win;
    return typeof win === "object" && win !== null && "currentFocus" in win && win.currentFocus === true;
}

// A command that itself switches the shown workspace: every
// select-* intent, plus a follow send (its view rides the moved
// window). Such a command supersedes an earlier pager click in
// the same FIFO or cut: the click's scope is no longer the
// switch this reply carries out.
export function isSelectionSwitchCommand(command: WorldInlineCommandEntry): boolean {
    switch (command.op) {
        case "select-workspace":
        case "select-numbered":
        case "select-relative":
        case "select-previous":
        case "select-trailing":
            return true;
        case "send":
        case "send-relative":
        case "send-numbered":
        case "send-directional":
            return command.follow === true;
        default:
            return false;
    }
}

function stampKeyOf(entry: QueuedInlineCommand): string {
    const stamp = entry.stamp;
    if (stamp === null || !stamp.known) {
        return "unknown";
    }
    return `${stamp.focusId ?? ""}\u0000${stamp.epoch}`;
}

// Fresh stamp check, nothing spent: same identity in the same
// epoch, or the given advance onto the live window.
function liveStampMatches(
    state: RuntimeState,
    entry: QueuedInlineCommand,
    advance: OwnFocusAdvance | null,
): boolean {
    const stamp = entry.stamp;
    if (stamp === null || !stamp.known) {
        return false;
    }
    const live = readLiveFocusStamp(state);
    if (!live.known || live.epoch !== stamp.epoch) {
        return false;
    }
    if (live.focusId === stamp.focusId) {
        return true;
    }
    return advance !== null && stamp.focusId === advance.from && live.focusId === advance.to;
}

// Round-top selection only, never inside apply dispatch: a
// synchronous transition cannot interleave a chosen cut. A new
// cut spends the global advance once here; its pin then lives
// on the attempted cut until that cut settles.
function reproveImplicitHead(
    state: RuntimeState,
    entry: QueuedInlineCommand,
): { readonly ok: boolean; readonly advance: OwnFocusAdvance | null } {
    const stamp = entry.stamp;
    if (stamp === null || !stamp.known) {
        return { ok: false, advance: null };
    }
    const live = readLiveFocusStamp(state);
    if (!live.known || live.epoch !== stamp.epoch) {
        return { ok: false, advance: null };
    }
    if (live.focusId === stamp.focusId) {
        state.ownFocusAdvance = null;
        return { ok: true, advance: null };
    }
    const advance = state.ownFocusAdvance;
    if (advance !== null && stamp.focusId === advance.from && live.focusId === advance.to) {
        state.ownFocusAdvance = null;
        return { ok: true, advance };
    }
    return { ok: false, advance: null };
}

// The retained cut when its entries still form the exact queue
// prefix, in queue order; null when no valid cut stands. A cut
// whose entries left the queue or no longer form the prefix is
// stale: clear it so selection proceeds normally.
export function exactRetainedCut(state: RuntimeState): RetainedCommandCut | null {
    const cut = state.commandCut;
    if (cut === null) {
        return null;
    }
    for (let index = 0; index < cut.entries.length; index += 1) {
        if (state.commandQueue[index] !== cut.entries[index]) {
            state.commandCut = null;
            return null;
        }
    }
    return cut;
}

function dropForegroundChanged(state: RuntimeState, entries: readonly QueuedInlineCommand[]): void {
    const dropped = entries.filter((entry) => entry.implicit);
    for (const entry of dropped) {
        state.log.warn(`event=shortcut-press-refused reason=foreground-changed token=${entry.token}`);
    }
    if (dropped.length > 0) {
        state.commandQueue = state.commandQueue.filter((entry) => !dropped.includes(entry));
    }
}

// Head segment: independents always ride; implicits only
// while one stamp key lasts. A failed head reprove drops only
// its implicits as foreground-changed, then selection repeats
// on the next segment. A retained cut reselects exactly its
// entries and reproves against its own pin only, never the
// global advance an intervening reply may have replaced.
export function selectCommandCut(state: RuntimeState): CommandCutSelection {
    const retained = exactRetainedCut(state);
    if (retained !== null) {
        if (retained.queueFull === "owed") {
            // The caller sends the drain commandless first; the
            // held cut reproves only after that drain commits.
            return { entries: [], advance: null, retained };
        }
        const head = retained.entries.find((entry) => entry.implicit);
        if (head === undefined || liveStampMatches(state, head, retained.advance)) {
            return { entries: [...retained.entries], advance: retained.advance, retained };
        }
        dropForegroundChanged(state, retained.entries);
        state.commandCut = null;
        const independents = retained.entries.filter((entry) => !entry.implicit);
        if (independents.length > 0) {
            return { entries: independents, advance: null, retained: null };
        }
        return selectCommandCut(state);
    }
    while (state.commandQueue.length > 0) {
        const segment: QueuedInlineCommand[] = [];
        let implicitKey: string | null = null;
        let implicitClosed = false;
        for (const entry of state.commandQueue) {
            if (segment.length >= MAX_INLINE_COMMANDS) {
                break;
            }
            if (!entry.implicit) {
                segment.push(entry);
                continue;
            }
            if (implicitClosed) {
                break;
            }
            const key = stampKeyOf(entry);
            if (implicitKey !== null && key !== implicitKey) {
                break;
            }
            implicitKey = key;
            segment.push(entry);
            if (key === "unknown" || entry.stamp?.focusId === null) {
                implicitClosed = true;
            }
        }
        const firstImplicit = segment.find((entry) => entry.implicit);
        if (firstImplicit === undefined) {
            return { entries: segment, advance: null, retained: null };
        }
        const reprove = reproveImplicitHead(state, firstImplicit);
        if (reprove.ok) {
            return { entries: segment, advance: reprove.advance, retained: null };
        }
        dropForegroundChanged(state, segment);
        const independents = segment.filter((entry) => !entry.implicit);
        if (independents.length > 0) {
            return { entries: independents, advance: null, retained: null };
        }
    }
    return { entries: [], advance: null, retained: null };
}

// Pin a freshly selected cut as the retained attempted cut
// before its first send, so a definitive refusal can retry
// exactly it in a later round. A reselected retained cut
// keeps its attempt count and drain state.
export function registerCommandCut(state: RuntimeState, selection: CommandCutSelection): RetainedCommandCut | null {
    if (selection.entries.length === 0) {
        return null;
    }
    if (selection.retained !== null) {
        return selection.retained;
    }
    const cut: RetainedCommandCut = {
        entries: [...selection.entries],
        attempts: 0,
        advance: selection.advance,
        queueFull: "none",
    };
    state.commandCut = cut;
    return cut;
}

function clearCutFor(state: RuntimeState, entries: readonly QueuedInlineCommand[]): void {
    if (state.commandCut !== null && entries.some((entry) => state.commandCut?.entries.includes(entry) === true)) {
        state.commandCut = null;
    }
}

// The cut settled by a ready reply: forget its pin and counts
// so no later cut can borrow them. Queue removal is the
// caller's retire-by-identity.
export function settleCommandCut(state: RuntimeState, entries: readonly QueuedInlineCommand[]): void {
    clearCutFor(state, entries);
}

// Drop one never-admitted cut alone - entries removed, pin and
// marker cleared, tail left queued - without rotating the
// generation.
export function dropCommandCut(state: RuntimeState, entries: readonly QueuedInlineCommand[], reason: string): void {
    if (entries.length > 0) {
        state.commandQueue = state.commandQueue.filter((entry) => !entries.includes(entry));
        state.log.warn(`event=inline-batch-dropped count=${entries.length} reason=${reason}`);
    }
    clearCutFor(state, entries);
}

// Count one definitive retry on the job's exact cut.
// Classification already tested the bound before returning
// `retryFresh`, so no second budget check happens here.
export function scheduleDefinitiveRetry(job: CommandRoundJob): void {
    if (job.cut !== null) {
        job.cut.attempts += 1;
    }
}

function isDefinitiveTransient(outcome: GnomeCaptureClientOutcome): boolean {
    return outcome.status !== "ok" && outcome.admission === "not-admitted"
        && (outcome.kind === "busy" || outcome.kind === "unavailable");
}

function isQueueFull(outcome: GnomeCaptureClientOutcome): boolean {
    return outcome.status === "rejected" && outcome.kind === "queue-full" && outcome.admission === "not-admitted";
}

function isAllNotRun(reply: WorldReply, batchLength: number): boolean {
    const results = reply.inlineResults;
    return !reply.ready && batchLength > 0 && results !== undefined
        && results.length === batchLength
        && results.every((row) => row.outcome === "not-run");
}

// One round's work, keyed to its exact cut: what sends (empty
// for proof, commandless, and drain rounds), whether this is
// the owed drain, and whether this send is the single
// post-drain attempt.
export interface CommandRoundJob {
    readonly cut: RetainedCommandCut | null;
    readonly send: readonly QueuedInlineCommand[];
    readonly drain: boolean;
    readonly postDrain: boolean;
    readonly proof: boolean;
}

export function prepareCommandRound(state: RuntimeState, proofCapture: boolean): CommandRoundJob {
    if (proofCapture) {
        return { cut: null, send: [], drain: false, postDrain: false, proof: true };
    }
    const retained = exactRetainedCut(state);
    if (retained !== null && retained.queueFull === "owed") {
        return { cut: retained, send: [], drain: true, postDrain: false, proof: false };
    }
    const selection = selectCommandCut(state);
    const cut = registerCommandCut(state, selection);
    return {
        cut,
        send: selection.entries,
        drain: false,
        postDrain: cut?.queueFull === "committed",
        proof: false,
    };
}

export function markDrainOwed(job: CommandRoundJob): void {
    if (job.cut !== null) {
        job.cut.queueFull = "owed";
    }
}

export function markDrainCommitted(job: CommandRoundJob): void {
    if (job.cut !== null) {
        job.cut.queueFull = "committed";
    }
}

// The single judgement on a round's final outcome (after the
// one guarded exact replay, when taken). Fresh retry and the
// drain happen only in later full rounds; the post-drain
// attempt is exactly one send, so any transient refusal on it
// drops the cut alone instead of earning more retries.
export type CommandOutcome =
    | { readonly kind: "commit" }
    | { readonly kind: "commitDrain" }
    | { readonly kind: "retryFresh" }
    | { readonly kind: "drainOwed" }
    | { readonly kind: "dropNext"; readonly reason: string }
    | { readonly kind: "dropBreak"; readonly reason: string }
    | { readonly kind: "break" }
    | { readonly kind: "retireProof"; readonly reason: string }
    | { readonly kind: "rebindMismatch" }
    | { readonly kind: "resetAmbiguous"; readonly reason: string }
    | { readonly kind: "replay" };

export function classifyCommandOutcome(
    job: CommandRoundJob,
    outcome: GnomeCaptureClientOutcome,
    replayed: boolean,
): CommandOutcome {
    if (outcome.status === "ok") {
        if (outcome.value.reply.ready) {
            if (!job.drain) {
                return { kind: "commit" };
            }
            return outcome.value.staleReply
                ? { kind: "dropNext", reason: "drain-stale" }
                : { kind: "commitDrain" };
        }
        if (job.proof) {
            return { kind: "retireProof", reason: "proof-pre-ready" };
        }
        if (job.drain) {
            return { kind: "dropBreak", reason: "drain-pre-ready" };
        }
        if (isAllNotRun(outcome.value.reply, job.send.length)) {
            if (replayed) {
                return { kind: "resetAmbiguous", reason: "pre-ready-after-replay" };
            }
            if (job.postDrain) {
                return { kind: "dropBreak", reason: "drain-retry-transient" };
            }
            return job.cut !== null && job.cut.attempts < MAX_DEFINITIVE_RETRIES
                ? { kind: "retryFresh" }
                : { kind: "dropBreak", reason: "pre-ready-exhausted" };
        }
        if (job.send.length === 0) {
            return { kind: "break" };
        }
        return replayed
            ? { kind: "resetAmbiguous", reason: "pre-ready-unresolved" }
            : { kind: "replay" };
    }
    if (job.proof) {
        if (!replayed && outcome.admission === "ambiguous" && outcome.kind === "timeout") {
            return { kind: "replay" };
        }
        return { kind: "retireProof", reason: outcome.kind };
    }
    // A verified mismatch already reset and fenced the client:
    // rebind for every other job - drain and replay flights
    // included - with no exact resend after the reset. Proof
    // captures keep their retirement above.
    if (outcome.status === "rejected" && outcome.kind === "generation-mismatch") {
        return { kind: "rebindMismatch" };
    }
    if (job.drain) {
        if (!replayed && outcome.admission === "ambiguous" && outcome.kind === "timeout") {
            return { kind: "replay" };
        }
        return { kind: "dropBreak", reason: "drain-unapplied" };
    }
    if (!replayed && outcome.admission === "ambiguous"
        && (outcome.kind === "timeout" || job.send.length > 0)) {
        return { kind: "replay" };
    }
    if (replayed) {
        return { kind: "resetAmbiguous", reason: "exact-replay-refused" };
    }
    if (isQueueFull(outcome)) {
        if (job.cut === null) {
            return { kind: "break" };
        }
        return job.postDrain
            ? { kind: "dropBreak", reason: "queue-full-second" }
            : { kind: "drainOwed" };
    }
    if (isDefinitiveTransient(outcome)) {
        if (job.cut === null) {
            // Nothing to retry: wait for the next native event
            // rather than spin on a busy broker.
            return { kind: "break" };
        }
        if (job.postDrain) {
            return { kind: "dropBreak", reason: "drain-retry-transient" };
        }
        return job.cut.attempts < MAX_DEFINITIVE_RETRIES
            ? { kind: "retryFresh" }
            : { kind: "dropBreak", reason: "definitive-exhausted" };
    }
    return outcome.admission === "ambiguous" || job.send.length === 0
        ? { kind: "break" }
        : { kind: "dropBreak", reason: outcome.kind };
}
