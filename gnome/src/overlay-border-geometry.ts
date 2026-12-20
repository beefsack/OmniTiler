// Border geometry for the native overlay renderer: reading the
// source WindowActor transform/allocation and placing the border
// actor from the Meta frame rect plus core outsets. Pure reads and
// actor setters only: no Shell state, no module state, and no
// signal or stacking ownership. overlays.ts keeps the frame reads,
// anchoring, pinning/proving, show/hide and fence order, and calls
// applyBorderGeometry as one placement step. Unknown non-unit
// transforms fail closed (drop paint) exactly as before.

import type { NativeOverlayActorLike, NativeRectLike, NativeWindowActorLike } from "./overlays";

interface SourceTransform {
    readonly tx: number;
    readonly ty: number;
    readonly sx: number;
    readonly sy: number;
    readonly pivotNx: number;
    readonly pivotNy: number;
    readonly pivotKnown: boolean;
}

interface ActorAllocation {
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
}

export function finiteNumber(value: unknown): number | null {
    return typeof value === "number" && Number.isFinite(value) ? value : null;
}

export function validRectTuple(value: unknown): value is readonly [number, number, number, number] {
    if (!Array.isArray(value) || value.length !== 4) {
        return false;
    }
    return value.every((entry) => finiteNumber(entry) !== null);
}

function pairOf(value: unknown): readonly [number, number] | null {
    if (!Array.isArray(value) || value.length < 2) {
        return null;
    }
    const first = finiteNumber(value[0]);
    const second = finiteNumber(value[1]);
    if (first === null || second === null) {
        return null;
    }
    return [first, second];
}

function propPair(
    actor: NativeWindowActorLike,
    xName: "translation_x" | "scale_x" | "pivot_point_x",
    yName: "translation_y" | "scale_y" | "pivot_point_y",
): readonly [number, number] | null {
    // A throwing property read proves nothing; it must not escape
    // into the frame path.
    let x: number | null;
    let y: number | null;
    try {
        x = finiteNumber(actor[xName]);
        y = finiteNumber(actor[yName]);
    } catch (error) {
        void error;
        return null;
    }
    if (x === null || y === null) {
        return null;
    }
    return [x, y];
}

function readSourceTransform(actor: NativeWindowActorLike): SourceTransform | null {
    // Per component: a present getter that throws or yields a
    // nonfinite/invalid pair fails closed unless valid native
    // properties prove that component. The frame-only identity
    // fallback applies only when no usable surface for the
    // component exists (getter absent and no valid properties).
    // A valid getter result short-circuits the property reads, so
    // the idle/frame hot path gains no reads on success.
    let translationGetterPresent = false;
    let translation: readonly [number, number] | null = null;
    if (typeof actor.get_translation === "function") {
        translationGetterPresent = true;
        try {
            translation = pairOf(actor.get_translation());
        } catch (error) {
            void error;
            translation = null;
        }
    }
    if (translation === null) {
        translation = propPair(actor, "translation_x", "translation_y");
        if (translation === null) {
            if (translationGetterPresent) {
                return null;
            }
            translation = [0, 0];
        }
    }
    let scaleGetterPresent = false;
    let scale: readonly [number, number] | null = null;
    if (typeof actor.get_scale === "function") {
        scaleGetterPresent = true;
        try {
            scale = pairOf(actor.get_scale());
        } catch (error) {
            void error;
            scale = null;
        }
    }
    if (scale === null) {
        scale = propPair(actor, "scale_x", "scale_y");
        if (scale === null) {
            if (scaleGetterPresent) {
                return null;
            }
            scale = [1, 1];
        }
    }
    if (scale[0] <= 0 || scale[1] <= 0) {
        return null;
    }
    let pivotGetterPresent = false;
    let pivot: readonly [number, number] | null = null;
    if (typeof actor.get_pivot_point === "function") {
        pivotGetterPresent = true;
        try {
            pivot = pairOf(actor.get_pivot_point());
        } catch (error) {
            void error;
            pivot = null;
        }
    }
    if (pivot === null) {
        try {
            if (actor.pivot_point !== undefined) {
                const raw: unknown = actor.pivot_point;
                if (Array.isArray(raw)) {
                    pivot = pairOf(raw);
                } else if (raw !== null && typeof raw === "object" && "x" in raw && "y" in raw) {
                    const px = finiteNumber(raw.x);
                    const py = finiteNumber(raw.y);
                    pivot = px !== null && py !== null ? [px, py] : null;
                }
            }
        } catch (error) {
            void error;
            pivot = null;
        }
    }
    if (pivot === null) {
        pivot = propPair(actor, "pivot_point_x", "pivot_point_y");
    }
    const pivotKnown = pivot !== null;
    if (pivot === null) {
        if (pivotGetterPresent) {
            return null;
        }
        pivot = [0, 0];
    }
    return {
        tx: translation[0],
        ty: translation[1],
        sx: scale[0],
        sy: scale[1],
        pivotNx: pivot[0],
        pivotNy: pivot[1],
        pivotKnown,
    };
}

function readActorAllocation(actor: NativeWindowActorLike): ActorAllocation | null {
    if (typeof actor.get_position !== "function" || typeof actor.get_size !== "function") {
        return null;
    }
    let position: readonly [number, number] | null;
    let size: readonly [number, number] | null;
    try {
        position = pairOf(actor.get_position());
        size = pairOf(actor.get_size());
    } catch (error) {
        void error;
        return null;
    }
    if (position === null || size === null || size[0] <= 0 || size[1] <= 0) {
        return null;
    }
    return { x: position[0], y: position[1], width: size[0], height: size[1] };
}

export function applyBorderGeometry(
    actor: NativeOverlayActorLike,
    frame: NativeRectLike,
    outsets: readonly [number, number, number, number],
    sourceActor: NativeWindowActorLike,
): boolean {
    const [outL, outT, outR, outB] = outsets;
    const width = frame.width + outL + outR;
    const height = frame.height + outT + outB;
    if (width <= 0 || height <= 0) {
        return false;
    }
    try {
        actor.set_position(frame.x - outL, frame.y - outT);
        actor.set_size(width, height);
    } catch (error) {
        void error;
        return false;
    }
    const transform = readSourceTransform(sourceActor);
    if (transform === null) {
        return false;
    }
    let borderTx = transform.tx;
    let borderTy = transform.ty;
    if (transform.sx !== 1 || transform.sy !== 1) {
        // Same-parent affine with border pivot held at zero (its
        // origin): T_border = T_source + (1 - S) * (P_parent - B),
        // per axis, P_parent from allocation x normalized pivot.
        // Unknown origin under non-unit scale drops paint.
        if (!transform.pivotKnown) {
            return false;
        }
        const allocation = readActorAllocation(sourceActor);
        if (allocation === null) {
            return false;
        }
        const pivotParentX = allocation.x + transform.pivotNx * allocation.width;
        const pivotParentY = allocation.y + transform.pivotNy * allocation.height;
        borderTx = transform.tx + (1 - transform.sx) * (pivotParentX - (frame.x - outL));
        borderTy = transform.ty + (1 - transform.sy) * (pivotParentY - (frame.y - outT));
    }
    try {
        actor.set_pivot_point?.(0, 0);
        actor.set_scale?.(transform.sx, transform.sy);
        actor.set_translation?.(borderTx, borderTy, 0);
    } catch (error) {
        void error;
        return false;
    }
    return true;
}
