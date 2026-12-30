// Latest-state actuation of a core WorldReply: mechanical execution only.
// Every setter is fenced by liveness, scope, authority, outcome, and
// fresh pre-call rechecks. Native workspace writes (M2): member
// transfers call move/change-workspace only when the target workspace
// object and monitor are roster-proved; under workspaces-only-on-primary
// they lead with move_to_monitor and call change_workspace only on a
// fresh proved-primary sticky === false read (it unconditionally
// unsticks otherwise), never on a static secondary target, settling
// already-at-target or refused-before-call on an exact live read
// otherwise; view changes
// activate only on the authoritative output (in primary-only mode the
// proved primary, never a static secondary) and otherwise hold
// silently. Frame/state wire rows exist only for actual calls (no
// fabricated no-call evidence); vetoes hold silently there. A spent
// state write voids that window's frame permission for this reply --
// the next capture re-permits from fresh facts. Overview visibility
// defers every write and requests a fresh capture instead of polling.

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import {
    isCanonicalU64,
    type FrameSetter,
    type WorldMemberRef,
    type WorldReply,
} from "../../ts/world-client/src/index";
import { carriedRectTuple, compatChangeWindowWorkspace, compatMaximize, compatMoveWindowToMonitor, compatUnmaximize, isNativeWaylandClient, readFrameRect, readRawHidden } from "./compat";
import { silentLogger, type OmnitilerLogger } from "./log";
import { windowLivenessOk, type ObservedWindowFact } from "./observe";
import { applyFollowAndStandaloneViews, spendFocusRequest, type SelectionLaneContext } from "./selection-lane";

import type { ApplyHost, ApplyOutcome } from "./apply-lane-types";

export type { ApplyHost, ApplyOutcome, DeferredCreationAttempt } from "./apply-lane-types";

function setterOf(ok: boolean, threw: boolean): FrameSetter {
    return threw ? "threw" : ok ? "accepted" : "refused";
}

// An immediate Wayland readback can predate the client's configure commit.
// Match core's transient backoff before accepting an unchanged size as proof.
const WAYLAND_RESIZE_GRACE_MS = 500n;

function waylandGraceElapsed(firstAttemptMs: string, nowMs: string): boolean {
    // Without a clock, do not hold an unchanged readback past the first attempt.
    return firstAttemptMs === "0" || nowMs === "0"
        || (isCanonicalU64(firstAttemptMs) && isCanonicalU64(nowMs)
            && BigInt(nowMs) - BigInt(firstAttemptMs) >= WAYLAND_RESIZE_GRACE_MS);
}

function memberRef(out: string, ws: string): WorldMemberRef {
    return { kind: "native", out, ws };
}

export function applyWorldReply(
    host: ApplyHost,
    reply: WorldReply,
    observedByWin: ReadonlyMap<string, ObservedWindowFact>,
    scopeActive: boolean,
    cutFocusedWin?: string | null,
    cutFocusIntact?: boolean,
): ApplyOutcome {
    const log: OmnitilerLogger = host.log ?? silentLogger;
    const out: ApplyOutcome = { deferredOverview: false, stopped: false, focusFeedback: null, frames: [], members: [], views: [], states: [], creations: [], deferredCreations: [] };

    // Bound dispatched-op retention on proven ends only, before and
    // independent of the overview veto below: retention depends only
    // on publication completeness, never on actuation. Production
    // only reaches apply on a fresh ready non-stale publication
    // (the capture loop gates both), where transfers projects every
    // retained window flight - held and follow-stripped alike; only
    // a static standalone view is omitted (static scope, or selector
    // authority unproved). The frozen afterShown op is retained
    // explicitly: a post-retirement follow may still park its
    // dispatched view guard after the Window flight retires. An op
    // absent from every lane with no retained attempt and no
    // unproven or latest-applied retention has settled or been
    // superseded and is never republished (operation ids are not
    // reused), so its spend-once guard retires. Flights temporarily
    // omitted from incomplete or stale replies never reach apply, so
    // omission alone never prunes; the same proven-end rule bounds
    // the owned member spends (window/migration transfers, unlike
    // standalone views, are never hidden).
    try {
        host.pruneViewDispatched?.(reply.transfers, reply.focusRequest?.afterShown?.op);
    } catch (error) {
        void error;
    }
    try {
        host.pruneMemberAttempted?.(reply.transfers);
    } catch (error) {
        void error;
    }
    // An entry lasts only while its window keeps a layout row at the same target
    // size. Held tiles still publish one; floating, minimized and absent do not.
    const pending = host.pendingWaylandResizes;
    if (pending !== undefined && pending.size > 0) {
        const layoutFrames = new Map<string, NonNullable<WorldReply["windows"][number]["frame"]>>();
        for (const row of reply.windows) {
            if (row.frame !== null && row.frame_op === "") {
                layoutFrames.set(row.win, row.frame);
            }
        }
        for (const [win, held] of pending) {
            const frame = layoutFrames.get(win);
            if (frame === undefined || frame[2] !== held.targetW || frame[3] !== held.targetH) {
                pending.delete(win);
            }
        }
    }
    try {
        const overview = host.overviewVisible();
        if (overview !== false) {
            out.deferredOverview = true;
            log.debug(`event=apply-deferred-overview reason=${overview === true ? "visible" : "unknown"}`);
            return out;
        }
    } catch (error) {
        void error;
        out.deferredOverview = true;
        return out;
    }

    const resolveLive = (winId: string): WindowLike | null => {
        if (scopeActive && !host.inScope(winId)) {
            return null;
        }
        let win: WindowLike | null = null;
        try {
            win = host.resolveWindow(winId);
        } catch (error) {
            void error;
            return null;
        }
        if (win === null || !windowLivenessOk(win)) {
            return null;
        }
        let listed = false;
        try {
            listed = host.isStillListed(win);
        } catch (error) {
            void error;
            listed = false;
        }
        return listed ? win : null;
    };

    const laneCtx: SelectionLaneContext = { host, reply, observedByWin, resolveLive, setterOf, cutFocusedWin, cutFocusIntact };
    // Section 5 step 4 stale-focus clearing (owned only): when
    // the target is empty (no focus request) or the spend was
    // refused (not-called), focus on a window this reply is
    // about to hide - or live ledger/raw-hidden proof that it
    // is already hidden - is stale; unset it. Narrowly scoped:
    // held rows, sticky windows and shown targets keep focus.
    // Runs after the spend on both the phased path (before the
    // departing hides) and the synchronous owned path (so
    // converged replies still clear focus on hidden windows).
    const clearStaleOwnedFocus = (): void => {
        let focusedId: string | null = null;
        try {
            focusedId = host.focusedWinId();
        } catch (error) {
            void error;
            focusedId = null;
        }
        if (focusedId === null) {
            return;
        }
        const refused = out.focusFeedback?.disposition.kind === "not-called";
        const noTarget = reply.focusRequest == null || refused || host.ownedFocusDeadline === "spent";
        if (!noTarget) {
            return;
        }
        let focusedWin: WindowLike | null = null;
        try {
            focusedWin = host.resolveWindow(focusedId);
        } catch (error) {
            void error;
            focusedWin = null;
        }
        if (focusedWin === null) {
            return;
        }
        const focusedRow = reply.windows.find((r) => r.win === focusedId);
        const activelyHidden = focusedRow !== undefined
            && focusedRow.visibility?.shown === false
            && focusedRow.visibility_auth === "controlled"
            && focusedRow.visibility_hold === "";
        let proofHidden = false;
        let sticky = false;
        try {
            proofHidden = host.isSuppressedByUs?.(focusedWin) === true || readRawHidden(focusedWin) === true;
        } catch (error) {
            void error;
            proofHidden = false;
        }
        try {
            sticky = host.readLiveSticky(focusedWin) === true;
        } catch (error) {
            void error;
            sticky = false;
        }
        if (((activelyHidden && host.ownedVisibilityDeferred !== true) || proofHidden) && !sticky) {
            try {
                host.unsetInputFocus?.();
            } catch (error) {
                void error;
            }
        }
    };
    // Owned phase 2 (section 5 step 3): the focus spend waits
    // until this reply's state/frame lanes have run, so the
    // afterShown brackets sample the frames this phase wrote.
    // Every other apply keeps the native spend-first order.
    const ownedPhased = host.ownedMode === true && host.ownedFocusAfterFrames === true;
    if (!ownedPhased) {
        spendFocusRequest(laneCtx, out);
        if (host.ownedMode === true) {
            clearStaleOwnedFocus();
        }
    }


    const stateSpent = new Set<string>();
    let frameWritesApplied = 0;
    for (const row of reply.windows) {
        // Sticky fence retirement (KWin world-native-state parity):
        // a listed row publishing no sticky entry at any authority
        // ends the episode, so a later republication of the same
        // (value, cmdSeq) is a fresh spend. Held/Untouched sticky
        // presence retains the fence; whole-window absence never
        // reaches this loop.
        if (!row.state.some((t) => t.property === "sticky" && t.automaticClear !== true)) {
            try {
                host.clearStateAttempted?.(row.win, "sticky");
            } catch (error) {
                void error;
            }
        }
        const observed = observedByWin.get(row.win);
        if (observed === undefined) {
            continue;
        }
        const win = resolveLive(row.win);
        if (win === null) {
            continue;
        }
        // State targets first: a spent maximize/fullscreen/sticky call
        // changes the native frame, so this reply's frame permission
        // for the window is void -- the fresh capture re-permits it.
        for (const stateTarget of row.state) {
            if (stateTarget.auth !== "controlled" || stateTarget.reason !== "") {
                continue;
            }
            if (stateTarget.property === "above") {
                continue;
            }
            // Showability fence: a state write spends only on a
            // fresh unminimized, raw-not-hidden window. Minimized,
            // hidden or unreadable reads hold silently (no setter,
            // no receipt) until a later shown capture re-permits.
            // Re-read per target, like the fullscreen fence below.
            let showable = false;
            try {
                showable = win.minimized === false && readRawHidden(win) === false;
            } catch (error) {
                void error;
                showable = false;
            }
            if (!showable) {
                continue;
            }
            // Gaming fence: non-fullscreen setters never touch a
            // live/observed fullscreen window, nor one whose fresh
            // fullscreen read is unknown. Re-read per target: a
            // fullscreen make earlier in this same row must fence a
            // later maximized/sticky target. The core-authorised
            // fullscreen toggle/clear itself remains possible.
            if (stateTarget.property !== "fullscreen") {
                let freshFullscreen: boolean | null = null;
                try {
                    freshFullscreen = host.readLiveFullscreen(win);
                } catch (error) {
                    void error;
                    freshFullscreen = null;
                }
                if (freshFullscreen !== false || observed.fullScreen) {
                    continue;
                }
            }
            let liveNow: boolean | null = null;
            try {
                if (stateTarget.property === "fullscreen") {
                    liveNow = host.readLiveFullscreen(win);
                } else if (stateTarget.property === "maximized") {
                    liveNow = host.readLiveMaximized(win);
                } else if (stateTarget.property === "sticky") {
                    // A null observed sticky is unknown provenance
                    // (ambiguous secondary): never compare against
                    // it - the setter would no-op and the receipt
                    // would prove nothing. Hold silently instead.
                    if (observed.alwaysOnAllWorkspaces === null) {
                        continue;
                    }
                    liveNow = host.readLiveSticky(win);
                    // A fresh null sticky is unknown provenance
                    // (drifted onto an ambiguous secondary after
                    // capture): hold silently like the observed-null
                    // fence - no setter, no receipt.
                    if (liveNow === null) {
                        continue;
                    }
                }
            } catch (error) {
                void error;
                continue;
            }
            // Sticky never skips the FIRST equality call: state
            // attempts are called-only (no already-at-target arm),
            // so a skip leaves the core binding unsettled forever
            // - e.g. a toggle-off after GNOME's native move
            // unstuck the window, or a retained pin reacquired
            // already true. stick()/unstick() really run and
            // receipt honestly; core settles Accepted when
            // pre/post/current equal the target (classify in
            // world_state). Other properties keep the equality
            // skip. The sticky spend is instead fenced on
            // (value, cmdSeq) - null included - checked and armed
            // before the setter regardless of live equality, so a
            // duplicate republication (including one arriving
            // after a throwing or unchanged setter, before core
            // settles the receipt) never re-calls. The fence
            // retires only when a later authoritative row drops
            // the sticky property (row loop head).
            if (liveNow === stateTarget.value && stateTarget.property !== "sticky") {
                continue;
            }
            if (stateTarget.property === "sticky") {
                let alreadySpent = false;
                try {
                    alreadySpent = host.stateAttempted?.(row.win, "sticky", stateTarget.value, stateTarget.cmdSeq) === true;
                } catch (error) {
                    void error;
                    alreadySpent = false;
                }
                if (alreadySpent) {
                    continue;
                }
                try {
                    host.markStateAttempted?.(row.win, "sticky", stateTarget.value, stateTarget.cmdSeq);
                } catch (error) {
                    void error;
                }
            }
            let threw = false;
            let ok = false;
            try {
                if (stateTarget.property === "fullscreen") {
                    if (stateTarget.value) {
                        win.make_fullscreen();
                    } else {
                        win.unmake_fullscreen();
                    }
                } else if (stateTarget.property === "maximized") {
                    if (stateTarget.value) {
                        compatMaximize(win, 3);
                    } else {
                        compatUnmaximize(win, 3);
                    }
                } else if (stateTarget.property === "sticky") {
                    if (stateTarget.value) {
                        win.stick();
                    } else {
                        win.unstick();
                    }
                }
                ok = true;
            } catch (error) {
                void error;
                threw = true;
            }
            let post: boolean | null = null;
            try {
                if (stateTarget.property === "fullscreen") {
                    post = host.readLiveFullscreen(win);
                } else if (stateTarget.property === "maximized") {
                    post = host.readLiveMaximized(win);
                } else if (stateTarget.property === "sticky") {
                    post = host.readLiveSticky(win);
                }
            } catch (error) {
                void error;
                post = null;
            }
            out.states.push({
                win: row.win,
                property: stateTarget.property,
                target: stateTarget.value,
                rev: reply.rev,
                disposition: { kind: "called", setter: setterOf(ok, threw) },
                pre: liveNow,
                post,
                attemptMs: host.nowMs(),
            });
            // A redundant sticky receipt (accepted call, pre and
            // post both already at target) changed no native
            // membership, so it must not void this reply's frame
            // permission: the post-stick reply republishes the
            // still-Controlled sticky target beside the retained
            // float-placement frame, and spending here would
            // strand that frame. Every other spent write voids.
            const redundantStickyReceipt = stateTarget.property === "sticky"
                && ok
                && liveNow === stateTarget.value
                && post === stateTarget.value;
            if (!redundantStickyReceipt) {
                stateSpent.add(row.win);
            }
            pending?.delete(row.win);
        }
        if (row.frame !== null && (row.frame_auth === "controlled" || (row.frame_auth === "untouched" && row.frame_op !== "")) && row.frame_hold === "" && !stateSpent.has(row.win)) {
            const liveNow = host.readLiveFrame(win);
            let prior = pending?.get(row.win);
            if (prior !== undefined && liveNow !== null && (prior.preW !== liveNow.w || prior.preH !== liveNow.h)) {
                pending?.delete(row.win);
                prior = undefined;
            }
            let veto = false;
            if (liveNow === null) {
                veto = true;
            } else {
                let fs: boolean | null = null;
                try {
                    fs = host.readLiveFullscreen(win);
                } catch (error) {
                    void error;
                    fs = null;
                }
                // Gaming fence: a frame write requires a fresh
                // is_fullscreen() === false; null (unreadable) is
                // not false and vetoes like a known fullscreen.
                if (fs !== false || observed.fullScreen) {
                    veto = true;
                }
                // Same fence for minimized: an unreadable live
                // read (throwing getter or non-boolean) vetoes
                // only this row instead of aborting the reply.
                let liveUnminimized = false;
                try {
                    liveUnminimized = win.minimized === false;
                } catch (error) {
                    void error;
                }
                if (!liveUnminimized || observed.minimized) {
                    veto = true;
                }
                // Maximized fence: a native-maximized window owns
                // its frame. A move_resize_frame here is a no-op
                // whose readback equals the observed maximized
                // rect; reported to core as an accepted layout
                // attempt it pins a clamp memory for the tile
                // target and then suppresses the unmaximize
                // restore. Hold silently (frame-visible class:
                // veto logs, no fabricated receipt) until the
                // fresh maximized fact clears; unreadable reads
                // and observed-maximized rows veto the same way.
                let liveMaximized: boolean | null = null;
                try {
                    liveMaximized = host.readLiveMaximized(win);
                } catch (error) {
                    void error;
                    liveMaximized = null;
                }
                // Observed half is flags-aware and null-fail-closed:
                // a both-only is_maximized() can read false while
                // maximizeFlags prove half-max, and null is unknown.
                if (liveMaximized !== false || observed.maximized !== false || observed.maximizeFlags !== 0) {
                    veto = true;
                }
                // Float placement keeps its one-shot manual-change veto.
                // Ordinary layout converges after the capture freshness and gesture fences.
                if (row.frame_op !== "" && (liveNow.x !== observed.rect.x || liveNow.y !== observed.rect.y || liveNow.w !== observed.rect.w || liveNow.h !== observed.rect.h)) {
                    veto = true;
                }
                // Off-workspace residents can report hidden=false
                // without being safe to resize. Require fresh raw
                // showability at the observed native home. The
                // owned arriving arm is the one exception: the
                // capture fact was ledger-hidden (suppressedByUs),
                // phase 1 uninhibited the family, and the fresh
                // reads prove the window now raw-shown and out of
                // the ledger - writing its deferred frame is the
                // point of the two-phase apply.
                const rawHiddenNow = readRawHidden(win);
                let arrivingShown = false;
                if (host.ownedMode === true && observed.suppressedByUs === true && rawHiddenNow === false) {
                    try {
                        arrivingShown = host.isSuppressedByUs?.(win) !== true;
                    } catch (error) {
                        void error;
                        arrivingShown = false;
                    }
                }
                // Ledger-hidden windows never take a frame write,
                // whatever a stale raw-hidden read says: Mutter
                // updates is_hidden only at its next visibility
                // pass, which can lag the inhibit behind this
                // reply. The arriving arm above is the exception
                // (phase 1 already removed the ledger entry).
                if (!veto && host.ownedMode === true && host.isSuppressedByUs !== undefined) {
                    try {
                        if (host.isSuppressedByUs(win) === true) {
                            veto = true;
                        }
                    } catch (error) {
                        void error;
                        veto = true;
                    }
                }
                if (!veto && ((observed.hidden !== false && !arrivingShown) || observed.nativeWs === null || rawHiddenNow !== false)) {
                    veto = true;
                }
                if (!veto) {
                    try {
                        const liveHome = host.readLiveMembership(win);
                        veto = liveHome === null || liveHome.out !== observed.out || liveHome.ws !== observed.nativeWs;
                    } catch (error) {
                        void error;
                        veto = true;
                    }
                }
                if (!veto) {
                    // Never write a retained transfer's destination
                    // frame at its source home, matching KDE. Owned
                    // same-output transfers are the exception on
                    // live-home equality alone: the check above
                    // proved this window already at its observed
                    // native home, and owned binds are always "",
                    // so the bind half would veto every owned
                    // same-output frame. (The flight retires on
                    // the consumed already-at-target member
                    // receipt from the owned send lane below; the
                    // write is still at the window's actual
                    // current home.)
                    // Cross-output transfers keep the full veto:
                    // their frame rides the owned arrival lane.
                    const transfer = reply.transfers.find((t) => t.kind === "window" && t.win === row.win);
                    if (transfer !== undefined) {
                        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
                        veto = transfer.out !== observed.out
                            || !(host.ownedMode === true && transfer.out === observed.out)
                            && (!targetRow?.bind || targetRow.bind !== observed.nativeWs);
                    }
                }
            }
            if (!veto && liveNow !== null) {
                const target = row.frame;
                const pre: [number, number, number, number] = [liveNow.x, liveNow.y, liveNow.w, liveNow.h];
                // Already exactly at target: skip silently. Calling
                // anyway (and re-capturing its attempt) would burst
                // identical writes forever; the frame lane carries
                // only actual calls, so no row is fabricated here.
                if (liveNow.x === target[0] && liveNow.y === target[1] && liveNow.w === target[2] && liveNow.h === target[3]) {
                    log.debug("event=frame-already-at-target");
                    veto = true;
                }
                let threw = false;
                let ok = false;
                let readback: [number, number, number, number] | null = null;
                let attemptMs = "0";
                if (!veto) {
                    try {
                        win.move_resize_frame(false, target[0], target[1], target[2], target[3]);
                        ok = true;
                    } catch (error) {
                        void error;
                        threw = true;
                    }
                    try {
                        const after = host.readLiveFrame(win) ?? readFrameRect(win);
                        readback = carriedRectTuple(after);
                    } catch (error) {
                        void error;
                        readback = null;
                    }
                    try {
                        attemptMs = host.nowMs();
                    } catch (error) {
                        void error;
                        attemptMs = "0";
                    }
                    if (pending !== undefined && readback !== null) {
                        if (readback[2] !== pre[2] || readback[3] !== pre[3]) {
                            pending.delete(row.win);
                        } else if (row.frame_op === "" && ok && (target[2] !== pre[2] || target[3] !== pre[3])
                            && isNativeWaylandClient(win)) {
                            if (prior === undefined) {
                                pending.set(row.win, {
                                    targetW: target[2], targetH: target[3],
                                    preW: pre[2], preH: pre[3],
                                    firstAttemptMs: attemptMs,
                                });
                                readback = null;
                            } else if (!waylandGraceElapsed(prior.firstAttemptMs, attemptMs)) {
                                readback = null;
                            }
                        }
                    }
                }
                if (!veto) {
                    if (ok) {
                        frameWritesApplied += 1;
                    }
                    out.frames.push({
                        win: row.win,
                        target: [target[0], target[1], target[2], target[3]],
                        disposition: { kind: "called", setter: setterOf(ok, threw) },
                        readback,
                        dpiBefore: null,
                        dpiAfter: null,
                        attemptId: host.nextFrameAttemptId(),
                        attemptMs,
                        purpose: row.frame_op !== "" ? { kind: "float-placement", op: row.frame_op, pre: carriedRectTuple(liveNow) } : { kind: "layout" },
                    });
                }
            } else {
                log.debug("event=frame-veto");
            }
        }
    }

    // The count names accepted setter writes (move_resize_frame
    // did not throw), never readback-proved placement. A throwing
    // debug probe must not abort the apply: skip the line.
    if (frameWritesApplied > 0) {
        let frameDebugEnabled = false;
        try {
            frameDebugEnabled = log.debugEnabled?.() ?? true;
        } catch (error) {
            void error;
        }
        if (frameDebugEnabled) {
            log.debug(`event=frame-setter-writes-accepted count=${frameWritesApplied}`);
        }
    }

    // Owned phase 2, steps 3-4 (section 5): spend the focus
    // request, then in this same synchronous block hide every
    // controlled departing family. The visibility lane
    // recomputes each family from live topology at call time,
    // clears any focus inside it (re-read, refused while focus
    // is kept) and inhibits parent first, so no shown parent
    // ever sits over a hidden modal at any intermediate step.
    // No redraw can interleave: this block never yields.
    if (ownedPhased) {
        spendFocusRequest(laneCtx, out);
        // Section 5 step 4, before any hide (helper above).
        clearStaleOwnedFocus();
        // Wait across all outputs: hiding any focused departure can clear
        // global foreground and make core retire the unspent request.
        // Exception (visibility rule 5): when the request target is
        // already the live foreground on a shown destination row,
        // we can hide departures whose live families exclude focus.
        // The request stays unspent and retained; no focus write is
        // made here, so core settlement is unchanged.
        const focusRequest = reply.focusRequest;
        let waitingOnAfterShown = host.ownedFocusDeadline !== "spent"
            && out.focusFeedback === null && focusRequest?.afterShown != null;
        // Set only when the exception below clears the wait: the
        // per-family live-focus recheck in the visibility lane
        // then refuses before any clear when focus belongs to
        // that family (including the target itself), instead of
        // the normal clear-then-hide.
        let earlyFocusedDeparture = false;
        if (waitingOnAfterShown && focusRequest?.kind === "window") {
            const targetId = focusRequest.target;
            const targetRow = reply.windows.find((row) => row.win === targetId);
            if (targetRow !== undefined && targetRow.visibility?.shown === true
                && targetRow.visibility_auth === "controlled" && targetRow.visibility_hold === ""
                && resolveLive(targetId) !== null) {
                try {
                    waitingOnAfterShown = host.focusedWinId() !== targetId;
                    earlyFocusedDeparture = !waitingOnAfterShown;
                } catch (error) {
                    void error;
                }
            }
        }
        const hideDeparting = host.hideDepartingFamily;
        if (hideDeparting !== undefined && !waitingOnAfterShown) {
            for (const row of reply.windows) {
                const target = row.visibility;
                if (target === null || target === undefined || target.shown !== false || row.visibility_auth !== "controlled" || row.visibility_hold !== "") {
                    continue;
                }
                const win = resolveLive(row.win);
                if (win === null) {
                    continue;
                }
                let hidden = false;
                try {
                    hidden = hideDeparting(win, earlyFocusedDeparture) === true;
                } catch (error) {
                    void error;
                    hidden = false;
                }
                if (!hidden) {
                    log.debug(`event=owned-departing-hide-refused win=${row.win}`);
                }
            }
        }
    }

    // Native creation (static roster only): explicit core desires
    // only, each executed at most once per stable op. Every veto
    // holds silently with no native call and no receipt (the desire
    // is retained core-side): dynamic roster (GN4: Mutter owns the
    // roster and must never be created/deleted against), incomplete
    // inventory, spent op, stale/no-live-backing desire (missing
    // row, already bound, or sized for removal), a static secondary
    // target, or an unreadable fresh roster. The receipt rides
    // retained feedback; an unreadable same-turn post-call roster
    // defers completion to a later capture, uncorrelated.
    const creationSpentThisReply = new Set<string>();
    for (const desire of reply.nativeCreations) {
        // Owned mode has no native roster actuation (stage 5
        // carry owns membership moves): never create a native
        // workspace for a logical roster row.
        if (host.ownedMode === true) {
            continue;
        }
        if (desire.op === "" || desire.ws === "" || desire.out === "") {
            continue;
        }
        if (creationSpentThisReply.has(desire.op)) {
            continue;
        }
        let dynamic = false;
        let inventoryOk = false;
        let spent = false;
        try {
            dynamic = host.nativeDynamicRoster() === true;
            inventoryOk = host.inventoryComplete() === true;
            spent = host.creationSpent(desire.op);
        } catch (error) {
            void error;
            continue;
        }
        if (dynamic || !inventoryOk || spent) {
            continue;
        }
        const backing = reply.workspaces.find((w) => w.id === desire.ws && w.out === desire.out);
        if (backing === undefined || backing.bind !== "" || !backing.exist) {
            continue;
        }
        let staticTarget = false;
        try {
            // Unreadable (null) reads as primary-only here, so a
            // non-primary creation target is vetoed statically.
            if (host.workspacesOnlyOnPrimary() !== false) {
                const primaryOut = host.primaryOutputId();
                staticTarget = primaryOut === null || desire.out !== primaryOut;
            }
            if (host.monitorIndexOfOut(desire.out) === null) {
                staticTarget = true;
            }
        } catch (error) {
            void error;
            continue;
        }
        if (staticTarget) {
            continue;
        }
        let before: string[] | null = null;
        try {
            before = host.rosterNativeIds();
        } catch (error) {
            void error;
            before = null;
        }
        if (before === null) {
            continue;
        }
        creationSpentThisReply.add(desire.op);
        let setter: FrameSetter = "refused";
        try {
            setter = host.createNativeWorkspace() !== null ? "accepted" : "refused";
        } catch (error) {
            void error;
            setter = "threw";
        }
        let after: string[] | null = null;
        try {
            after = host.rosterNativeIds();
        } catch (error) {
            void error;
            after = null;
        }
        const attemptMs = host.nowMs();
        if (after === null) {
            out.deferredCreations.push({ op: desire.op, ws: desire.ws, out: desire.out, setter, before, attemptMs });
            continue;
        }
        const fresh = after.filter((id) => !before.includes(id));
        out.creations.push({
            op: desire.op,
            ws: desire.ws,
            out: desire.out,
            setter,
            before,
            after,
            created: fresh.length === 1 ? (fresh[0] as string) : null,
            attemptMs,
        });
    }

    // Native removal (static roster only): exist:false rows are
    // eligibility only, one decision per unique bind. Fresh gates:
    // not dynamic, inventory complete, unreferenced by this reply's
    // transfers/window rows, fresh occupancy exactly zero on every
    // output, not the active workspace, still roster-present, and
    // never the last workspace. Any failure keeps silently; there
    // is no removal attempt lane, so the next capture roster is
    // the evidence.
    const removalSeen = new Set<string>();
    for (const ws of reply.workspaces) {
        if (ws.exist || ws.bind === "" || ws.hold !== "") {
            continue;
        }
        if (removalSeen.has(ws.bind)) {
            continue;
        }
        removalSeen.add(ws.bind);
        let dynamic = false;
        let inventoryOk = false;
        try {
            dynamic = host.nativeDynamicRoster() === true;
            inventoryOk = host.inventoryComplete() === true;
        } catch (error) {
            void error;
            continue;
        }
        if (dynamic || !inventoryOk) {
            continue;
        }
        // Under a shared roster every output row for this bind is
        // the same native workspace: a transfer or window row
        // referencing ANY of them references the removal target,
        // not just the first exist:false row's output.
        const referenced = reply.workspaces.some((row) =>
            row.bind === ws.bind
            && (reply.transfers.some((t) => t.out === row.out && t.ws === row.id)
                || reply.windows.some((w) => w.out === row.out && w.ws === row.id)));
        if (referenced) {
            continue;
        }
        let targetWs: WorkspaceLike | null = null;
        try {
            targetWs = host.resolveWorkspaceByNativeId(ws.bind);
        } catch (error) {
            void error;
            targetWs = null;
        }
        if (targetWs === null) {
            continue;
        }
        let count: number | null = null;
        try {
            count = host.workspaceWindowCount(targetWs);
        } catch (error) {
            void error;
            count = null;
        }
        if (count !== 0) {
            continue;
        }
        let view: { out: string; ws: string } | null = null;
        try {
            view = host.readLiveView();
        } catch (error) {
            void error;
            view = null;
        }
        if (view === null || view.ws === ws.bind) {
            continue;
        }
        let roster: string[] | null = null;
        try {
            roster = host.rosterNativeIds();
        } catch (error) {
            void error;
            roster = null;
        }
        if (roster === null || !roster.includes(ws.bind) || roster.length <= 1) {
            continue;
        }
        try {
            host.removeNativeWorkspace(targetWs);
        } catch (error) {
            void error;
        }
    }

    // Owned-mode arrival frame (stage 4b-2): the cross-output
    // send's authorized frame, written only after the move proves
    // the target live. Mirrors the frame lane's vetoes exactly
    // (fullscreen/minimized/maximized/hidden/spent) plus the
    // float-placement exclusion: a frame_op row belongs to the
    // frame lane, never to a send. Best effort by construction -
    // every read fails closed to no write, and the member
    // receipt rides regardless: the next capture re-derives the
    // frame from fresh facts.
    const writeOwnedArrivalFrame = (win: WindowLike, winId: string, observed: ObservedWindowFact): void => {
        const row = reply.windows.find((candidate) => candidate.win === winId);
        if (row === undefined || row.frame === null || row.frame_op !== "" || row.frame_hold !== "") {
            return;
        }
        // Untouched+frame_op is float placement, excluded above.
        if (row.frame_auth !== "controlled") {
            return;
        }
        if (stateSpent.has(winId)) {
            return;
        }
        let fs: boolean | null = null;
        try {
            fs = host.readLiveFullscreen(win);
        } catch (error) {
            void error;
            fs = null;
        }
        if (fs !== false || observed.fullScreen) {
            return;
        }
        let liveUnminimized = false;
        try {
            liveUnminimized = win.minimized === false;
        } catch (error) {
            void error;
        }
        if (!liveUnminimized || observed.minimized) {
            return;
        }
        let liveMaximized: boolean | null = null;
        try {
            liveMaximized = host.readLiveMaximized(win);
        } catch (error) {
            void error;
            liveMaximized = null;
        }
        if (liveMaximized !== false || observed.maximized !== false || observed.maximizeFlags !== 0) {
            return;
        }
        if (readRawHidden(win) !== false) {
            return;
        }
        try {
            if (host.isSuppressedByUs?.(win) === true) {
                return;
            }
        } catch (error) {
            void error;
            return;
        }
        const liveNow = host.readLiveFrame?.(win) ?? readFrameRect(win);
        if (liveNow === null) {
            return;
        }
        const target = row.frame;
        if (liveNow.x === target[0] && liveNow.y === target[1] && liveNow.w === target[2] && liveNow.h === target[3]) {
            return;
        }
        let threw = false;
        let ok = false;
        let readback: [number, number, number, number] | null = null;
        let attemptMs = "0";
        try {
            win.move_resize_frame(false, target[0], target[1], target[2], target[3]);
            ok = true;
        } catch (error) {
            void error;
            threw = true;
        }
        try {
            const after = host.readLiveFrame(win) ?? readFrameRect(win);
            readback = carriedRectTuple(after);
        } catch (error) {
            void error;
            readback = null;
        }
        try {
            attemptMs = host.nowMs();
        } catch (error) {
            void error;
            attemptMs = "0";
        }
        const pending = host.pendingWaylandResizes;
        if (pending !== undefined && readback !== null) {
            if (readback[2] !== liveNow.w || readback[3] !== liveNow.h) {
                pending.delete(winId);
            } else if (ok && (target[2] !== liveNow.w || target[3] !== liveNow.h)
                && isNativeWaylandClient(win)) {
                const prior = pending.get(winId);
                if (prior === undefined) {
                    pending.set(winId, {
                        targetW: target[2], targetH: target[3],
                        preW: liveNow.w, preH: liveNow.h,
                        firstAttemptMs: attemptMs,
                    });
                    readback = null;
                } else if (!waylandGraceElapsed(prior.firstAttemptMs, attemptMs)) {
                    readback = null;
                }
            }
        }
        out.frames.push({
            win: winId,
            target: [target[0], target[1], target[2], target[3]],
            disposition: { kind: "called", setter: setterOf(ok, threw) },
            readback,
            dpiBefore: null,
            dpiAfter: null,
            attemptId: host.nextFrameAttemptId(),
            attemptMs,
            purpose: { kind: "layout" },
        });
    };

    // Owned-mode send settlement (section 8, stage 4b-2): core
    // commits the logical home in the reply itself, so the
    // receipt rides logical refs only. Same-output sends spend
    // the no-call already-at-target disposition; cross-output
    // sends move the live modal family to the target monitor
    // (never a native workspace: per-output homes are logical,
    // and the visibility lane alone decides shown/hidden),
    // write the authorized frame once the target proves live,
    // and report the called disposition. Every fence that can
    // hold (held flight, spent operation, grab, unreadable
    // family or monitor, gaming fullscreen) holds silently
    // before the spend is armed; the spend arms immediately
    // before the first monitor call or the no-call receipt, so
    // a move that may have executed is never repeated.
    const settleOwnedMemberTransfer = (op: string, winId: string, transferOut: string, transferWs: string): void => {
        let grabbed = false;
        try {
            grabbed = host.grabActive?.() === true;
        } catch (error) {
            void error;
            grabbed = true;
        }
        if (grabbed) {
            return;
        }
        let spent = false;
        try {
            spent = host.memberAttempted?.(op, winId) === true;
        } catch (error) {
            void error;
            spent = true;
        }
        if (spent) {
            return;
        }
        const win = resolveLive(winId);
        if (win === null) {
            return;
        }
        const observed = observedByWin.get(winId);
        if (observed === undefined) {
            return;
        }
        let live: { out: string; ws: string } | null = null;
        try {
            live = host.readLiveMembership(win);
        } catch (error) {
            void error;
            live = null;
        }
        if (live === null) {
            return;
        }
        const sourceOut = observed.out;
        const targetRef: WorldMemberRef = { kind: "logical", out: transferOut, ws: transferWs };
        let prevRef: WorldMemberRef | null = null;
        try {
            const prev = host.previousLogicalHome?.(winId) ?? null;
            if (prev !== null && prev.out === sourceOut) {
                prevRef = { kind: "logical", out: prev.out, ws: prev.ws };
            }
        } catch (error) {
            void error;
            prevRef = null;
        }
        if (live.out === transferOut) {
            if (sourceOut !== transferOut) {
                // Arrived externally under a stale capture: the
                // next fact settles core-side; wire nothing here.
                return;
            }
            let attemptMs: string;
            try {
                attemptMs = host.nowMs();
            } catch (error) {
                void error;
                return;
            }
            try {
                host.markMemberAttempted?.(op, winId);
            } catch (error) {
                void error;
            }
            out.members.push({
                op,
                win: winId,
                out: transferOut,
                ws: transferWs,
                disposition: { kind: "already-at-target" },
                pre: targetRef,
                post: targetRef,
                attemptMs,
            });
            return;
        }
        if (live.out !== sourceOut) {
            return;
        }
        // Cross-output: preflight the whole live modal family
        // before any spend or call. Every member must read live
        // and carry an observed fact; a member that still needs
        // the move must expose a move_to_monitor setter and pass
        // the per-member fullscreen fence (gaming: never move a
        // window that newly entered fullscreen after the report,
        // nor one whose fresh read is unreadable). An absent
        // setter is a provable no-call, so the send holds
        // unspent: emitting a refused receipt without a readable
        // logical preimage (a window first admitted in this
        // reply, or externally dragged since the last applied
        // reply) would latch the flight held core-side forever,
        // because core cannot distinguish that refusal from an
        // ambiguous outcome. Members then move root first and
        // the loop stops at the first failure, so a root
        // refusal or throw moves nobody further.
        const observedForLive = (liveWin: WindowLike): ObservedWindowFact | undefined => {
            for (const fact of observedByWin.values()) {
                let resolved: WindowLike | null = null;
                try {
                    resolved = resolveLive(fact.win);
                } catch (error) {
                    void error;
                    resolved = null;
                }
                if (resolved === liveWin) {
                    return fact;
                }
            }
            return undefined;
        };
        let family: readonly WindowLike[] | null = null;
        try {
            family = host.ownedFamilyOf !== undefined ? host.ownedFamilyOf(win) : [win];
        } catch (error) {
            void error;
            family = null;
        }
        if (family === null || !family.includes(win)) {
            return;
        }
        let targetMonitor: number | null = null;
        try {
            targetMonitor = host.monitorIndexOfOut(transferOut);
        } catch (error) {
            void error;
            targetMonitor = null;
        }
        if (targetMonitor === null) {
            return;
        }
        const preflight: Array<{ memberWin: WindowLike; liveOut: string }> = [];
        let holdSend = false;
        for (const memberWin of family) {
            let memberLive: { out: string; ws: string } | null = null;
            try {
                memberLive = host.readLiveMembership(memberWin);
            } catch (error) {
                void error;
                memberLive = null;
            }
            if (memberLive === null) {
                holdSend = true;
                break;
            }
            // A member already on the target monitor needs no
            // move, so no observed fact or movability is required
            // of it; a failed live read above still holds.
            if (memberLive.out !== transferOut) {
                const memberObserved = memberWin === win ? observed : observedForLive(memberWin);
                if (memberObserved === undefined) {
                    holdSend = true;
                    break;
                }
                if (typeof memberWin.move_to_monitor !== "function") {
                    holdSend = true;
                    break;
                }
                let memberFullscreen: boolean | null = null;
                try {
                    memberFullscreen = host.readLiveFullscreen(memberWin);
                } catch (error) {
                    void error;
                    memberFullscreen = null;
                }
                if (memberFullscreen === null || (memberFullscreen === true && memberObserved.fullScreen !== true)) {
                    holdSend = true;
                    break;
                }
            }
            preflight.push({ memberWin, liveOut: memberLive.out });
        }
        if (holdSend) {
            return;
        }
        let attemptMs: string;
        try {
            attemptMs = host.nowMs();
        } catch (error) {
            void error;
            return;
        }
        // Arm the spend before the first call: a move that
        // threw may still have executed, and is never repeated.
        try {
            host.markMemberAttempted?.(op, winId);
        } catch (error) {
            void error;
        }
        let ok = true;
        let threw = false;
        let winAccepted = false;
        for (const entry of preflight) {
            if (entry.liveOut === transferOut) {
                continue;
            }
            try {
                const accepted = compatMoveWindowToMonitor(entry.memberWin, targetMonitor);
                if (accepted && entry.memberWin === win) {
                    winAccepted = true;
                }
                ok = accepted && ok;
            } catch (error) {
                void error;
                threw = true;
            }
            if (threw || !ok) {
                break;
            }
        }
        let postOut: string | null = null;
        try {
            postOut = host.readLiveMembership(win)?.out ?? null;
        } catch (error) {
            void error;
            postOut = null;
        }
        const postRef: WorldMemberRef | null = postOut === transferOut
            ? targetRef
            : postOut === sourceOut
                ? prevRef
                : null;
        // Accepted move, lagging readback: Wayland monitor
        // membership can still read the source monitor right
        // after move_to_monitor returns (seen live: the move
        // alone then never lands, while a frame write at the
        // target rect immediately after it does). Write the
        // arrival frame on this window's own accepted move,
        // not only on a landed readback; a later family
        // member's failure does not revoke it, and the
        // receipt below still names that failure honestly.
        if (postOut === transferOut || winAccepted) {
            try {
                writeOwnedArrivalFrame(win, winId, observed);
            } catch (error) {
                void error;
            }
        }
        out.members.push({
            op,
            win: winId,
            out: transferOut,
            ws: transferWs,
            disposition: { kind: "called", setter: setterOf(ok, threw) },
            pre: prevRef,
            post: postRef,
            attemptMs,
        });
    };

    // Member transfers: feedback exists only on an exact live read.
    // Already-at-target spends without a call; otherwise the target
    // workspace object and monitor must roster-resolve before any
    // setter runs (called rows carry exact pre/post live refs, post
    // null when unreadable). An unresolvable target refuses before
    // the call with only the exact live post read. Without an exact
    // live read the transfer holds silently (no row).
    for (const transfer of reply.transfers) {
        // Owned mode settles sends logically (stage 4b-2): the
        // lane above moves cross-output families to the target
        // monitor and spends member receipts; a migration
        // expands to one settled member per committed row. Held
        // flights hold here exactly as in native mode.
        if (host.ownedMode === true) {
            if (transfer.kind === "window") {
                if (transfer.held !== true) {
                    settleOwnedMemberTransfer(transfer.op, transfer.win, transfer.out, transfer.ws);
                }
            } else if (transfer.kind === "migration") {
                if (transfer.held !== true) {
                    for (const row of reply.windows) {
                        if (row.out === transfer.out && row.ws === transfer.ws) {
                            settleOwnedMemberTransfer(transfer.op, row.win, transfer.out, transfer.ws);
                        }
                    }
                }
            }
            continue;
        }
        if (transfer.kind !== "window") {
            continue;
        }
        // At-most-once: a held flight's native leg was already
        // consumed or awaits proof; never reissue it while held. The
        // flight stays retained core-side and re-dispatches unheld
        // only when core clears the latch.
        if (transfer.held === true) {
            continue;
        }
        const win = resolveLive(transfer.win);
        if (win === null) {
            continue;
        }
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        if (targetRow === undefined) {
            continue;
        }
        const targetNative = targetRow.bind;
        // A proved static secondary needs only a monitor move. Its
        // bind can be empty or name a pruned proxy. Without a proved
        // primary, the normal workspace gates still apply.
        let primaryOnly = true;
        let provedPrimaryOnly = false;
        try {
            const primaryOnlyRead = host.workspacesOnlyOnPrimary();
            provedPrimaryOnly = primaryOnlyRead === true;
            primaryOnly = primaryOnlyRead !== false;
        } catch (error) {
            void error;
            // Unreadable authority fails closed to the primary-only
            // reading for pin preservation; the post-move primary
            // proof below then also fails closed to monitor moves
            // only. Only a positively read true proves the selector
            // primary-only for the static-target gates below, so an
            // unreadable read never relaxes them.
            primaryOnly = true;
            provedPrimaryOnly = false;
        }
        let preMovePrimary: string | null = null;
        if (primaryOnly) {
            try {
                preMovePrimary = host.primaryOutputId();
            } catch (error) {
                void error;
                preMovePrimary = null;
            }
        }
        const staticTarget = provedPrimaryOnly
            && preMovePrimary !== null
            && transfer.out !== preMovePrimary;
        if (targetNative === "" && !staticTarget) {
            continue;
        }
        const live = host.readLiveMembership(win);
        if (live === null) {
            continue;
        }
        const ref = memberRef(live.out, live.ws);
        const atTarget = live.out === transfer.out && targetNative !== "" && live.ws === targetNative;
        if (atTarget) {
            out.members.push({
                op: transfer.op,
                win: transfer.win,
                out: transfer.out,
                ws: transfer.ws,
                disposition: { kind: "already-at-target" },
                pre: ref,
                post: ref,
                attemptMs: host.nowMs(),
            });
            continue;
        }
        // Gaming fence: never move a window that newly entered
        // fullscreen after the report, nor one whose fresh fullscreen
        // read is unreadable. An unchanged known
        // fullscreen-to-fullscreen carry the core issued (live and
        // observed both true) proceeds to the call below.
        let memberFullscreen: boolean | null = null;
        try {
            memberFullscreen = host.readLiveFullscreen(win);
        } catch (error) {
            void error;
            memberFullscreen = null;
        }
        const memberObservedFullscreen = observedByWin.get(transfer.win)?.fullScreen === true;
        if (memberFullscreen === null || (memberFullscreen === true && !memberObservedFullscreen)) {
            out.members.push({
                op: transfer.op,
                win: transfer.win,
                out: transfer.out,
                ws: transfer.ws,
                disposition: { kind: "refused-before-call" },
                pre: null,
                post: ref,
                attemptMs: host.nowMs(),
            });
            continue;
        }
        let targetWs: WorkspaceLike | null = null;
        let targetMonitor: number | null = null;
        try {
            // A static target needs no workspace resolution: there
            // is no proved native workspace object to resolve to.
            targetWs = staticTarget ? null : host.resolveWorkspaceByNativeId(targetNative);
            targetMonitor = host.monitorIndexOfOut(transfer.out);
        } catch (error) {
            void error;
            targetWs = null;
            targetMonitor = null;
        }
        if ((!staticTarget && targetWs === null) || targetMonitor === null) {
            out.members.push({
                op: transfer.op,
                win: transfer.win,
                out: transfer.out,
                ws: transfer.ws,
                disposition: { kind: "refused-before-call" },
                pre: null,
                post: ref,
                attemptMs: host.nowMs(),
            });
            continue;
        }
        // Legacy move off primary-only: the pin reads observable on
        // every output there, but change_workspace still unsticks a
        // user-pinned window, so the combined setter is guarded
        // locally the same way: a proved pin (readable true before
        // any call) refuses before the call; an unknown authorizing
        // pin (null/absent) or an unreadable live pin holds silently
        // (a stale reply from another mode never actuates); the
        // monitor leg, when it can run, uses the separated helper
        // and the live pin is re-read after it before any workspace
        // change, since crossing outputs can change sticky reads.
        if (!primaryOnly) {
            const observedSticky = observedByWin.get(transfer.win)?.alwaysOnAllWorkspaces;
            let liveSticky: boolean | null = null;
            try {
                liveSticky = host.readLiveSticky(win);
            } catch (error) {
                void error;
                liveSticky = null;
            }
            if (observedSticky === true || liveSticky === true) {
                out.members.push({
                    op: transfer.op,
                    win: transfer.win,
                    out: transfer.out,
                    ws: transfer.ws,
                    disposition: { kind: "refused-before-call" },
                    pre: null,
                    post: ref,
                    attemptMs: host.nowMs(),
                });
                continue;
            }
            if (observedSticky !== false || liveSticky !== false) {
                continue;
            }
            let ok = true;
            let threw = false;
            let placeWorkspace = true;
            if (live.out !== transfer.out) {
                try {
                    ok = compatMoveWindowToMonitor(win, targetMonitor) && ok;
                } catch (error) {
                    void error;
                    threw = true;
                }
                // A failed leg never reaches workspace placement.
                // After an accepted leg, recheck selector and pin.
                placeWorkspace = ok && !threw;
                if (placeWorkspace) {
                    try {
                        placeWorkspace = host.workspacesOnlyOnPrimary() === false && host.readLiveSticky(win) === false;
                    } catch (error) {
                        void error;
                        placeWorkspace = false;
                    }
                }
            }
            if (placeWorkspace && targetWs !== null) {
                try {
                    ok = compatChangeWindowWorkspace(win, targetWs) && ok;
                } catch (error) {
                    void error;
                    threw = true;
                }
            }
            let post: WorldMemberRef | null = null;
            try {
                const after = host.readLiveMembership(win);
                post = after === null ? null : memberRef(after.out, after.ws);
            } catch (error) {
                void error;
                post = null;
            }
            out.members.push({
                op: transfer.op,
                win: transfer.win,
                out: transfer.out,
                ws: transfer.ws,
                disposition: { kind: "called", setter: setterOf(ok, threw) },
                pre: ref,
                post,
                attemptMs: host.nowMs(),
            });
            continue;
        }
        // Primary-only pin safety: change_workspace unconditionally
        // unsticks a user-pinned window, and the pin is unobservable
        // while the window sits on a static secondary (sticky null).
        // So the move leads with move_to_monitor only, and
        // change_workspace runs solely once fresh live reads prove the
        // window on the proved primary target with sticky === false
        // (an unpinned window; unsticking it is a no-op). A static
        // secondary target never takes change_workspace at all: the
        // monitor move is the whole actuation there. The row emitted
        // below reports exactly the calls made this turn and the live
        // readback after them - an intermediate (primary, active)
        // landing or a not-yet-crossed readback rides as the honest
        // post, never a final receipt or a fake refusal.
        // Pre-move primary proof classifies the target as issued: a
        // target that was static when this turn began stays a
        // monitor-only move this turn even if roles flip during the
        // leg. The workspace leg additionally requires the fresh
        // post-move proof below, since roles can also flip away
        // while the leg lands.
        const targetWasProvedPrimary = preMovePrimary !== null && transfer.out === preMovePrimary;
        let called = false;
        let monitorLegCalled = false;
        let ok = true;
        let threw = false;
        let mid: { out: string; ws: string } | null = live;
        if (live.out !== transfer.out) {
            try {
                called = true;
                monitorLegCalled = true;
                ok = compatMoveWindowToMonitor(win, targetMonitor) && ok;
            } catch (error) {
                void error;
                called = true;
                monitorLegCalled = true;
                threw = true;
            }
            try {
                mid = host.readLiveMembership(win);
            } catch (error) {
                void error;
                mid = null;
            }
        }
        // Fresh primary proof after the monitor leg (or at decision
        // time when no leg ran): change_workspace is licensed only
        // when the target output is still the proved primary now.
        let postMovePrimary: string | null = null;
        try {
            postMovePrimary = host.primaryOutputId();
        } catch (error) {
            void error;
            postMovePrimary = null;
        }
        const targetStillProvedPrimary = postMovePrimary !== null && transfer.out === postMovePrimary;
        let freshSticky: boolean | null = null;
        const needsWorkspaceMove = targetWasProvedPrimary
            && targetStillProvedPrimary
            && mid !== null
            && mid.out === transfer.out
            && mid.ws !== targetNative;
        if (needsWorkspaceMove) {
            try {
                freshSticky = host.readLiveSticky(win);
            } catch (error) {
                void error;
                freshSticky = null;
            }
            // Same-primary workspace moves also require the
            // authorizing capture to have proved the pin readable
            // false (observed sticky === false): a stale reply or a
            // capture taken under another mode never licenses the
            // workspace leg on the live read alone. The accepted
            // same-turn crossing is the exception - its monitor leg
            // ran this turn, so the capture's secondary-side null is
            // unobservable provenance, and the fresh post-move reads
            // above are the proof.
            const authorizingPinOk = monitorLegCalled
                || observedByWin.get(transfer.win)?.alwaysOnAllWorkspaces === false;
            if (freshSticky === false && authorizingPinOk && targetWs !== null) {
                try {
                    called = true;
                    ok = compatChangeWindowWorkspace(win, targetWs) && ok;
                } catch (error) {
                    void error;
                    called = true;
                    threw = true;
                }
            }
        }
        if (!called) {
            // No native call was pin-safe this turn. A proved pin on
            // the primary (fresh sticky true, window already there)
            // refuses before the call and settles the flight at the
            // observed home with the pin intact; any other unreadable
            // or mismatched read holds silently for the next capture.
            if (needsWorkspaceMove && freshSticky === true) {
                out.members.push({
                    op: transfer.op,
                    win: transfer.win,
                    out: transfer.out,
                    ws: transfer.ws,
                    disposition: { kind: "refused-before-call" },
                    pre: null,
                    post: ref,
                    attemptMs: host.nowMs(),
                });
            }
            continue;
        }
        let post: WorldMemberRef | null = null;
        try {
            const after = host.readLiveMembership(win);
            post = after === null ? null : memberRef(after.out, after.ws);
        } catch (error) {
            void error;
            post = null;
        }
        out.members.push({
            op: transfer.op,
            win: transfer.win,
            out: transfer.out,
            ws: transfer.ws,
            disposition: { kind: "called", setter: setterOf(ok, threw) },
            pre: ref,
            post,
            attemptMs: host.nowMs(),
        });
    }

    applyFollowAndStandaloneViews(laneCtx, out);

    return out;
}

export function frameRectOf(win: WindowLike): { x: number; y: number; w: number; h: number } | null {
    return readFrameRect(win);
}
