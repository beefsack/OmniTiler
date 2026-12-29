import { buildWorldReportV4InnerJson } from "../../ts/world-client/src/index";
import type {
    WorldCreationAttempt,
    WorldFocusFeedback,
    WorldFrameAttempt,
    WorldGestureIngress,
    WorldMemberAttempt,
    WorldReportV4Input,
    WorldStateAttempt,
    WorldViewAttempt,
    WorldWindowFact,
} from "../../ts/world-client/src/index";
import type { ObservedWindowFact, ObserveSnapshot } from "./observe";
import type { BuildReportPresentationMaterial } from "./presentation";

export interface RetainedAttempts {
    frames: WorldFrameAttempt[];
    members: WorldMemberAttempt[];
    views: WorldViewAttempt[];
    states: WorldStateAttempt[];
    creations: WorldCreationAttempt[];
    focus: WorldFocusFeedback[];
}

function windowFactOf(
    row: ObservedWindowFact,
    ownedMode: boolean,
    suppressionAvailable: boolean,
): WorldWindowFact {
    return {
        win: row.win,
        out: row.out,
        rectV4: { x: row.rect.x, y: row.rect.y, w: row.rect.w, h: row.rect.h },
        hintsV4: { minW: row.hints.minW, minH: row.hints.minH, maxW: row.hints.maxW, maxH: row.hints.maxH },
        nativeWsV4: row.nativeWs,
        resizable: row.resizable,
        above: row.above,
        below: row.below,
        fullScreenable: row.fullScreenable,
        minimized: row.minimized,
        // Mutter's effective hide includes minimization; report that
        // through minimized, not as an independent host hide. Native
        // home and owned suppression still ride separately, and live
        // apply still reads is_hidden().
        hidden: row.minimized && row.suppressedByUs !== true ? false : row.hidden,
        fullScreen: row.fullScreen,
        maximizeMode: row.maximizeFlags,
        onAllDesktops: row.alwaysOnAllWorkspaces,
        managed: true,
        wantsInput: row.wantsInput,
        transient: row.transient,
        modal: row.modal,
        transientFor: row.transientFor,
        role: null,
        appId: row.appId,
        processId: null,
        class: row.appId,
        title: row.title,
        windowType: row.windowType,
        // Native mode never seeds (byte-identical null); owned
        // mode rides the live observe read (switching outputs,
        // non-sticky only - see observe.ts). Core decides adoption.
        homeSeed: ownedMode ? (row.homeSeed ?? null) : null,
        ...(ownedMode ? {
            suppressionAvailable,
            suppressionOwned: row.suppressedByUs === true,
        } : {}),
    };
}

// The host-designated primary output rides only when the display's
// raw primary index is a valid safe integer that joins a reported
// output row by its proved monitorIndex. No fallback to zero: an
// unjoined primary is omitted, never guessed.
export function primaryOutputId(
    outputs: ReadonlyArray<{ readonly out: string; readonly monitorIndex: number | null }>,
    primaryIndex: unknown,
): string | undefined {
    if (!Number.isSafeInteger(primaryIndex) || (primaryIndex as number) < 0) {
        return undefined;
    }
    return outputs.find((row) => row.monitorIndex === primaryIndex)?.out;
}

export interface BuildReportExtras {
    // Normalized gesture ingress row for this capture (the tracker
    // FIFO head, admitted by the caller only on a ready reply), or
    // absent for an observation-only report.
    readonly gestureIngress?: WorldGestureIngress;
    // Gesture barrier: true while a started/updated grab row rides.
    readonly gestureBarrier?: boolean;
    readonly cursor?: { readonly x: number; readonly y: number } | null;
    readonly cursorHit?: string | null;
    // M3 presentation ingress material derived this capture by the
    // presentation adapter. Absent rides the legacy snapshot-only
    // defaults below (direct producer callers, offline fixtures).
    readonly presentation?: BuildReportPresentationMaterial;
    // Tiler-owned mode (stage 4): hostOwned false, no native rows,
    // suppression facts and seeds ride, intent records come from
    // the store. Absent/false keeps the native report byte-identical.
    readonly ownedMode?: boolean;
    readonly suppressionAvailable?: boolean;
    readonly intentRecords?: ReadonlyArray<{ readonly win: string; readonly data: string }>;
}

export function buildReport(
    snapshot: ObserveSnapshot,
    closed: readonly string[],
    retained: RetainedAttempts,
    primaryIndex: unknown,
    extras?: BuildReportExtras,
): string | null {
    if (snapshot.outputs.length === 0) {
        return null;
    }
    const primary = primaryOutputId(snapshot.outputs, primaryIndex);
    // Only a lone valid row could trigger core's undesignated primary
    // fallback. Never let it promote an unproved secondary; a held row
    // disables that fallback and can still carry commands.
    if (snapshot.primaryOnly && primary === undefined
        && snapshot.outputs.length === 1 && snapshot.outputs[0]?.scale !== null) {
        return null;
    }
    // Keep identified held rows and their window/native facts. The
    // wire requires paired rectangles even for an incomplete screen.
    const screens = [];
    for (const row of snapshot.outputs) {
        const bothRects = row.full !== null && row.work !== null;
        screens.push({
            out: row.out,
            full: bothRects ? row.full : null,
            work: bothRects ? row.work : null,
            complete: bothRects && row.scale !== null,
            scale: row.scale,
            manufacturer: row.manufacturer,
            model: row.model,
            serial: row.serial,
            connector: row.connector,
        });
    }
    const ownedMode = extras?.ownedMode === true;
    const windows = snapshot.windows.map((row) => windowFactOf(row, ownedMode, extras?.suppressionAvailable === true));
    // Shown witness cohort (owned only): live evidence per row -
    // not minimized, not hidden (the raw is_hidden read), and not
    // in the suppression ledger. Native mode passes no cohort, as
    // before, so its visible bytes are unchanged.
    const shownWindows = ownedMode
        ? new Set(snapshot.windows
            .filter((w) => !w.minimized && !w.hidden && w.suppressedByUs !== true)
            .map((w) => w.win))
        : undefined;
    const focused = snapshot.focusedGlobal;
    // The foreground leg is an OutputId, never the focused window id:
    // ride the focused window's observed output from this capture, or
    // null when focus is empty, unknown, or outside the capture.
    const actionForeground = snapshot.foregroundKnown && focused !== ""
        ? snapshot.windows.find((w) => w.win === focused)?.out ?? null
        : null;
    const input: WorldReportV4Input = {
        screens,
        windows,
        closed: [...closed],
        native: ownedMode ? [] : snapshot.native.map((n) => ({
            out: n.out,
            order: n.order,
            current: n.current,
            occupancy: n.occupancy,
        })),
        hostOwned: !ownedMode,
        ...(shownWindows !== undefined ? { shownWindows } : {}),
        focusedGlobal: focused,
        foregroundKnown: snapshot.foregroundKnown,
        complete: snapshot.complete,
        gesture: extras?.gestureBarrier === true,
        cursor: extras?.cursor ?? null,
        ...(extras?.gestureIngress !== undefined ? { gestureIngress: extras.gestureIngress } : {}),
        actionForeground,
        actionCached: null,
        actionOutputs: snapshot.outputs.map((r) => r.out),
        presentation: extras?.presentation !== undefined ? extras.presentation.fact : {
            foreground: focused,
            moveWindow: "",
            hiddenWorkspace: focused !== "",
            chordHeld: false,
            // Inventory order does not prove stacking or paintable frames.
            pagerOrder: [],
            pagerFrames: [],
        },
        witness: extras?.presentation?.witness ?? null,
        creationAttempts: retained.creations,
        frameAttempts: retained.frames,
        memberAttempts: retained.members,
        viewAttempts: retained.views,
        stateAttempts: retained.states,
        focusFeedbacks: retained.focus,
        intentRecords: ownedMode ? [...(extras?.intentRecords ?? [])] : [],
        focusChanges: null,
        cursorHit: extras?.cursorHit ?? null,
        ...(primary !== undefined ? { primary } : {}),
    };
    return buildWorldReportV4InnerJson(input);
}
