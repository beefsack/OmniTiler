import { isCanonicalU64, isOpaqueId } from "./seq";
import { STATE_PROPERTIES, hasExactKeys } from "./parse-util";
import {
    encodeV4Bool, encodeV4Int, encodeV4NullableBool, encodeV4NullableId, encodeV4RectTuple, encodeV4String,
} from "./encode";
import type {
    WorldArrivalBracket, WorldCreationAttempt, WorldFocusFeedback, WorldFrameAttempt, WorldMemberAttempt,
    WorldMemberRef, WorldStateAttempt, WorldViewAttempt, WorldViewRef, WorldVisibilitySample,
} from "./types";

export { encodeV4CreationAttempt };
const FRAME_SETTERS = new Set(["accepted", "refused", "threw"]);
const FOCUS_CALLED_REASONS = new Set([
    "", "identity-stale", "scope-held", "unreadable", "unsupported",
    "preimage-unavailable", "foreground-changed", "fullscreen", "game",
    "show-blocked", "focus-unproven", "superseded", "native-refused",
]);
const FOCUS_NO_CALL_REASONS = new Set([
    "focus-no-reason", "focus-identity-stale", "focus-scope-held",
    "focus-unreadable", "focus-unsupported", "focus-preimage-unavailable",
    "focus-foreground-changed", "focus-fullscreen", "focus-game",
    "focus-show-blocked", "focus-foreground-unproven", "focus-superseded",
    "focus-native-refused",
]);

function encodeV4CalledDisposition(d: unknown): string | null {
    if (typeof d !== "object" || d === null || Array.isArray(d)) {
        return null;
    }
    const o = d as Record<string, unknown>;
    if (!hasExactKeys(o, ["kind", "setter"]) || o["kind"] !== "called") {
        return null;
    }
    const setter = o["setter"];
    if (typeof setter !== "string" || !FRAME_SETTERS.has(setter)) {
        return null;
    }
    return `{"kind":"called","setter":${encodeV4String(setter)}}`;
}

function encodeV4MemberDisposition(d: unknown): string | null {
    if (typeof d !== "object" || d === null || Array.isArray(d)) {
        return null;
    }
    const o = d as Record<string, unknown>;
    if (o["kind"] === "called") {
        return encodeV4CalledDisposition(o);
    }
    if (o["kind"] === "already-at-target" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"already-at-target"}`;
    }
    if (o["kind"] === "refused-before-call" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"refused-before-call"}`;
    }
    return null;
}

function encodeV4FramePurpose(p: unknown): string | null {
    if (typeof p !== "object" || p === null || Array.isArray(p)) {
        return null;
    }
    const o = p as Record<string, unknown>;
    if (o["kind"] === "layout" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"layout"}`;
    }
    if (o["kind"] === "float-placement" && hasExactKeys(o, ["kind", "op", "pre"])) {
        const op = o["op"];
        if (typeof op !== "string" || !isOpaqueId(op)) {
            return null;
        }
        const pre = encodeV4RectTuple(o["pre"] as [number, number, number, number] | null);
        if (pre === null) {
            return null;
        }
        return `{"kind":"float-placement","op":${encodeV4String(op)},"pre":${pre}}`;
    }
    return null;
}

// Canonical v4 visibility-sample writer: the broker-owned observation
// watermark plus nullable lifetime/visibility/minimized/hostHidden facts
// in canonical key order. Any malformed shape fails the row closed.
function encodeV4VisibilitySample(s: WorldVisibilitySample): string | null {
    if (typeof s !== "object" || s === null || Array.isArray(s)) {
        return null;
    }
    if (typeof s.obs !== "string" || !isCanonicalU64(s.obs)) {
        return null;
    }
    const optBool = (v: unknown): string | null => {
        if (v === null) {
            return "null";
        }
        return typeof v === "boolean" ? encodeV4NullableBool(v) : null;
    };
    const lifetimeMatched = optBool(s.lifetimeMatched);
    const visible = optBool(s.visible);
    const suppressionOwned = optBool(s.suppressionOwned);
    const minimized = optBool(s.minimized);
    const hostHidden = optBool(s.hostHidden);
    if (lifetimeMatched === null || visible === null || suppressionOwned === null || minimized === null || hostHidden === null) {
        return null;
    }
    return `{"obs":${encodeV4String(s.obs)},"lifetimeMatched":${lifetimeMatched},` +
        `"visibility":{"visible":${visible},"suppressionOwned":${suppressionOwned}},` +
        `"minimized":${minimized},"hostHidden":${hostHidden}}`;
}

// Canonical v4 arrival-bracket writer. The native arm (KDE host-owned)
// rides the home in the native workspace namespace, or null when
// unreadable; the output arm (hostOwned:false hosts) rides the observed
// output, or null when unreadable. Arm and payload contradictions fail
// closed. The frame rides the live rect tuple, or null when unreadable.
function encodeV4ArrivalBracket(b: WorldArrivalBracket): string | null {
    if (typeof b !== "object" || b === null || Array.isArray(b)) {
        return null;
    }
    if (!isOpaqueId(b.win) || typeof b.obs !== "string" || !isCanonicalU64(b.obs)) {
        return null;
    }
    const before = encodeV4VisibilitySample(b.before);
    const after = encodeV4VisibilitySample(b.after);
    if (before === null || after === null) {
        return null;
    }
    if (b.kind !== undefined && b.kind !== "native" && b.kind !== "output") {
        return null;
    }
    const hasOut = Object.prototype.hasOwnProperty.call(b, "out");
    if (hasOut && b.kind !== "output") {
        return null;
    }
    let location: string | null = null;
    if (b.kind === "output") {
        if (b.home !== null) {
            return null;
        }
        if (b.out === null) {
            location = `"kind":"output","out":null`;
        } else if (typeof b.out === "string" && isOpaqueId(b.out)) {
            location = `"kind":"output","out":${encodeV4String(b.out)}`;
        } else {
            return null;
        }
    } else if (b.home === null) {
        location = `"kind":"native","home":null`;
    } else if (typeof b.home === "object" && isOpaqueId(b.home.out) && isOpaqueId(b.home.ws)) {
        location = `"kind":"native","home":{"kind":"native","out":${encodeV4String(b.home.out)},"ws":${encodeV4String(b.home.ws)}}`;
    } else {
        return null;
    }
    const frame = encodeV4RectTuple(b.frame);
    if (frame === null) {
        return null;
    }
    return `{"win":${encodeV4String(b.win)},"obs":${encodeV4String(b.obs)},` +
        `"before":${before},${location},` +
        `"frame":${frame},"after":${after}}`;
}

// Canonical v4 focus-feedback writer: the exact required keys in
// canonical order. Any malformed shape fails the whole report closed.
export function encodeV4FocusFeedback(f: WorldFocusFeedback): string | null {
    if (typeof f !== "object" || f === null || Array.isArray(f)) {
        return null;
    }
    const o = f as Record<string, unknown>;
    if (!isOpaqueId(f.id) || (f.target !== null && !isOpaqueId(f.target))) {
        return null;
    }
    if (typeof f.rev !== "string" || !isCanonicalU64(f.rev)) {
        return null;
    }
    if (typeof f.disposition !== "object" || f.disposition === null || Array.isArray(f.disposition)) {
        return null;
    }
    const dispObj = f.disposition as Record<string, unknown>;
    let dispFragment: string;
    if (dispObj["kind"] === "called") {
        if (!hasExactKeys(o, [
            "id", "target", "rev", "disposition", "reason",
            "pre", "post", "foregroundProven", "arrival", "attemptMs",
        ])) {
            return null;
        }
        const disp = encodeV4CalledDisposition(dispObj);
        const reason = o["reason"];
        if (disp === null || typeof reason !== "string" || !FOCUS_CALLED_REASONS.has(reason)) {
            return null;
        }
        dispFragment = `"disposition":${disp},"reason":${encodeV4String(reason)}`;
    } else if (dispObj["kind"] === "not-called") {
        if (!hasExactKeys(o, [
            "id", "target", "rev", "disposition",
            "pre", "post", "foregroundProven", "arrival", "attemptMs",
        ])) {
            return null;
        }
        if (!hasExactKeys(dispObj, ["kind", "reason"])) {
            return null;
        }
        const reason = dispObj["reason"];
        if (typeof reason !== "string" || !FOCUS_NO_CALL_REASONS.has(reason)) {
            return null;
        }
        dispFragment = `"disposition":{"kind":"not-called","reason":${encodeV4String(reason)}}`;
    } else {
        return null;
    }
    const pre = encodeV4NullableId(f.pre);
    const post = encodeV4NullableId(f.post);
    if (pre === null || post === null || typeof f.foregroundProven !== "boolean") {
        return null;
    }
    if (!Array.isArray(f.arrival)) {
        return null;
    }
    const brackets: string[] = [];
    for (const b of f.arrival) {
        const bytes = encodeV4ArrivalBracket(b as WorldArrivalBracket);
        if (bytes === null) {
            return null;
        }
        brackets.push(bytes);
    }
    if (typeof f.attemptMs !== "string" || !isCanonicalU64(f.attemptMs)) {
        return null;
    }
    const target = f.target === null ? "null" : encodeV4String(f.target);
    return `{"id":${encodeV4String(f.id)},"target":${target},` +
        `"rev":${encodeV4String(f.rev)},${dispFragment},"pre":${pre},"post":${post},` +
        `"foregroundProven":${encodeV4Bool(f.foregroundProven)},` +
        `"arrival":[${brackets.join(",")}],"attemptMs":${encodeV4String(f.attemptMs)}}`;
}

// Retained mechanical attempt lanes ride verbatim in canonical key order.
// Member/view rows carry approved v4 WorkspaceRefs; a row that cannot be
// spelled canonically fails the whole report closed.
export function encodeV4FrameAttempt(a: WorldFrameAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "win", "target", "disposition", "readback", "dpiBefore", "dpiAfter", "attemptId", "attemptMs", "purpose",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.win)) {
        return null;
    }
    const target = encodeV4RectTuple(a.target);
    const disposition = encodeV4CalledDisposition(a.disposition);
    const readback = encodeV4RectTuple(a.readback);
    const purpose = encodeV4FramePurpose(a.purpose);
    if (target === null || disposition === null || readback === null || purpose === null) {
        return null;
    }
    const dpiBefore = a.dpiBefore === null ? "null" : encodeV4Int(a.dpiBefore);
    const dpiAfter = a.dpiAfter === null ? "null" : encodeV4Int(a.dpiAfter);
    if (dpiBefore === null || dpiAfter === null) {
        return null;
    }
    if (typeof a.attemptId !== "string" || !isCanonicalU64(a.attemptId)) {
        return null;
    }
    const attemptMs = a.attemptMs === null
        ? "null"
        : (typeof a.attemptMs === "string" && isCanonicalU64(a.attemptMs))
            ? encodeV4String(a.attemptMs)
            : null;
    if (attemptMs === null) {
        return null;
    }
    return `{"kind":"frame","win":${encodeV4String(a.win)},"target":${target},` +
        `"disposition":${disposition},"readback":${readback},` +
        `"dpiBefore":${dpiBefore},"dpiAfter":${dpiAfter},` +
        `"attemptId":${encodeV4String(a.attemptId)},"attemptMs":${attemptMs},"purpose":${purpose}}`;
}

// Canonical v4 member/view evidence writer: one WorkspaceRef object per
// non-null ref in canonical key order (`kind`, `out`, `ws`), or null
// for unreadable. Member refs carry either approved namespace;
// view refs are native-only (a logical view ref has no wire spelling
// and fails closed). Malformed ids fail the whole row closed.
function encodeV4WorkspaceRef(value: WorldMemberRef, nativeOnly: boolean): string | null {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const kind = (value as { kind: unknown }).kind;
    if (kind !== "logical" && kind !== "native") {
        return null;
    }
    if (kind === "logical" && nativeOnly) {
        return null;
    }
    const out = (value as { out: unknown }).out;
    const ws = (value as { ws: unknown }).ws;
    if (!isOpaqueId(out) || !isOpaqueId(ws)) {
        return null;
    }
    return `{"kind":${encodeV4String(kind)},"out":${encodeV4String(out)},"ws":${encodeV4String(ws)}}`;
}

export function encodeV4MemberAttempt(a: WorldMemberAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "op", "win", "out", "ws", "disposition", "pre", "post", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.op) || !isOpaqueId(a.win) || !isOpaqueId(a.out) || !isOpaqueId(a.ws)) {
        return null;
    }
    const disposition = encodeV4MemberDisposition(a.disposition);
    const pre = a.pre === null ? "null" : encodeV4WorkspaceRef(a.pre, false);
    const post = a.post === null ? "null" : encodeV4WorkspaceRef(a.post, false);
    if (disposition === null || pre === null || post === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"member","op":${encodeV4String(a.op)},"win":${encodeV4String(a.win)},` +
        `"out":${encodeV4String(a.out)},"ws":${encodeV4String(a.ws)},` +
        `"disposition":${disposition},"pre":${pre},"post":${post},` +
        `"attemptMs":${encodeV4String(a.attemptMs)}}`;
}

export function encodeV4ViewAttempt(a: WorldViewAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "op", "out", "ws", "disposition", "pre", "post", "base", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.op) || !isOpaqueId(a.out) || !isOpaqueId(a.ws)) {
        return null;
    }
    const disposition = encodeV4CalledDisposition(a.disposition);
    const ref = (v: WorldViewRef | null): string | null =>
        (v === null ? "null" : encodeV4WorkspaceRef(v, true));
    const pre = ref(a.pre);
    const post = ref(a.post);
    const base = ref(a.base);
    if (disposition === null || pre === null || post === null || base === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"view","op":${encodeV4String(a.op)},"out":${encodeV4String(a.out)},` +
        `"ws":${encodeV4String(a.ws)},"disposition":${disposition},` +
        `"pre":${pre},"post":${post},"base":${base},` +
        `"attemptMs":${encodeV4String(a.attemptMs)},"postMember":null}`;
}

// Canonical v4 native-state attempt writer: the exact required keys in
// canonical order. Any malformed shape fails the whole report closed:
// bad window id, unknown property, non-boolean target, bad rev,
// unknown disposition, non-boolean-or-null pre/post, or a non-canonical
// stamp. `target` is never nullable; `pre`/`post` ride null only when
// unreadable.
export function encodeV4StateAttempt(a: WorldStateAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "win", "property", "target", "rev", "disposition", "pre", "post", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.win)) {
        return null;
    }
    if (typeof a.property !== "string" || !STATE_PROPERTIES.has(a.property)) {
        return null;
    }
    if (typeof a.target !== "boolean") {
        return null;
    }
    if (typeof a.rev !== "string" || !isCanonicalU64(a.rev)) {
        return null;
    }
    const disposition = encodeV4CalledDisposition(a.disposition);
    if (disposition === null) {
        return null;
    }
    const flag = (v: unknown): string | null =>
        (v === null ? "null" : (typeof v === "boolean" ? encodeV4Bool(v) : null));
    const pre = flag(a.pre);
    const post = flag(a.post);
    if (pre === null || post === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"state","win":${encodeV4String(a.win)},"property":${encodeV4String(a.property)},` +
        `"target":${encodeV4Bool(a.target)},"rev":${encodeV4String(a.rev)},` +
        `"disposition":${disposition},"pre":${pre},"post":${post},` +
        `"attemptMs":${encodeV4String(a.attemptMs)}}`;
}

function encodeV4CreationAttempt(a: WorldCreationAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "op", "ws", "out", "setter", "before", "after", "created", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.op) || !isOpaqueId(a.ws) || !isOpaqueId(a.out)) {
        return null;
    }
    if (typeof a.setter !== "string" || !FRAME_SETTERS.has(a.setter)) {
        return null;
    }
    if (!Array.isArray(a.before) || !Array.isArray(a.after)) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    const before: string[] = [];
    for (const id of a.before) {
        if (!isOpaqueId(id)) {
            return null;
        }
        before.push(encodeV4String(id));
    }
    const after: string[] = [];
    for (const id of a.after) {
        if (!isOpaqueId(id)) {
            return null;
        }
        after.push(encodeV4String(id));
    }
    const created = a.created === null ? "null" : encodeV4NullableId(a.created);
    if (created === null) {
        return null;
    }
    return `{"op":${encodeV4String(a.op)},"ws":${encodeV4String(a.ws)},` +
        `"out":${encodeV4String(a.out)},"setter":${encodeV4String(a.setter)},` +
        `"before":[${before.join(",")}],"after":[${after.join(",")}],` +
        `"created":${created},"attemptMs":${encodeV4String(a.attemptMs)}}`;
}
