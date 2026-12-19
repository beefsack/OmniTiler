// KWin assembly for the shared World v4 report producer: maps the KWin
// observation onto the host-neutral report input and owns only the
// KWin-specific lanes - the logical-pixel scale (exactly 1), the null
// connector (no scripting-surface proof), the capture-only broker raw
// lanes (nativeGesture snapshot, cursorWindow windowAt fact, and the
// native-invalidation witness; the shared encoder derives cursorHit
// from the raw lane), the local
// FrameWitness derivation, and the fenced shown-witness cohort. The
// protocol types, parsers, commands, and canonical encoders live in the
// host-neutral packages under ts/world-client/src; this module never
// re-exports them.

import {
    freezeWorldReportV4InnerJson as freezeSharedWorldReportV4InnerJson,
    type FocusChanges,
    type FrozenWorldReport,
    type WorldCreationAttempt,
    type WorldFocusFeedback,
    type WorldFrameAttempt,
    type WorldMemberAttempt,
    type WorldReportV4IntentRecord,
    type WorldRosterFeedback,
    type WorldStateAttempt,
    type WorldViewAttempt,
} from "../../ts/world-client/src/index";
import { encodeV4Rect } from "../../ts/world-client/src/encode";
import { incrementU64, isCanonicalU64, isOpaqueId } from "../../ts/world-client/src/index";
import { rawNativeGestureJson, type NativeGestureSnapshot } from "./world-gesture";
import type { WorldObservation } from "./world-observe";

// Producer input carrying the KWin observation (attempt lanes ride the
// retained mechanical evidence; see the shared producer for the wire
// rules). rendererInput is never minted.
export interface WorldReportV4Input {
    readonly observation: WorldObservation;
    readonly focusChanges: FocusChanges | null;
    readonly creationAttempts: ReadonlyArray<WorldCreationAttempt>;
    readonly frameAttempts: ReadonlyArray<WorldFrameAttempt>;
    readonly memberAttempts: ReadonlyArray<WorldMemberAttempt>;
    readonly viewAttempts: ReadonlyArray<WorldViewAttempt>;
    readonly stateAttempts: ReadonlyArray<WorldStateAttempt>;
    readonly focusFeedbacks?: ReadonlyArray<WorldFocusFeedback>;
    readonly rosterFeedback?: WorldRosterFeedback;
    readonly intentRecords: ReadonlyArray<WorldReportV4IntentRecord>;
}

// Adapter-local FrameWitness producer: the captured LOCAL invalidation
// watermark (observation.localInvalidWatermark, retained by the entry's
// start/end fence around the actual capture), never the native effect
// counter/sourceSeq/broker obs. Fail-closed null on any reentrant
// invalidation (null watermark), changed generation/foreground/lifetime/
// inventory/readability, unknown/malformed effect coverage, or unknown
// frame. Unknown/mismatch suppresses only witness/paint; the report stays
// alive. Known foreground must join the exact same-capture in-scope live
// window lifetime with its correct fresh frame; mismatched
// presentation.foreground vs focusedGlobal (or a different foregroundRow)
// never mints.
export function deriveLocalFrameWitness(
    observation: WorldObservation,
): { win: string; obs: string; frame: [number, number, number, number]; foreground: string } | null {
    const watermark = observation.localInvalidWatermark ?? null;
    if (typeof watermark !== "string" || !isCanonicalU64(watermark)) {
        return null;
    }
    if (incrementU64(watermark) === null) {
        // Exhausted local watermark: invalidate() holds at u64 max instead
        // of wrapping, so a straddling invalidation at the cap is
        // undetectable by start/end comparison. Fail closed.
        return null;
    }
    if (observation.complete !== true) {
        return null;
    }
    const cover = observation.nativeInvalidWitness ?? null;
    if (
        cover === null || typeof cover !== "object" || Array.isArray(cover) ||
        typeof cover.instance !== "string" || !isOpaqueId(cover.instance) ||
        typeof cover.counter !== "string" || !isCanonicalU64(cover.counter)
    ) {
        return null;
    }
    const foreground = observation.presentation.foreground;
    const focused = observation.focusedGlobal;
    if (typeof foreground !== "string" || foreground === "" || !isOpaqueId(foreground)) {
        return null;
    }
    if (foreground !== focused) {
        return null;
    }
    const row = observation.windowFacts.find((w) => w.win === focused) ?? null;
    if (row === null || row.win !== foreground) {
        return null;
    }
    if (observation.closed.includes(foreground)) {
        return null;
    }
    if (row.minimized) {
        return null;
    }
    if (encodeV4Rect(row.rectV4) === null) {
        return null;
    }
    const live = observation.presentation.frame;
    if (
        live === null || live.x !== row.rectV4.x || live.y !== row.rectV4.y ||
        live.w !== row.rectV4.w || live.h !== row.rectV4.h
    ) {
        return null;
    }
    return {
        win: foreground, obs: watermark,
        frame: [row.rectV4.x, row.rectV4.y, row.rectV4.w, row.rectV4.h],
        foreground,
    };
}

export function buildWorldReportV4InnerJson(input: WorldReportV4Input): string | null {
    return freezeWorldReportV4InnerJson(input)?.encode(input.focusChanges) ?? null;
}

// Encode all native facts now, but bind the interval to the incorporated
// predecessor when this cut reaches the wire. The closure holds only bytes.
export function freezeWorldReportV4InnerJson(
    input: Omit<WorldReportV4Input, "focusChanges">,
): FrozenWorldReport | null {
    const { observation } = input;
    // No cursorHit pre-scan here: the shared encoder derives the
    // normative hit from the raw cursorWindow lane against its own
    // emitted-window set (omit semantics); scope-foreign, unreported,
    // and unreadable hits stay omitted while the raw lane rides verbatim
    // below for the broker to validate and strip.
    const shared: Parameters<typeof freezeSharedWorldReportV4InnerJson>[0] = {
        // KWin reports in logical pixels, so scale is exactly 1 (never a
        // device-pixel ratio). Connector has no scripting-surface proof
        // (the DRM connector name is not scripting-wide connector proof),
        // so it always rides null; names/ordinals are never substituted.
        // The contract primary is the native host-designated output and
        // the active screen is not that proof, so primary is omitted.
        screens: observation.screens.map((s) => ({
            out: s.out, full: s.full, work: s.work, complete: s.complete,
            scale: 1, manufacturer: s.manufacturer, model: s.model, serial: s.serial,
            connector: null,
        })),
        windows: observation.windowFacts,
        closed: observation.closed,
        native: observation.native,
        hostOwned: observation.hostOwned,
        // Positive shown witnesses count only inside the fenced cohort:
        // a string local watermark proves the capture fence held.
        ...(typeof observation.localInvalidWatermark === "string" && observation.shownWindows !== undefined
            ? { shownWindows: observation.shownWindows }
            : {}),
        focusedGlobal: observation.focusedGlobal,
        foregroundKnown: observation.foregroundKnown,
        complete: observation.complete,
        gesture: observation.gesture,
        cursor: observation.cursor,
        // This adapter witnesses no raw pointer-activity generation and
        // never spends a warp: both lanes ride explicit null.
        pointerActivity: null,
        warpSpent: null,
        // Capture-only raw lanes for the broker. The script never mints
        // gesture ingress: the broker folds the raw native snapshot plus
        // the same-capture windowAt fact into core ingress.
        rawLanes: {
            nativeGestureJson: (observation.nativeGesture ?? null) === null
                ? "null"
                : rawNativeGestureJson(observation.nativeGesture as NativeGestureSnapshot),
            cursorWindow: observation.cursorWindow ?? null,
            nativeInvalidWitness: observation.nativeInvalidWitness ?? null,
        },
        actionForeground: observation.actionForeground,
        actionCached: observation.actionCached,
        actionOutputs: observation.actionOutputs,
        presentation: {
            foreground: observation.presentation.foreground,
            moveWindow: observation.presentation.moveWindow,
            hiddenWorkspace: observation.presentation.hiddenWorkspace,
            chordHeld: observation.presentation.chordHeld,
            pagerOrder: observation.presentation.pagerOrder,
            pagerFrames: observation.presentation.pagerFrames,
        },
        witness: deriveLocalFrameWitness(observation),
        creationAttempts: input.creationAttempts,
        frameAttempts: input.frameAttempts,
        memberAttempts: input.memberAttempts,
        viewAttempts: input.viewAttempts,
        stateAttempts: input.stateAttempts,
        ...(input.focusFeedbacks === undefined ? {} : { focusFeedbacks: input.focusFeedbacks }),
        ...(input.rosterFeedback === undefined ? {} : { rosterFeedback: input.rosterFeedback }),
        intentRecords: input.intentRecords,
    };
    return freezeSharedWorldReportV4InnerJson(shared);
}
