// Native input ingress for the GNOME adapter: passive window-drag
// lifecycle classified at grab-end, plus opt-in
// focus-follows-cursor crossing detection off the cursor
// tracker's `position-invalidated` signal. Pure structural
// port: no gi:// imports, no Shell state of its own. The host
// supplies callback adapters (bound-token resolution, pointer
// sampling, stage pick, tracker subscription, coalesced check
// scheduling, wake scheduling) and calls the entry points from
// its native handlers. This module never focuses, never warps
// (the GNOME route declares warp:false), and never starts a
// timer. There is no Clutter event filter in this lane: the
// earlier FIFO display filter stops Wayland surface MOTION
// before stage dispatch on Mutter 50/51, so it can never see
// the crossings it exists to report.
//
// End-of-grab classification (meta-window-drag.c, 48 and 51
// identical; clutter-main.c `clutter_stage_process_event` pushes
// the current event around seat/dispatch processing and
// clutter-event.c exposes it as `Clutter.get_current_event()`):
// `meta_window_drag_end` emits grab-op-end synchronously inside
// the actor "event" dispatch that is ending the grab, so the
// host passes that currently dispatched event to `grabEnd` and
// the terminal is classified from it - no retained filter
// witnesses, no stale second-device evidence, no drag filter:
// - pointer grabs: BUTTON_RELEASE button 1/resize-button (host
//   `isReleaseButton`), TOUCH_END, or BUTTON_PRESS (extra-button
//   press ends via end_grab_op) => released.
// - keyboard grabs: KEY_PRESS Return/KP_Enter => released
//   (processors return handled=false -> end+commit). Other
//   Mutter endings (any other key committing, pointer route
//   under the device guard) are deliberately unproved here.
// - KEY_PRESS Escape => cancelled esc=true; TOUCH_CANCEL =>
//   cancelled; absent/unreadable/other/null current event =>
//   cancelled. Caveat: an unmanaged-window ending that fires
//   during dispatch of a witness-type event classifies by that
//   event; every traced route orders the drag handler
//   synchronously inside the same dispatch as the end input.
//
// Cursor facts: fresh sample per capture, plus a pick while FFC
// is on; the core owns the crossing-only rule. Off rides point-only
// (no pick); the first capture after enabling rides null until a
// committed capture acknowledges it (see `ffcNullPending`).
//
// Host wiring obligations:
// - `onTrackingWanted` edges for the FFC subscription only,
//   disarmed for the whole grab; missing/throwing probes fail
//   closed (no subscription, no wake lane, no facts).
// - `scheduleCursorCheck` arms one coalesced before-redraw check
//   (null = unavailable, fail closed, never poll); the host runs
//   it exactly once. Edges that tear the lane down cancel it.
// - In the grab-op-end handler call
//   `grabEnd(window, Clutter.get_current_event())` synchronously
//   (null when no event is being dispatched).
// - Retain position-changed/size-changed evidence only for the
//   grabbed window. Sample `[x, y]` from `global.get_pointer()`
//   and pick with `stage.get_actor_at_pos(REACTIVE, x, y)`.
// - Single dispatch path: `onWake` fires when a gesture row
//   becomes pending and on an FFC token change. The host pulls
//   `pendingIngress()`/`captureCursorFacts()`, acking gesture rows
//   once a capture lands ready; cursor facts are sampled fresh per
//   capture and never consumed (core owns the crossing-only rule).
// - Pending ownership: started/updated rows for the active grab
//   coalesce into one slot; a terminal replaces that slot in
//   place and is then immutable, preserved in FIFO order until
//   the host acks its exact handle - a second grab starting
//   before the first ack never overwrites an unacknowledged
//   terminal. `pendingIngress()` is the queue head; acking the
//   head wakes the host to pull the next entry (no polling). The
// queue is bounded (`MAX_PENDING_INGRESS`); overflow drops the
// NEW row (fail closed, queued rows intact) and sets
// `pendingOverflow` until the queue drains. A generation reset
// drops every queued row; a native grab still in flight is
// retained barrier-only (no rows, terminal included, can be
// produced for it in the new generation).

import type { WorldGestureIngress } from "../../ts/world-client/src/report";
import { isCarriedRect } from "../../ts/world-client/src/seq";

export type GesturePointTuple = readonly [number, number];
type GestureStartTuple = WorldGestureIngress["start"];

export interface NativeRectLike {
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
}

// The grabbed Meta.Window, structurally. `get_frame_rect` in GJS
// yields an Mtk.Rectangle-shaped object.
export interface NativeGrabWindowLike {
    get_frame_rect?: () => NativeRectLike | null | undefined;
}

// Any ClutterActor in the window-actor tree. Only a MetaWindowActor
// answers `get_meta_window`; surface/background ancestors do not.
export interface NativeActorLike {
    get_parent?: () => NativeActorLike | null | undefined;
    get_meta_window?: () => unknown;
}

// A ClutterEvent as GJS exposes it (methods). A missing or throwing
// accessor reads as unreadable, never as a guessed value.
export interface NativeClutterEventLike {
    type?: () => number;
    get_key_symbol?: () => number;
    get_button?: () => number;
    get_flags?: () => number;
}

export interface CursorFacts {
    readonly cursor: GesturePointTuple | null;
    readonly cursorHit: string;
}

export interface GnomeInputTrackerOptions {
    // Maps a native Meta.Window to its bound WorldWindowId token,
    // or null when unbound/foreign.
    readonly resolveWindow: (nativeWindow: unknown) => string | null;
    // Synchronous global pointer sample [x, y], null when unreadable.
    readonly samplePointer: () => GesturePointTuple | null;
    // Fresh reactive-actor pick at a global point (capture-time
    // only): `stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, x, y)`.
    readonly pickActorAt: (x: number, y: number) => NativeActorLike | null;
    // Release-button predicate for pointer grabs (button 1 or the
    // configured mouse-button-resize). Defaults to button 1 only.
    readonly isReleaseButton?: (button: number) => boolean;
    // Edge-triggered tracker subscription request (see obligations).
    readonly onTrackingWanted?: (wanted: boolean) => void;
    // Arm the one coalesced before-redraw cursor check: returns
    // its idempotent cancel, or null when unavailable (fail
    // closed). The tracker never arms a second while one is
    // outstanding and never polls.
    readonly scheduleCursorCheck?: (check: () => void) => (() => void) | null;
    // Single wake/dispatch path: a gesture row became pending, or
    // an FFC bound-token crossing was detected.
    readonly onWake?: () => void;
}

export interface PendingGestureIngress {
    readonly row: WorldGestureIngress;
    readonly seq: number;
}

// Exact facts of the grab currently in flight (null between grabs
// and after the terminal): the adapter joins core preview rows and
// the underlay move trigger against this snapshot only. A stale
// barrier grab retained across a generation reset reports its ids
// with stale=true so no row from the new generation can reuse it.
export interface ActiveGrabFacts {
    readonly id: string;
    readonly token: string | null;
    readonly kind: "move" | "resize";
    readonly keyboard: boolean;
    readonly stale: boolean;
}

// Clutter.EventType values (clutter-enums.h, stable 48-51).
// MOTION carries no consumer here: crossings ride the cursor
// tracker's `position-invalidated` instead (see header).
export const CLUTTER_EVENT_TYPE_KEY_PRESS = 1;
export const CLUTTER_EVENT_TYPE_BUTTON_PRESS = 6;
export const CLUTTER_EVENT_TYPE_BUTTON_RELEASE = 7;
export const CLUTTER_EVENT_TYPE_TOUCH_END = 11;
export const CLUTTER_EVENT_TYPE_TOUCH_CANCEL = 12;
// Clutter keysyms (clutter-keysyms.h).
export const CLUTTER_KEY_ESCAPE = 0xff1b;
export const CLUTTER_KEY_RETURN = 0xff0d;
export const CLUTTER_KEY_KP_ENTER = 0xff8d;
// Bound on unacknowledged pending gesture rows (terminals are
// preserved in FIFO order; overflow drops the new row fail-closed).
export const MAX_PENDING_INGRESS = 8;

// MetaGrabOp layout (meta-enums.h, stable 48-51): base bit set,
// 0x0100 keyboard, 0x0200 unknown-direction, 0xf000 direction for
// resizes. Zero direction field (outside keyboard-unknown) = move.
const GRAB_OP_KEYBOARD = 0x0100;
const GRAB_OP_UNKNOWN = 0x0200;
const GRAB_OP_DIRECTION_MASK = 0xf000;

export interface DecodedGrabOp {
    readonly kind: "move" | "resize";
    readonly keyboard: boolean;
    readonly modal: boolean;
}

export function decodeGrabOp(grabOp: number): DecodedGrabOp | null {
    if (!Number.isInteger(grabOp) || (grabOp & 1) === 0) {
        return null;
    }
    const keyboard = (grabOp & GRAB_OP_KEYBOARD) !== 0;
    const unknown = (grabOp & GRAB_OP_UNKNOWN) !== 0;
    const direction = (grabOp & GRAB_OP_DIRECTION_MASK) !== 0;
    const kind = (keyboard && unknown) || direction ? "resize" : "move";
    return { kind, keyboard, modal: keyboard && kind === "move" };
}

interface ActiveGrab {
    readonly id: string;
    readonly token: string | null;
    readonly nativeWindow: unknown;
    readonly kind: "move" | "resize";
    readonly keyboard: boolean;
    readonly modal: boolean;
    readonly start: GestureStartTuple | null;
    readonly startCursor: GesturePointTuple | null;
    // True after a generation reset retained this native grab as
    // a barrier only: it holds the capture barrier and FFC
    // suppression, but produces no rows in the new generation.
    stale: boolean;
}

function finiteNumber(value: unknown): number | null {
    return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function roundedPoint(value: unknown): GesturePointTuple | null {
    if (!Array.isArray(value)) {
        return null;
    }
    const x = finiteNumber(value[0]);
    const y = finiteNumber(value[1]);
    return x === null || y === null
        ? null
        : Object.freeze([Math.round(x), Math.round(y)] as const);
}

function roundedRect(value: unknown): GestureStartTuple | null {
    if (value === null || typeof value !== "object") {
        return null;
    }
    const x = "x" in value ? finiteNumber(value.x) : null;
    const y = "y" in value ? finiteNumber(value.y) : null;
    const width = "width" in value ? finiteNumber(value.width) : null;
    const height = "height" in value ? finiteNumber(value.height) : null;
    if (x === null || y === null || width === null || height === null) {
        return null;
    }
    // KWin parity: an uncarried grab-start frame offers no ingress
    // row (the grab still tracks locally on the ordinary lane); the
    // shared encoder would otherwise refuse the whole capture.
    const rx = Math.round(x);
    const ry = Math.round(y);
    const rw = Math.round(width);
    const rh = Math.round(height);
    return isCarriedRect(rx, ry, rw, rh) ? Object.freeze([rx, ry, rw, rh] as const) : null;
}

function invokeMember(target: object, name: string): unknown {
    // GJS natives expose members dynamically and may lack the
    // accessor entirely. The single dynamic read lives here; every
    // caller runtime-validates the value before trusting it, and a
    // missing/throwing member reads as null (unreadable).
    try {
        const dynamic = target as Record<string, unknown>;
        if (!(name in dynamic)) {
            return null;
        }
        const member = dynamic[name];
        if (typeof member === "function") {
            const invoke = member as () => unknown;
            return invoke.call(target);
        }
        return member;
    } catch (error) {
        void error;
        return null;
    }
}

export class GnomeInputTracker {
    private readonly options: GnomeInputTrackerOptions;
    private disposedFlag = false;
    private trackingWantedNotified = false;
    private focusFollowsCursorFlag = false;
    private fullscreenSuspendedFlag = false;
    private activeGrab: ActiveGrab | null = null;
    private pendingQueue: PendingGestureIngress[] = [];
    private activePending: PendingGestureIngress | null = null;
    private overflowDropped = 0;
    private nextGestureId = 1;
    private nextSeq = 1;
    // Live FFC wake state. `ffcPriorPoint` is the ONE prior
    // point (sampled on arm/unsuspend/grab-end/reset, advanced
    // by every accepted check sample); null = missing sample,
    // lane fails closed. `ffcLastToken` dedups the wake lane
    // only: a check wakes the host when the picked token changes
    // (entry, departure, or a different window), never on
    // same-window motion once the dedup tokens agree.
    // `ffcCaptureToken` records the token the latest capture
    // resolved (undefined = no capture since the seed cleared):
    // captures this lane never woke for (fullscreen-exit seeding,
    // a swap under a resting pointer) move core's hit without
    // moving `ffcLastToken`, so a check also wakes when the
    // picked token differs from the capture token. Recording
    // spends nothing: a failed, stale or unsent capture leaves
    // `ffcLastToken` behind and the next motion wakes to deliver
    // the entry. The hit published at capture time is always the
    // fresh pick; crossing policy lives in core.
    // position-invalidated proves nothing alone: a wake needs a
    // moved check plus a pick naming a changed token.
    private ffcPriorPoint: GesturePointTuple | null = null;
    private ffcLastToken: string | null = null;
    private ffcCaptureToken: string | null | undefined = undefined;
    private cursorCheckCancel: (() => void) | null = null;
    // Null owed after enabling over an off-mode point core may hold
    // (see `notePointSent`); startup-on owes none.
    private ffcNullPending = false;
    private ffcPointSentWhileOff = false;

    constructor(options: GnomeInputTrackerOptions) {
        this.options = options;
    }

    get disposed(): boolean {
        return this.disposedFlag;
    }

    isGrabActive(): boolean {
        return this.activeGrab !== null;
    }

    activeGrabFacts(): ActiveGrabFacts | null {
        const active = this.activeGrab;
        if (active === null) {
            return null;
        }
        return Object.freeze({
            id: active.id,
            token: active.token,
            kind: active.kind,
            keyboard: active.keyboard,
            stale: active.stale,
        });
    }

    setFocusFollowsCursor(enabled: boolean): void {
        if (this.disposedFlag || enabled === this.focusFollowsCursorFlag) {
            return;
        }
        this.focusFollowsCursorFlag = enabled;
        this.ffcNullPending = enabled && this.ffcPointSentWhileOff;
        if (!enabled) {
            this.clearCursorSeed();
        } else if (this.desiredTrackingWanted()) {
            this.reseedCursor();
        }
        this.syncTrackingWanted();
        if (!enabled) {
            this.cancelCursorCheck();
        }
    }

    // Host-derived focused-fullscreen suspension. While suspended
    // the FFC lane owns no subscription and suppresses crossings
    // and capture facts; explicit commands never reach this module.
    setFullscreenSuspended(suspended: boolean): void {
        if (this.disposedFlag || suspended === this.fullscreenSuspendedFlag) {
            return;
        }
        this.fullscreenSuspendedFlag = suspended;
        if (suspended) {
            this.clearCursorSeed();
        } else if (this.desiredTrackingWanted()) {
            this.reseedCursor();
        }
        this.syncTrackingWanted();
        if (suspended) {
            this.cancelCursorCheck();
        }
    }

    // Reseed on every arm edge (enable, un-suspend, grab-end,
    // reset): fresh prior point (null stays fail-closed until a
    // later edge samples), no dedup token.
    private reseedCursor(): void {
        this.ffcPriorPoint = this.samplePointer();
        this.ffcLastToken = null;
        this.ffcCaptureToken = undefined;
    }

    // Tracker note: enqueue at most one coalesced check. No pick,
    // no wake, no sample while a check is already pending.
    notePointerInvalidated(): void {
        if (this.disposedFlag || !this.focusFollowsCursorFlag || this.fullscreenSuspendedFlag || this.activeGrab !== null) {
            return;
        }
        if (this.cursorCheckCancel !== null || this.ffcPriorPoint === null) {
            return;
        }
        let cancel: (() => void) | null = null;
        try {
            cancel = this.options.scheduleCursorCheck?.((): void => {
                this.runCursorCheck();
            }) ?? null;
        } catch (error) {
            void error;
            cancel = null;
        }
        if (cancel !== null) {
            this.cursorCheckCancel = cancel;
        }
    }

    // Record an off-mode point the host actually sent (facts built
    // here may still prove unsent). Enables the transition null.
    notePointSent(point: GesturePointTuple | null): void {
        if (!this.focusFollowsCursorFlag && point !== null) {
            this.ffcPointSentWhileOff = true;
        }
    }

    // Spend the owed null on a committed capture that carried it.
    acknowledgeCursorNull(): boolean {
        if (!this.ffcNullPending) {
            return false;
        }
        this.ffcNullPending = false;
        this.ffcPointSentWhileOff = false;
        return true;
    }

    // Whether a follow-up seed capture can ride facts right now:
    // FFC on, not fullscreen-suspended, no grab, not disposed.
    cursorSeedLive(): boolean {
        return !this.disposedFlag
            && this.focusFollowsCursorFlag
            && !this.fullscreenSuspendedFlag
            && this.activeGrab === null;
    }

    // Capture-time facts: fresh sample, plus a pick while FFC is
    // on. Nothing is spent here (the core owns crossing policy);
    // the resolved token is only recorded for wake dedup, so an
    // entry in an unsent capture reaches core on the next report.
    captureCursorFacts(): CursorFacts {
        if (this.disposedFlag || this.activeGrab !== null) {
            return Object.freeze({ cursor: null, cursorHit: "" });
        }
        if (!this.focusFollowsCursorFlag) {
            // Off ignores the (possibly stale) fullscreen flag.
            return Object.freeze({ cursor: this.samplePointer(), cursorHit: "" });
        }
        if (this.fullscreenSuspendedFlag || this.ffcNullPending) {
            return Object.freeze({ cursor: null, cursorHit: "" });
        }
        const point = this.samplePointer();
        if (point === null) {
            return Object.freeze({ cursor: null, cursorHit: "" });
        }
        let picked: NativeActorLike | null = null;
        try {
            picked = this.options.pickActorAt(point[0], point[1]) ?? null;
        } catch (error) {
            void error;
            picked = null;
        }
        const token = picked === null ? null : this.resolveActorWindow(picked);
        this.ffcCaptureToken = token;
        return Object.freeze({ cursor: point, cursorHit: token ?? "" });
    }

    // Meta.Display::grab-op-begin. Returns true when a grab is
    // being tracked (bound or suppressed-unbound); false when
    // ignored (disposed, grab already active, undecodable op).
    grabBegin(nativeWindow: unknown, grabOp: number): boolean {
        if (this.disposedFlag || this.activeGrab !== null) {
            return false;
        }
        const decoded = decodeGrabOp(grabOp);
        if (decoded === null || nativeWindow === null || nativeWindow === undefined) {
            return false;
        }
        const token = this.resolveToken(nativeWindow);
        const start = token === null ? null : this.readFrame(nativeWindow);
        const active: ActiveGrab = {
            id: String(this.nextGestureId),
            token,
            nativeWindow,
            kind: decoded.kind,
            keyboard: decoded.keyboard,
            modal: decoded.modal,
            start,
            startCursor: token !== null && start !== null ? this.samplePointer() : null,
            stale: false
        };
        this.nextGestureId += 1;
        this.activeGrab = active;
        // FFC tracking disarms for the whole grab (edges to host):
        // unsubscribe, drop any cursor seed/check from before the grab.
        this.clearCursorSeed();
        this.cancelCursorCheck();
        this.syncTrackingWanted();
        if (token !== null && start !== null) {
            this.offerRow(this.makeRow(active, start, "started", active.startCursor, false), false);
        }
        return true;
    }

    // Meta.Window::position-changed / size-changed for the grabbed
    // window. Latest-wins into the active grab's pending slot; an
    // unacknowledged started/update is replaced (the replacement
    // carries the immutable start snapshot core binds from).
    // True exactly when the row lane took the evidence (a row is
    // queued and the capture wake armed); false leaves the caller
    // on the ordinary invalidation lane.
    noteWindowMoved(nativeWindow: unknown): boolean {
        const active = this.activeGrab;
        if (this.disposedFlag || active === null || active.stale || active.token === null || active.start === null) {
            return false;
        }
        if (!this.isActiveWindow(nativeWindow, active)) {
            return false;
        }
        return this.offerRow(this.makeRow(active, active.start, "updated", this.samplePointer(), false), false) !== null;
    }

    // Meta.Display::grab-op-end. `currentEvent` is the native
    // event currently being dispatched (`Clutter.get_current_event()`
    // sampled by the host in this signal handler, where
    // `meta_window_drag_end` emits synchronously), or null when
    // none is dispatched. The final pointer is sampled
    // synchronously here; the terminal is classified from the
    // current event per the header table, anything unproved
    // cancels. The sticky terminal preempts coalesced updates,
    // and the FFC tracking re-arms (edge, re-baselined) as the
    // grab clears.
    grabEnd(nativeWindow: unknown, currentEvent: NativeClutterEventLike | null | undefined): boolean {
        const active = this.activeGrab;
        if (this.disposedFlag || active === null) {
            return false;
        }
        const finalPointer = this.samplePointer();
        let produced = false;
        if (!active.stale && active.token !== null && active.start !== null) {
            const classified = this.classifyGrabEnd(active, nativeWindow, currentEvent);
            produced = this.offerRow(this.makeRow(active, active.start, classified.phase, finalPointer, classified.esc), true) !== null;
        }
        this.activeGrab = null;
        this.clearCursorSeed();
        this.cancelCursorCheck();
        if (this.desiredTrackingWanted()) {
            this.reseedCursor();
        }
        this.syncTrackingWanted();
        return produced;
    }

    private classifyGrabEnd(
        active: ActiveGrab,
        nativeWindow: unknown,
        currentEvent: NativeClutterEventLike | null | undefined
    ): { readonly phase: WorldGestureIngress["phase"]; readonly esc: boolean } {
        const cancelled = { phase: "cancelled", esc: false } as const;
        if (!this.isActiveWindow(nativeWindow, active)) {
            return cancelled;
        }
        if (currentEvent === null || currentEvent === undefined) {
            return cancelled;
        }
        const type = finiteNumber(invokeMember(currentEvent, "type"));
        if (type === CLUTTER_EVENT_TYPE_KEY_PRESS) {
            const keysym = finiteNumber(invokeMember(currentEvent, "get_key_symbol"));
            if (keysym === CLUTTER_KEY_ESCAPE) {
                return { phase: "cancelled", esc: true };
            }
            if (active.keyboard && (keysym === CLUTTER_KEY_RETURN || keysym === CLUTTER_KEY_KP_ENTER)) {
                return { phase: "released", esc: false };
            }
            return cancelled;
        }
        if (type === CLUTTER_EVENT_TYPE_TOUCH_CANCEL || active.keyboard) {
            return cancelled;
        }
        if (type === CLUTTER_EVENT_TYPE_BUTTON_PRESS || type === CLUTTER_EVENT_TYPE_TOUCH_END) {
            return { phase: "released", esc: false };
        }
        if (type === CLUTTER_EVENT_TYPE_BUTTON_RELEASE) {
            const button = finiteNumber(invokeMember(currentEvent, "get_button"));
            return button !== null && this.isReleaseButton(button)
                ? { phase: "released", esc: false }
                : cancelled;
        }
        return cancelled;
    }

    // Coalesced check body (exactly once). Compares the fresh
    // sample to the prior point BEFORE any pick: equal proves no
    // movement (no pick, no wake, prior kept). A moved sample
    // advances the prior point, picks, and wakes only when the
    // token differs from the dedup token.
    private runCursorCheck(): void {
        this.cursorCheckCancel = null;
        if (this.disposedFlag || !this.focusFollowsCursorFlag || this.fullscreenSuspendedFlag || this.activeGrab !== null) {
            return;
        }
        const point = this.samplePointer();
        if (point === null) {
            return;
        }
        const prior = this.ffcPriorPoint;
        if (prior === null || (point[0] === prior[0] && point[1] === prior[1])) {
            return;
        }
        this.ffcPriorPoint = point;
        let picked: NativeActorLike | null = null;
        try {
            picked = this.options.pickActorAt(point[0], point[1]) ?? null;
        } catch (error) {
            void error;
            picked = null;
        }
        const token = picked === null ? null : this.resolveActorWindow(picked);
        // Wake only on a token change (entry, departure, or a
        // different window) against either dedup token: the wake
        // lane stays crossing-shaped so same-window motion never
        // schedules captures once both tokens agree, while the
        // hit itself rides every capture for core to judge. The
        // capture token covers hits core learned from captures
        // this lane never woke for (exit seeding, swaps under a
        // resting pointer); the wake token keeps an unsent
        // capture from spending the entry.
        if (this.ffcLastToken !== token || (this.ffcCaptureToken !== undefined && this.ffcCaptureToken !== token)) {
            this.ffcLastToken = token;
            // The wake spends the capture-side entry check: while
            // its capture is held (or never lands), same-window
            // motion must stay silent - the wake token alone
            // dedups until a capture lands and re-seeds the
            // capture token. A crossing out and back still wakes
            // on the wake token.
            this.ffcCaptureToken = undefined;
            this.wake();
        }
    }

    private clearCursorSeed(): void {
        this.ffcPriorPoint = null;
        this.ffcLastToken = null;
        this.ffcCaptureToken = undefined;
    }

    private cancelCursorCheck(): void {
        const cancel = this.cursorCheckCancel;
        this.cursorCheckCancel = null;
        if (cancel === null) {
            return;
        }
        try {
            cancel();
        } catch (error) {
            void error;
        }
    }

    // Queue head: the oldest unacknowledged row. Terminals queued
    // behind it stay preserved until acked in order.
    pendingIngress(): PendingGestureIngress | null {
        return this.pendingQueue[0] ?? null;
    }

    // True when rows were dropped fail-closed because the bounded
    // queue was full; clears when the queue drains to empty.
    get pendingOverflow(): boolean {
        return this.overflowDropped > 0;
    }

    // The single exact acknowledgement: only a handle currently
    // queued retires it. Acking the head wakes the host to pull
    // the next entry; newer active samples are never discarded.
    acknowledgePending(pending: PendingGestureIngress | null | undefined): boolean {
        if (pending === null || pending === undefined) {
            return false;
        }
        const index = this.pendingQueue.indexOf(pending);
        if (index < 0) {
            return false;
        }
        this.pendingQueue.splice(index, 1);
        if (this.activePending === pending) {
            this.activePending = null;
        }
        if (this.pendingQueue.length === 0) {
            this.overflowDropped = 0;
        } else if (index === 0) {
            this.wake();
        }
        return true;
    }

    // Clears pending rows and the cursor seed for a new host generation.
    // Ids and seqs stay monotonic (core replays at or below its
    // watermark refuse; ids are never reused here). A native grab
    // still in flight survives as a stale barrier only: the
    // capture barrier, FFC subscription disarm, and cursor-fact
    // suppression hold across the rebind, while every queued row
    // (including a finished grab's terminal drop intent) is
    // discarded and the stale grab produces no terminal when it
    // ends - it only clears, re-arming the tracking edge.
    reset(): void {
        if (this.activeGrab !== null) {
            this.activeGrab = { ...this.activeGrab, stale: true };
        }
        this.pendingQueue = [];
        this.activePending = null;
        this.overflowDropped = 0;
        this.clearCursorSeed();
        this.cancelCursorCheck();
        if (this.desiredTrackingWanted()) {
            this.reseedCursor();
        }
        this.syncTrackingWanted();
    }

    dispose(): void {
        if (this.disposedFlag) {
            return;
        }
        this.disposedFlag = true;
        this.activeGrab = null;
        this.pendingQueue = [];
        this.activePending = null;
        this.overflowDropped = 0;
        this.clearCursorSeed();
        this.cancelCursorCheck();
        this.syncTrackingWanted();
    }

    private isReleaseButton(button: number): boolean {
        if (this.options.isReleaseButton === undefined) {
            return button === 1;
        }
        try {
            return this.options.isReleaseButton(button) === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private desiredTrackingWanted(): boolean {
        if (this.disposedFlag) {
            return false;
        }
        // Tracking serves FFC only and disarms during grabs:
        // no subscription is needed for end classification.
        return (
            this.focusFollowsCursorFlag &&
            !this.fullscreenSuspendedFlag &&
            this.activeGrab === null
        );
    }

    private syncTrackingWanted(): void {
        const wanted = this.desiredTrackingWanted();
        if (wanted === this.trackingWantedNotified) {
            return;
        }
        this.trackingWantedNotified = wanted;
        try {
            this.options.onTrackingWanted?.(wanted);
        } catch (error) {
            void error;
        }
    }

    // Queue ownership: the active grab's started/updated entry
    // coalesces in place; a terminal replaces it in place (or
    // appends when the active entry was already acked) and is
    // immutable thereafter. Appends beyond the bound drop the new
    // row fail-closed and record the overflow.
    private offerRow(row: WorldGestureIngress, terminal: boolean): PendingGestureIngress | null {
        const activeIndex = this.activePending === null ? -1 : this.pendingQueue.indexOf(this.activePending);
        if (activeIndex >= 0) {
            const entry: PendingGestureIngress = Object.freeze({ row, seq: this.nextSeq });
            this.nextSeq += 1;
            this.pendingQueue[activeIndex] = entry;
            this.activePending = terminal ? null : entry;
            this.wake();
            return entry;
        }
        this.activePending = null;
        if (this.pendingQueue.length >= MAX_PENDING_INGRESS) {
            this.overflowDropped += 1;
            return null;
        }
        const entry: PendingGestureIngress = Object.freeze({ row, seq: this.nextSeq });
        this.nextSeq += 1;
        this.pendingQueue.push(entry);
        if (!terminal) {
            this.activePending = entry;
        }
        this.wake();
        return entry;
    }

    private wake(): void {
        try {
            this.options.onWake?.();
        } catch (error) {
            void error;
        }
    }

    private makeRow(
        active: ActiveGrab,
        start: GestureStartTuple,
        phase: WorldGestureIngress["phase"],
        cursor: GesturePointTuple | null,
        esc: boolean
    ): WorldGestureIngress {
        const row: WorldGestureIngress = {
            win: active.token as string,
            kind: active.kind,
            phase,
            id: active.id,
            cursor: cursor === null ? null : Object.freeze([cursor[0], cursor[1]] as const),
            startCursor: active.startCursor === null
                ? null
                : Object.freeze([active.startCursor[0], active.startCursor[1]] as const),
            esc,
            modal: active.modal,
            start: Object.freeze([start[0], start[1], start[2], start[3]] as const)
        };
        return Object.freeze(row);
    }

    private isActiveWindow(nativeWindow: unknown, active: ActiveGrab): boolean {
        if (nativeWindow === active.nativeWindow) {
            return true;
        }
        return active.token !== null && this.resolveToken(nativeWindow) === active.token;
    }

    private resolveToken(nativeWindow: unknown): string | null {
        try {
            const token = this.options.resolveWindow(nativeWindow);
            return typeof token === "string" && token !== "" ? token : null;
        } catch (error) {
            void error;
            return null;
        }
    }

    private samplePointer(): GesturePointTuple | null {
        try {
            return roundedPoint(this.options.samplePointer());
        } catch (error) {
            void error;
            return null;
        }
    }

    private readFrame(nativeWindow: unknown): GestureStartTuple | null {
        try {
            const win = nativeWindow as NativeGrabWindowLike;
            if (typeof win.get_frame_rect !== "function") {
                return null;
            }
            return roundedRect(win.get_frame_rect());
        } catch (error) {
            void error;
            return null;
        }
    }

    // Climb the actor's ancestors to its MetaWindowActor (first
    // ancestor answering `get_meta_window`), then map through the
    // host resolver. Depth-capped defensively.
    private resolveActorWindow(actor: NativeActorLike | null | undefined): string | null {
        let current: NativeActorLike | null | undefined = actor;
        for (let depth = 0; depth < 32 && current !== null && current !== undefined; depth += 1) {
            let metaWindow: unknown = null;
            try {
                metaWindow = typeof current.get_meta_window === "function" ? current.get_meta_window() : null;
            } catch (error) {
                void error;
                metaWindow = null;
            }
            if (metaWindow !== null && metaWindow !== undefined) {
                return this.resolveToken(metaWindow);
            }
            let parent: NativeActorLike | null | undefined = null;
            try {
                parent = typeof current.get_parent === "function" ? current.get_parent() : null;
            } catch (error) {
                void error;
                parent = null;
            }
            current = parent;
        }
        return null;
    }
}
