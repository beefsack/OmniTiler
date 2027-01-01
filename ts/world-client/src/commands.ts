import { DIRECTIONS } from "./parse-util";
import type { SendSource, WorldCommand } from "./types";

// Command constructors: the only workspace-policy vocabulary. Numbered
// index 1..9 (0 is the trailing path for send-numbered); relative delta
// -1/+1. Selection outputs are null for core-resolved (cursor-first) or an
// opaque id for a genuinely semantic explicit output.
export function cmdSelectNumbered(out: string | null, index: number): WorldCommand | null {
    if (!Number.isInteger(index) || index < 1 || index > 9) {
        return null;
    }
    return { op: "select-numbered", out, index };
}
export function cmdSelectRelative(out: string | null, delta: number): WorldCommand | null {
    if (delta !== -1 && delta !== 1) {
        return null;
    }
    return { op: "select-relative", out, delta };
}
export function cmdSelectPrevious(out: string | null): WorldCommand {
    return { op: "select-previous", out };
}
export function cmdSelectTrailing(out: string | null): WorldCommand {
    return { op: "select-trailing", out };
}
export function cmdSend(win: string, out: string, ws: string, follow: boolean): WorldCommand {
    return { op: "send", win, out, ws, follow };
}
// Typed send sources: explicit names a genuinely semantic output, implicit
// selects a core-owned fallback chain. Never a bare string.
export function explicitSource(out: string): SendSource {
    return { explicit: out };
}
export function implicitSource(token: "home-then-action"): SendSource {
    return { implicit: token };
}
export function cmdSendRelative(win: string, source: SendSource, delta: number, follow: boolean): WorldCommand | null {
    if (delta !== -1 && delta !== 1) {
        return null;
    }
    return { op: "send-relative", win, source, delta, follow };
}
// Numbered send over the core-resolved positional ring: index 0 is the
// trailing path (reuse or stable pending token under core), 1..9 are ring
// positions. Resolution is all core; the adapter never maps positions
// locally. Sends never view-switch, including stays.
export function cmdSendNumbered(win: string, source: SendSource, index: number, follow: boolean): WorldCommand | null {
    if (!Number.isInteger(index) || index < 0 || index > 9) {
        return null;
    }
    return { op: "send-numbered", win, source, index, follow };
}
// Planner-owned per-workspace tiling mode: the neutral toggle flips the
// core-retained mode at execution time so racing toggles compose with no
// adapter snapshot policy. The adapter never decides tiling mode locally.
export function cmdToggleWorkspaceTiling(out: string, ws: string): WorldCommand {
    return { op: "toggle-workspace-tiling", out, ws };
}
// Implicit active-arm toggle: neither leg rides the wire; the core
// resolves the active output and its genuinely shown workspace at
// execution time. Only for adapters that positively know no window
// is focused (see the GNOME shortcut lane).
export function cmdToggleActiveWorkspaceTiling(): WorldCommand {
    return { op: "toggle-workspace-tiling" };
}
export function cmdToggleMaximize(win: string): WorldCommand {
    return { op: "toggle-maximize", win };
}
export function cmdToggleSticky(win: string): WorldCommand {
    return { op: "toggle-sticky", win };
}
export function cmdToggleFullscreen(win: string): WorldCommand {
    return { op: "toggle-fullscreen", win };
}
export function cmdToggleOrientation(win: string): WorldCommand {
    return { op: "toggle-orientation", win };
}
// Direct v4 resize (world_protocol.rs decode_command_v4): press is the
// key-repeat index (0 first, saturating at u32). Mode beyond the pair
// the callbacks produce, or an out-of-range press, refuses here.
export function cmdResize(win: string, direction: string, mode: string, press: number): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    if (mode !== "inwards" && mode !== "outwards") {
        return null;
    }
    if (!Number.isInteger(press) || press < 0 || press > 4294967295) {
        return null;
    }
    return { op: "resize", win, direction, mode, press };
}
export function cmdMigrateWorkspace(from: string, to: string, ws: string): WorldCommand | null {
    if (from === to) {
        return null;
    }
    return { op: "migrate-workspace", from, to, ws };
}
// Direction-only intents (core-owned topology): the adapter names the
// direction (plus window or follow flag) only; the core resolves the
// strict target. No float routing key on the wire: float-origin fallback
// keeps its press-time subject LOCALLY (queued-intent flag in the entry),
// the wire shape is identical.
export function cmdFocusDirectional(win: string, direction: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "focus-directional", win, direction };
}
export function cmdMoveDirectional(win: string, direction: string, sameAxis: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    if (sameAxis !== "group-with-neighbor" && sameAxis !== "swap-with-neighbor") {
        return null;
    }
    return { op: "move-directional", win, direction, sameAxis };
}
export function cmdSendDirectional(win: string, direction: string, follow: boolean): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "send-directional", win, direction, follow };
}
// Whole-workspace migration by direction only: the adapter names the
// direction; the core resolves the action source and its current view from
// the neutral report facts (actionForeground/actionCached). Legacy
// from/ws keys are deleted and refuse as unknown fields.
export function cmdMigrateDirectional(direction: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "migrate-directional", direction };
}
export function cmdFocus(win: string): WorldCommand {
    return { op: "focus", win };
}
