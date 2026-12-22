// Native input ingress for the GNOME adapter: passive window-drag
// lifecycle classified at grab-end, an always-PROPAGATE Clutter
// event filter for focus-follows-cursor only, and opt-in
// focus-follows-cursor crossing detection. Pure structural
// port: no gi:// imports, no Shell state of its own. The host
// supplies callback adapters (bound-token resolution, pointer
// sampling, stage pick, filter install, wake scheduling) and calls
// the entry points from its native handlers. This module never
// focuses, never warps (the GNOME route declares warp:false),
// never starts a timer, and never returns STOP from the filter.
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
// Cursor facts: cached motion actor/coords serve crossing-wake
// dedup ONLY. `captureCursorFacts()` (called by the host's report
// lane at capture time, never per-event) samples the global
// pointer fresh and picks the reactive actor at that point via
// the host port (`stage.get_actor_at_pos`), then climbs to the
// window actor. Suppressed (cursor null, hit "") while FFC is
// off, fullscreen-suspended, a grab is active, or disposed -
// and the pick port is not invoked in suppressed states.
//
// Host wiring obligations:
// - `onFilterWanted` is edge-triggered for the FFC filter only;
//   it is disarmed for the whole grab (no drag filter exists).
//   Removal at grab begin and re-install at grab end are edges
//   the host simply follows; no armed-state reporting is needed.
// - In the grab-op-end handler call
//   `grabEnd(window, Clutter.get_current_event())` synchronously
//   (null when no event is being dispatched).
// - Retain position-changed/size-changed evidence only for the
//   grabbed window. Sample `[x, y]` from `global.get_pointer()`
//   and pick with `stage.get_actor_at_pos(REACTIVE, x, y)`.
// - Single dispatch path: `onWake` fires when a gesture row
//   becomes pending and on FFC token crossings. The host then
//   pulls `pendingIngress()` (embed the exact handle in the
//   capture, return it to `acknowledgePending` once incorporated)
//   and/or `captureCursorFacts()`.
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
    // Edge-triggered filter install/remove request (see obligations).
    readonly onFilterWanted?: (wanted: boolean) => void;
    // Single wake/dispatch path: a gesture row became pending, or
    // an FFC bound-token crossing was observed.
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
export const CLUTTER_EVENT_TYPE_KEY_PRESS = 1;
export const CLUTTER_EVENT_TYPE_MOTION = 3;
export const CLUTTER_EVENT_TYPE_BUTTON_PRESS = 6;
export const CLUTTER_EVENT_TYPE_BUTTON_RELEASE = 7;
export const CLUTTER_EVENT_TYPE_TOUCH_END = 11;
export const CLUTTER_EVENT_TYPE_TOUCH_CANCEL = 12;
// ClutterEventFlags: SYNTHETIC marks compositor-generated motion.
export const CLUTTER_EVENT_FLAG_SYNTHETIC = 1;
// Clutter keysyms (clutter-keysyms.h).
export const CLUTTER_KEY_ESCAPE = 0xff1b;
export const CLUTTER_KEY_RETURN = 0xff0d;
export const CLUTTER_KEY_KP_ENTER = 0xff8d;
// Clutter.EVENT_PROPAGATE: the only value the filter ever returns.
export const CLUTTER_EVENT_PROPAGATE = 0;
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
    return Object.freeze([Math.round(x), Math.round(y), Math.round(width), Math.round(height)] as const);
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
    private filterWantedNotified = false;
    private focusFollowsCursorFlag = false;
    private fullscreenSuspendedFlag = false;
    private activeGrab: ActiveGrab | null = null;
    private pendingQueue: PendingGestureIngress[] = [];
    private activePending: PendingGestureIngress | null = null;
    private overflowDropped = 0;
    private nextGestureId = 1;
    private nextSeq = 1;
    private ffcLastToken: string | null = null;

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
        if (!enabled) {
            this.ffcLastToken = null;
        }
        this.syncFilterWanted();
    }

    // Host-derived focused-fullscreen suspension. While suspended
    // the FFC lane owns no hook and suppresses crossings and
    // capture facts; explicit commands never reach this module.
    setFullscreenSuspended(suspended: boolean): void {
        if (this.disposedFlag || suspended === this.fullscreenSuspendedFlag) {
            return;
        }
        this.fullscreenSuspendedFlag = suspended;
        if (suspended) {
            this.ffcLastToken = null;
        }
        this.syncFilterWanted();
    }

    // Capture-time cursor facts: fresh global pointer sample plus
    // a fresh reactive pick at that point, climbed to the bound
    // token. Never uses cached motion facts, never wakes. The
    // pick port is not invoked while suppressed. A null pointer
    // sample yields a null cursor and no hit (no guessed point).
    captureCursorFacts(): CursorFacts {
        if (this.disposedFlag || !this.focusFollowsCursorFlag || this.fullscreenSuspendedFlag || this.activeGrab !== null) {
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
        // FFC filter disarms for the whole grab (edge to host).
        this.syncFilterWanted();
        if (token !== null && start !== null) {
            this.offerRow(this.makeRow(active, start, "started", active.startCursor, false), false);
        }
        return true;
    }

    // Meta.Window::position-changed / size-changed for the grabbed
    // window. Latest-wins into the active grab's pending slot; an
    // unacknowledged started/update is replaced (the replacement
    // carries the immutable start snapshot core binds from).
    noteWindowMoved(nativeWindow: unknown): void {
        const active = this.activeGrab;
        if (this.disposedFlag || active === null || active.stale || active.token === null || active.start === null) {
            return;
        }
        if (!this.isActiveWindow(nativeWindow, active)) {
            return;
        }
        this.offerRow(this.makeRow(active, active.start, "updated", this.samplePointer(), false), false);
    }

    // Meta.Display::grab-op-end. `currentEvent` is the native
    // event currently being dispatched (`Clutter.get_current_event()`
    // sampled by the host in this signal handler, where
    // `meta_window_drag_end` emits synchronously), or null when
    // none is dispatched. The final pointer is sampled
    // synchronously here; the terminal is classified from the
    // current event per the header table, anything unproved
    // cancels. The sticky terminal preempts coalesced updates,
    // and the FFC filter re-arms (edge) as the grab clears.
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
        // Pre-grab crossing cache is stale after the grab; the
        // next FFC motion re-resolves and re-wakes honestly.
        this.ffcLastToken = null;
        this.syncFilterWanted();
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

    // The Clutter event filter callback. Always returns
    // CLUTTER_EVENT_PROPAGATE and never throws into dispatch.
    // Outside a grab it detects FFC crossings on motion only;
    // the actor climb deduplicates wakes, not captured hit facts.
    filterEvent(event: NativeClutterEventLike | null | undefined, eventActor: NativeActorLike | null | undefined): number {
        if (this.disposedFlag || event === null || event === undefined) {
            return CLUTTER_EVENT_PROPAGATE;
        }
        try {
            const type = finiteNumber(invokeMember(event, "type"));
            const active = this.activeGrab;
            if (active !== null) {
                // No drag filter by design: events seen here are
                // not retained as evidence. The terminal is
                // classified at grab-end from the then-current
                // dispatched event. FFC is suppressed in grabs.
                return CLUTTER_EVENT_PROPAGATE;
            }
            if (!this.focusFollowsCursorFlag || this.fullscreenSuspendedFlag) {
                return CLUTTER_EVENT_PROPAGATE;
            }
            if (type !== CLUTTER_EVENT_TYPE_MOTION) {
                return CLUTTER_EVENT_PROPAGATE;
            }
            const flags = finiteNumber(invokeMember(event, "get_flags"));
            if (flags !== null && (flags & CLUTTER_EVENT_FLAG_SYNTHETIC) !== 0) {
                return CLUTTER_EVENT_PROPAGATE;
            }
            const token = this.resolveActorWindow(eventActor);
            if (token !== this.ffcLastToken) {
                const previous = this.ffcLastToken;
                this.ffcLastToken = token;
                if (token !== null || previous !== null) {
                    this.wake();
                }
            }
        } catch (error) {
            void error;
        }
        return CLUTTER_EVENT_PROPAGATE;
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

    // Clears pending/crossing state for a new host generation.
    // Ids and seqs stay monotonic (core replays at or below its
    // watermark refuse; ids are never reused here). A native grab
    // still in flight survives as a stale barrier only: the
    // capture barrier, FFC filter disarm, and cursor-fact
    // suppression hold across the rebind, while every queued row
    // (including a finished grab's terminal drop intent) is
    // discarded and the stale grab produces no terminal when it
    // ends - it only clears, re-arming the filter edge.
    reset(): void {
        if (this.activeGrab !== null) {
            this.activeGrab = { ...this.activeGrab, stale: true };
        }
        this.pendingQueue = [];
        this.activePending = null;
        this.overflowDropped = 0;
        this.ffcLastToken = null;
        this.syncFilterWanted();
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
        this.ffcLastToken = null;
        this.syncFilterWanted();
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

    private desiredFilterWanted(): boolean {
        if (this.disposedFlag) {
            return false;
        }
        // The filter serves FFC only and disarms during grabs:
        // no drag filter is needed for end classification.
        return (
            this.focusFollowsCursorFlag &&
            !this.fullscreenSuspendedFlag &&
            this.activeGrab === null
        );
    }

    private syncFilterWanted(): void {
        const wanted = this.desiredFilterWanted();
        if (wanted === this.filterWantedNotified) {
            return;
        }
        this.filterWantedNotified = wanted;
        try {
            this.options.onFilterWanted?.(wanted);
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
