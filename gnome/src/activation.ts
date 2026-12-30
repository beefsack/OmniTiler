// Section 6 activation: a qualifying notify::user-time on a
// ledger-hidden window submits focus{win} to core, deferred
// one main-loop turn so Mutter's own unminimise (which lands
// after it raises user-time) has happened; this module never
// unminimises. Judge: ledger-hidden (not a startup hold),
// value newer than the hide-time snapshot and not future
// (GLib monotonic, Mutter's roundtrip clock), uint32 wrap-safe.
// No age limit, no fullscreen guard; demands-attention never
// picks. No answer within 1 s releases the family in the
// timer turn; any prompt committed answer (refusal included)
// cancels the fallback. Fences: generation loss, lock,
// disable, window death; stamps recheck at fire time.

import GLib from "gi://GLib";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import type { WindowLike } from "gi://Meta";
import { cmdFocus, type WorldInlineResult } from "../../ts/world-client/src/index";
import { inlineAdmission, scheduleCaptureWake, submitInlineCommand } from "./capture-loop";
import { sessionLockHeld } from "./runtime-state";
import { stableSequenceId, windowLivenessOk } from "./observe";
import { constNumber, type RuntimeState } from "./runtime-state";

const ACTIVATION_FALLBACK_MS = 1000;

// Wrap-safe uint32 "value is ahead of base within half the
// range" - XSERVER_TIME_IS_BEFORE's mirror (Mutter
// display-private.h), so a value just past the 2^32 wrap
// still reads newer than a near-maximum base.
function aheadOf32(value: number, base: number): boolean {
    const diff = (value - base) >>> 0;
    return diff !== 0 && diff < 0x80000000;
}

// Newer than the hide baseline. A 0 baseline is unset
// (Mutter's XSERVER_TIME_IS_BEFORE: any real timestamp is
// after it, at any uptime); otherwise wrap-safe ahead.
function newerThanHide(value: number, hideTime: number): boolean {
    return hideTime === 0 ? value !== 0 : aheadOf32(value, hideTime);
}

interface PendingPick {
    readonly win: WindowLike;
    readonly generation: number;
    idleId: number | null;
}

interface AwaitingAnswer {
    readonly win: WindowLike;
    readonly token: string;
    readonly generation: number;
    timerId: number | null;
}

export class GnomeHiddenActivation {
    private readonly state: RuntimeState;
    // A successful ledger drop ends the hide episode that
    // minted this window's pick/fallback: cancel both there,
    // so a later re-hide (new episode, same generation) can
    // never be reopened by stale work. All ledger drops ride
    // the one ledgerDrop hook in visibility.ts.
    private readonly ledgerDropHandler = (win: WindowLike): void => {
        this.forgetWindow(win);
    };
    private pending: PendingPick | null = null;
    // One fallback per picked window, bounded by the ledger:
    // a second pick never cancels an unrelated window's
    // unanswered fallback. Entries die with their hide
    // episode (forgetWindow / onLedgerDrop / cancelPending).
    private readonly awaiting = new Map<WindowLike, AwaitingAnswer>();
    private counter = 0;
    private disposed = false;

    constructor(state: RuntimeState) {
        this.state = state;
        if (state.visibility !== null) {
            state.visibility.onLedgerDrop = this.ledgerDropHandler;
        }
    }

    // Signal-turn entry: reads and judges only, then defers.
    noteUserTime(win: WindowLike): void {
        if (this.disposed || this.state.disposed || this.state.ownedMode !== true
            || this.state.visibilityArmed !== true) {
            return;
        }
        const visibility = this.state.visibility;
        // A startup hold is not a hidden family member: its
        // user-time is the newcomer's own, not an activation.
        if (visibility === null || !visibility.isLedgered(win) || visibility.isHeldNewcomer(win)
            || !this.alive(win)) {
            return;
        }
        const value = visibility.userTimeOf(win);
        const hideTime = visibility.hideUserTimeOf(win);
        const now = this.monotonicNowMs();
        if (value === null || hideTime === null || now === null) {
            return;
        }
        if (!newerThanHide(value, hideTime) || aheadOf32(value, now)) {
            return;
        }
        // Last queued pick wins for submission; an already
        // submitted pick keeps its own fallback (see awaiting).
        this.cancelPendingPick();
        const entry: PendingPick = { win, generation: this.state.settingsGeneration, idleId: null };
        this.pending = entry;
        let id: number | null = null;
        try {
            id = GLib.idle_add(constNumber(GLib.PRIORITY_DEFAULT, 0), (): boolean => {
                this.submit(entry);
                return false;
            });
        } catch (error) { void error; id = null; }
        if (typeof id !== "number" || !Number.isSafeInteger(id) || id === 0) {
            // No deferred turn: drop, never submit in-turn.
            if (this.pending === entry) {
                this.pending = null;
            }
            return;
        }
        entry.idleId = id;
    }

    // Window dying (unmanaging/unmanaged): its deferred pick
    // and fallback die with it, so neither ever touches the
    // corpse. Other windows' picks are unaffected.
    forgetWindow(win: WindowLike): void {
        if (this.pending?.win === win) {
            this.cancelPendingPick();
        }
        this.cancelAwaiting(win);
    }

    // Generation loss, lock, release fences: everything
    // pending and unanswered is dropped, sources removed.
    cancelPending(): void {
        this.cancelPendingPick();
        for (const win of this.awaiting.keys()) {
            this.cancelAwaiting(win);
        }
    }

    dispose(): void {
        this.disposed = true;
        const visibility = this.state.visibility;
        if (visibility !== null && visibility.onLedgerDrop === this.ledgerDropHandler) {
            visibility.onLedgerDrop = null;
        }
        this.cancelPending();
    }

    // Committed reply judgement: a positional result cancels
    // the fallback (switch or refusal alike); a missing or
    // not-run result is no answer and keeps it armed.
    noteAnswers(
        sent: readonly { readonly token: string }[],
        results: readonly WorldInlineResult[] | undefined,
    ): void {
        if (results === undefined || results.length === 0) {
            return;
        }
        for (const awaiting of this.awaiting.values()) {
            const index = sent.findIndex((entry) => entry.token === awaiting.token);
            if (index < 0) {
                continue;
            }
            const result = results[index];
            if (result === undefined || result.outcome === "not-run") {
                continue;
            }
            this.cancelAwaiting(awaiting.win);
            if (result.outcome === "failed" || result.result?.op === "rejected") {
                this.state.log.warn(`event=hidden-activation-refused reason=${result.outcome === "failed" ? "failed" : "rejected"}`);
            }
        }
    }

    private submit(entry: PendingPick): void {
        if (this.pending !== entry) {
            return;
        }
        this.pending = null;
        if (this.disposed || this.state.disposed
            || entry.generation !== this.state.settingsGeneration
            || this.state.sleeping || this.lockedNow()) {
            return;
        }
        const visibility = this.state.visibility;
        if (visibility === null || !visibility.isLedgered(entry.win) || !this.alive(entry.win)) {
            return;
        }
        const winId = stableSequenceId(entry.win);
        if (winId === null) {
            return;
        }
        this.counter += 1;
        const token = `hidden-activation:${winId}:${this.counter}`;
        if (!submitInlineCommand(this.state, cmdFocus(winId), token)) {
            // Saturation-only local refusal (valid, bound,
            // unsuspended): no answer will ever arrive for a
            // command that never queued, so section 6's 1 s
            // no-answer release arms here too. Every other
            // gate stays fail-closed with no fallback.
            if (inlineAdmission(this.state) === "saturated") {
                this.armFallback(entry.win, token, entry.generation);
            }
            return;
        }
        this.armFallback(entry.win, token, entry.generation);
    }

    private armFallback(win: WindowLike, token: string, generation: number): void {
        // A re-pick of the same window replaces only its own
        // fallback; other windows' unanswered picks stay armed.
        this.cancelAwaiting(win);
        const awaiting: AwaitingAnswer = { win, token, generation, timerId: null };
        this.awaiting.set(win, awaiting);
        let id: number | null = null;
        try {
            id = GLib.timeout_add(
                constNumber(GLib.PRIORITY_DEFAULT, 0),
                ACTIVATION_FALLBACK_MS,
                (): boolean => {
                    this.fallbackFired(awaiting);
                    return false;
                },
            );
        } catch (error) { void error; id = null; }
        if (typeof id !== "number" || !Number.isSafeInteger(id) || id === 0) {
            // Timer failed: judge now (visibility.ts precedent).
            this.fallbackFired(awaiting);
            return;
        }
        awaiting.timerId = id;
    }

    private fallbackFired(awaiting: AwaitingAnswer): void {
        if (this.awaiting.get(awaiting.win) !== awaiting) {
            return;
        }
        this.awaiting.delete(awaiting.win);
        awaiting.timerId = null;
        if (this.disposed || this.state.disposed
            || awaiting.generation !== this.state.settingsGeneration
            || this.state.sleeping || this.lockedNow()) {
            return;
        }
        const visibility = this.state.visibility;
        if (visibility === null || !visibility.isLedgered(awaiting.win) || !this.alive(awaiting.win)) {
            return;
        }
        visibility.showFamilyContaining(awaiting.win);
        scheduleCaptureWake(this.state);
    }

    private alive(win: WindowLike): boolean {
        return !this.state.unmanagedWindows.has(win) && windowLivenessOk(win);
    }

    private lockedNow(): boolean {
        try {
            return sessionLockHeld(Main.sessionMode?.isLocked);
        } catch (error) {
            void error;
            return true;
        }
    }

    private monotonicNowMs(): number | null {
        const us = GLib.get_monotonic_time();
        return typeof us === "number" && Number.isSafeInteger(us) && us >= 0
            ? Math.floor(us / 1000) >>> 0
            : null;
    }

    private cancelPendingPick(): void {
        const entry = this.pending;
        this.pending = null;
        if (entry !== null) {
            this.removeSource(entry.idleId);
            entry.idleId = null;
        }
    }

    private cancelAwaiting(win: WindowLike): void {
        const awaiting = this.awaiting.get(win);
        if (awaiting === undefined) {
            return;
        }
        this.awaiting.delete(win);
        this.removeSource(awaiting.timerId);
        awaiting.timerId = null;
    }

    private removeSource(id: number | null): void {
        if (id === null) {
            return;
        }
        try {
            GLib.source_remove(id);
        } catch (error) { void error; }
    }
}

export function createStateActivation(state: RuntimeState): GnomeHiddenActivation {
    return new GnomeHiddenActivation(state);
}
