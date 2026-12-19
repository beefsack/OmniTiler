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

function windowFactOf(row: ObservedWindowFact): WorldWindowFact {
    return {
        win: row.win,
        out: row.out,
        rectV4: { x: row.rect.x, y: row.rect.y, w: row.rect.w, h: row.rect.h },
        hintsV4: { minW: row.hints.minW, minH: row.hints.minH, maxW: row.hints.maxW, maxH: row.hints.maxH },
        nativeWsV4: row.nativeWs,
        resizable: row.resizable,
        above: row.above,
        below: row.below,
        fullScreenable: null,
        minimized: row.minimized,
        hidden: row.hidden,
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
}

export function buildReport(
    snapshot: ObserveSnapshot,
    closed: readonly string[],
    retained: RetainedAttempts,
    primaryIndex: unknown,
    extras?: BuildReportExtras,
): string | null {
    // M2 primary-authority guard (M1 note 5, widened): under the
    // primary-only selector, a report that cannot designate the
    // host primary AND rides fewer than two encodable screens
    // refuses, whatever the reason the index is unproved (held row,
    // throwing/unknown get_primary_monitor): with exactly one valid
    // screen core's lone-valid fallback would promote a secondary
    // to primary authority while the adapter gates fail closed.
    // Two valid screens are safe undesignated (authority resolves
    // None, every output static). The guard scopes to primary-only
    // reports: all-outputs authority does not hinge on designation.
    // Zero encodable screens refuse in every mode: an empty report
    // would only churn staged rings for no telemetry.
    const encodableScreens = snapshot.outputs.filter((r) => r.scale !== null).length;
    if (encodableScreens === 0) {
        return null;
    }
    if (snapshot.primaryOnly
        && primaryOutputId(snapshot.outputs, primaryIndex) === undefined
        && encodableScreens < 2) {
        return null;
    }
    // Screens ride the fresh snapshot rows only: geometry/scale are
    // measured this capture, never carried over from an older config.
    // A null scale fails closed (the screen fact requires a number).
    const screens = [];
    for (const row of snapshot.outputs) {
        if (row.scale === null) {
            return null;
        }
        screens.push({
            out: row.out,
            full: row.full,
            work: row.work,
            complete: row.full !== null && row.work !== null,
            scale: row.scale,
            manufacturer: row.manufacturer,
            model: row.model,
            serial: row.serial,
            connector: row.connector,
        });
    }
    const windows = snapshot.windows.map(windowFactOf);
    const focused = snapshot.focusedGlobal;
    const primary = primaryOutputId(snapshot.outputs, primaryIndex);
    const input: WorldReportV4Input = {
        screens,
        windows,
        closed: [...closed],
        native: snapshot.native.map((n) => ({
            out: n.out,
            order: n.order,
            current: n.current,
            occupancy: n.occupancy,
        })),
        hostOwned: true,
        focusedGlobal: focused,
        foregroundKnown: snapshot.foregroundKnown,
        complete: snapshot.complete,
        gesture: extras?.gestureBarrier === true,
        cursor: extras?.cursor ?? null,
        ...(extras?.gestureIngress !== undefined ? { gestureIngress: extras.gestureIngress } : {}),
        actionForeground: focused === "" ? null : focused,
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
        intentRecords: [],
        focusChanges: null,
        cursorHit: extras?.cursorHit ?? null,
        ...(primary !== undefined ? { primary } : {}),
    };
    return buildWorldReportV4InnerJson(input);
}
