// Shared strict-parse vocabulary, caps, and helpers for the v4 wire
// decoders (mirrors tiler-protocol world_protocol.rs exactly).

import { isCanonicalU64, isCarriedRect as isCarriedRectBounds, isOpaqueId } from "./seq";
import type { WorldAuthorityScope, WorldHoldReason, WorldScopeAuth } from "./types";

const DIRECTIONS = new Set(["left", "right", "up", "down"]);

function isRect(value: unknown): value is [number, number, number, number] {
    if (!Array.isArray(value) || value.length !== 4) {
        return false;
    }
    return (value as ReadonlyArray<unknown>).every(
        (n) => typeof n === "number" && Number.isInteger(n),
    );
}

function isI32(value: unknown): value is number {
    return typeof value === "number" && Number.isInteger(value) &&
        value >= -2147483648 && value <= 2147483647;
}

// Carried-rectangle gate over adapter-normalized integer geometry (mirrors
// tiler-core bounds::valid_carried_rect): every reply/presentation/result
// rect must satisfy this, never a bare integer-quad check.
function isCarriedRect(value: unknown): value is [number, number, number, number] {
    if (!isRect(value)) {
        return false;
    }
    const [x, y, w, h] = value;
    return isCarriedRectBounds(x, y, w, h);
}

// Closed hold-reason vocabulary plus the empty non-hold marker.
const HOLD_OR_EMPTY = new Set([
    "", "unreadable", "incomplete-inventory", "gesture-barrier", "refused-target",
    "ambiguous-creation", "occupied-removal", "constraint-clamp", "minimized",
]);

// Staged v4 reply section caps (mirror the core report-side lane caps).
// Over-cap sections refuse the whole message.
const MAX_REPLY_SCOPES = 1024;
const MAX_REPLY_WORKSPACES = 1024;
const MAX_REPLY_OUTPUTS = 16;
const MAX_REPLY_WINDOWS = 10000;
const MAX_REPLY_TRANSFERS = 1024;
const MAX_REPLY_OPERATIONS = 1024;
const MAX_REPLY_NATIVE_CREATIONS = 256;
const MAX_REPLY_SWITCH_EVENTS = 1024;
const MAX_REPLY_DIAGNOSTICS = 10000;
// Capture-local inline batch bound (broker MAX_PENDING_COMMANDS): the
// request refuses when the parked FIFO plus inline array exceeds 128, so a
// committed bound reply lane never exceeds it. The parser also refuses an
// empty lane, since the field is emitted only for nonempty inline work.
export const MAX_INLINE_COMMANDS = 128;
const MAX_STATE_TARGETS_PER_WINDOW = 4;
export const MAX_ROSTER_NATIVE = 25;
const MAX_ROSTER_STEPS = MAX_ROSTER_NATIVE * 2 + MAX_REPLY_WINDOWS + MAX_REPLY_OUTPUTS;

// Closed v4 scope union: the output arm and workspace arm have disjoint key
// sets; no string/composite compatibility form is accepted.
function parseAuthorityScope(value: unknown): WorldAuthorityScope {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("scope-shape");
    }
    const o = value as Record<string, unknown>;
    if (o["kind"] === "output") {
        if (!hasExactKeys(o, ["kind", "out"]) || !isOpaqueId(o["out"])) {
            throw new Error("scope-output");
        }
        return { kind: "output", out: o["out"] as string };
    }
    if (o["kind"] === "workspace") {
        if (!hasExactKeys(o, ["kind", "out", "ws"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])) {
            throw new Error("scope-workspace");
        }
        return { kind: "workspace", out: o["out"] as string, ws: o["ws"] as string };
    }
    throw new Error("scope-kind");
}

// Closed authority pair: controlled/untouched rows carry reason "",
// hold rows carry exactly one closed hold token.
function parseAuthorityPair(
    o: Record<string, unknown>, authKey: string, reasonKey: string,
): { auth: WorldScopeAuth; reason: WorldHoldReason } {
    const auth = o[authKey];
    const reason = o[reasonKey];
    if (typeof auth !== "string" || typeof reason !== "string") {
        throw new Error("auth-shape");
    }
    if (auth === "controlled" || auth === "untouched") {
        if (reason !== "") {
            throw new Error("nonhold-reason");
        }
        return { auth, reason: "" };
    }
    if (auth === "hold") {
        if (reason === "" || !HOLD_OR_EMPTY.has(reason)) {
            throw new Error("hold-reason");
        }
        return { auth: "hold", reason: reason as WorldHoldReason };
    }
    throw new Error("auth");
}

// Quoted-decimal counter or null: JSON numbers refuse, never coerce.
function optU64orNull(value: unknown): string | null {
    if (value === null) {
        return null;
    }
    if (typeof value === "string" && isCanonicalU64(value)) {
        return value;
    }
    throw new Error("u64");
}

function reqOpaqueId(value: unknown): string {
    if (!isOpaqueId(value)) {
        throw new Error("opaque-id");
    }
    return value as string;
}

const FOCUS_CAUSES = new Set([
    "explicit-command", "automatic-admission", "focus-follows-cursor", "positive-close",
]);
const MAX_FOCUS_MEMBERS = 10000;
const MAX_FOCUS_VIEWS = 16;
const MAX_FOCUS_SELECTED = 16;
const MAX_FOCUS_DEPARTING = 16;
const FLOAT_OPERATION_OUTCOMES = new Set([
    "float-frame-proven", "float-refused-proven", "float-abandoned",
]);
const OPERATION_OUTCOMES = new Set([
    "continued-tiled", "continued-float", "refused-proven",
    "abandoned-external-clear", "abandoned-focus-changed", "abandoned-view-changed",
    "abandoned-homing-changed", "abandoned-closed", "abandoned-fullscreen",
    "superseded", "continuation-refused",
    "float-frame-proven", "float-refused-proven", "float-abandoned",
]);
// 16 narrow settlement tokens (anything else valid here is a reject kind).
const OPERATION_NARROW_CAUSES = new Set([
    "baseline-non-subject", "closed", "constraints", "early-verdict", "external",
    "fixed", "floating", "homing-loss", "invalid-direction", "invalid-geometry",
    "non-subject-focus", "refused-with-unmaximized", "sticky", "tiling-changed",
    "topology-unreadable", "unknown-output", "unknown-window",
]);
const REJECT_KINDS = new Set([
    "focus-unknown", "send-target-unknown", "send-window-unknown", "send-refused",
    "view-output-unknown", "view-target-unknown", "transfer-in-flight", "direction-invalid",
    "scope-held", "selection-unknown", "migration-refused", "operation-refused",
    "tiling-target-unknown", "state-unsupported", "state-unknown", "fullscreen-not-exitable",
    "stale-render-target",
]);
const SWITCH_OUTCOMES = new Set(["complete", "completed-with-failures"]);
const SWITCH_FOCUS = new Set(["proven", "refused", "unproven"]);
const DIAGNOSTIC_ROWS = new Set(["screen", "window", "native", "attempt", "presentation"]);
const DIAGNOSTIC_KINDS = new Set(["unreadable", "invalid-fact", "conflicting-fact"]);
// Anchored-border hide reasons (v4): no `cloaked` token on this lane.
const BORDER_V4_REASONS = new Set([
    "", "disabled", "no-target", "minimized", "maximized", "fullscreen",
    "host-hidden", "hidden-workspace", "shell", "suspended",
]);

// Shared anchored-border parser: the exact strict v4 border shape used by
// both the presentation decoder and the v2 script formatter (exact 7 keys,
// boolean visible, closed reason set, visible=>reason=="", nullable
// subject/outsets/width/radius/witness shapes). Throws on malformed; the
// formatter catches and fails closed to null. No eligibility or join
// policy: valid descriptors pass unchanged even with null or unjoined

const STATE_PROPERTIES = new Set(["fullscreen", "maximized", "sticky", "above"]);
const DRAG_EDGES = new Set(["left", "right", "top", "bottom", "center"]);

function hasExactKeys(r: Record<string, unknown>, keys: ReadonlyArray<string>): boolean {
    const got = [...Object.keys(r)].sort();
    const want = [...keys].sort();
    return got.length === want.length && got.every((k, i) => k === want[i]);
}


export {
    BORDER_V4_REASONS, DIRECTIONS, DIAGNOSTIC_KINDS, DIAGNOSTIC_ROWS, DRAG_EDGES, FLOAT_OPERATION_OUTCOMES, FOCUS_CAUSES,
    HOLD_OR_EMPTY, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS, MAX_FOCUS_SELECTED, MAX_FOCUS_VIEWS,
    MAX_REPLY_DIAGNOSTICS, MAX_REPLY_NATIVE_CREATIONS, MAX_REPLY_OPERATIONS, MAX_REPLY_OUTPUTS,
    MAX_REPLY_SCOPES, MAX_REPLY_SWITCH_EVENTS, MAX_REPLY_TRANSFERS, MAX_REPLY_WINDOWS,
    MAX_REPLY_WORKSPACES, MAX_ROSTER_STEPS, MAX_STATE_TARGETS_PER_WINDOW, OPERATION_NARROW_CAUSES,
    OPERATION_OUTCOMES, REJECT_KINDS, STATE_PROPERTIES, SWITCH_FOCUS, SWITCH_OUTCOMES,
    hasExactKeys, isCarriedRect, isI32, isRect, optU64orNull, parseAuthorityPair, parseAuthorityScope,
    reqOpaqueId,
};
