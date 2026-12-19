// Latest-state actuation of a core WorldReply: mechanical execution only.
// Every setter is fenced by liveness, scope, authority, outcome, and
// fresh pre-call rechecks. Native workspace writes are M2 and never
// happen here: member transfers settle only as already-at-target or
// refused-before-call on an exact live read, and view changes hold
// silently. Frame/state wire rows exist only for actual calls (no
// fabricated no-call evidence); vetoes hold silently there. A spent
// state write voids that window's frame permission for this reply --
// the next capture re-permits from fresh facts. Overview visibility
// defers every write and requests a fresh capture instead of polling.

import type { WindowLike } from "gi://Meta";
import type {
    FocusCalledReason,
    FocusNoCallReason,
    FrameSetter,
    WorldArrivalBracket,
    WorldFrameAttempt,
    WorldMemberAttempt,
    WorldMemberRef,
    WorldFocusFeedback,
    WorldReply,
    WorldStateAttempt,
    WorldViewAttempt,
} from "../../ts/world-client/src/index";
import { compatMaximize, compatUnmaximize, readFrameRect } from "./compat";
import { silentLogger, type OmnitilerLogger } from "./log";
import { windowLivenessOk, type ObservedWindowFact } from "./observe";

export interface ApplyHost {
    readonly displayLastUserTime: () => number;
    readonly isStillListed: (win: WindowLike) => boolean;
    readonly overviewVisible: () => boolean;
    readonly readLiveFrame: (win: WindowLike) => { x: number; y: number; w: number; h: number } | null;
    readonly readLiveMembership: (win: WindowLike) => { out: string; ws: string } | null;
    readonly readLiveFullscreen: (win: WindowLike) => boolean | null;
    readonly readLiveMaximized: (win: WindowLike) => boolean | null;
    readonly readLiveSticky: (win: WindowLike) => boolean | null;
    readonly resolveWindow: (winId: string) => WindowLike | null;
    readonly focusedWinId: () => string | null;
    readonly inScope: (winId: string) => boolean;
    // Broker-clock stamp (canonical u64 from the bound session), never
    // wall time.
    readonly nowMs: () => string;
    readonly nextFrameAttemptId: () => string;
    readonly log?: OmnitilerLogger;
}

export interface ApplyOutcome {
    deferredOverview: boolean;
    stopped: boolean;
    focusFeedback: WorldFocusFeedback | null;
    frames: WorldFrameAttempt[];
    members: WorldMemberAttempt[];
    views: WorldViewAttempt[];
    states: WorldStateAttempt[];
}

function setterOf(ok: boolean, threw: boolean): FrameSetter {
    return threw ? "threw" : ok ? "accepted" : "refused";
}

function memberRef(out: string, ws: string): WorldMemberRef {
    return { kind: "native", out, ws };
}

function readStateReason(property: string): FocusCalledReason {
    void property;
    return "";
}

export function applyWorldReply(
    host: ApplyHost,
    reply: WorldReply,
    observedByWin: ReadonlyMap<string, ObservedWindowFact>,
    scopeActive: boolean,
): ApplyOutcome {
    const log: OmnitilerLogger = host.log ?? silentLogger;
    const out: ApplyOutcome = { deferredOverview: false, stopped: false, focusFeedback: null, frames: [], members: [], views: [], states: [] };

    try {
        if (host.overviewVisible()) {
            out.deferredOverview = true;
            log.debug("apply deferred: overview visible");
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

    const focusRequest = reply.focusRequest;
    if (focusRequest !== null) {
        const targetId = focusRequest.target;
        let pre: string | null = null;
        try {
            pre = host.focusedWinId();
        } catch (error) {
            void error;
            pre = null;
        }
        const win = resolveLive(targetId);
        const observedRow = reply.windows.find((w) => w.win === targetId);
        let noCallReason: FocusNoCallReason | null = null;
        let called = false;
        let setter: FrameSetter = "refused";
        let post: string | null = null;
        let arrival: WorldArrivalBracket[] = [];
        if (win === null) {
            noCallReason = "focus-identity-stale";
        } else if (observedByWin.get(targetId) === undefined || observedRow === undefined) {
            noCallReason = "focus-identity-stale";
        } else if (!host.inScope(targetId)) {
            noCallReason = "focus-identity-stale";
        } else if (pre !== null && pre === targetId) {
            noCallReason = "focus-no-reason";
        } else {
            let fullscreen: boolean | null = null;
            let minimized: boolean | null = null;
            try {
                fullscreen = host.readLiveFullscreen(win);
                minimized = win.minimized === true ? true : win.minimized === false ? false : null;
            } catch (error) {
                void error;
                fullscreen = null;
                minimized = null;
            }
            // afterShown requests arrival proof (shown/suppression
            // bracketing) this host cannot produce on Wayland: never
            // invent a bracket, spend a truthful no-call instead.
            if (focusRequest.afterShown !== null) {
                noCallReason = "focus-show-blocked";
            }
            if (noCallReason === null && fullscreen === true) {
                noCallReason = "focus-fullscreen";
            }
            if (noCallReason === null && minimized === true) {
                noCallReason = "focus-show-blocked";
            }
            if (noCallReason === null) {
                let threw = false;
                try {
                    win.activate(host.displayLastUserTime());
                    called = true;
                    setter = "accepted";
                } catch (error) {
                    void error;
                    threw = true;
                    called = true;
                    setter = setterOf(false, threw);
                }
                try {
                    post = host.focusedWinId();
                } catch (error) {
                    void error;
                    post = null;
                }
                if (!threw && !called) {
                    noCallReason = "focus-native-refused";
                }
            }
        }
        if (called) {
            const reason: FocusCalledReason = setter === "refused" ? "native-refused" : readStateReason("");
            out.focusFeedback = {
                id: focusRequest.id,
                target: targetId,
                rev: focusRequest.rev,
                disposition: { kind: "called", setter },
                reason,
                pre,
                post,
                foregroundProven: post === targetId,
                arrival,
                attemptMs: host.nowMs(),
            };
        } else {
            const reason: FocusNoCallReason = noCallReason ?? "focus-superseded";
            out.focusFeedback = {
                id: focusRequest.id,
                target: targetId,
                rev: focusRequest.rev,
                disposition: { kind: "not-called", reason },
                pre,
                post: pre,
                foregroundProven: pre === targetId,
                arrival,
                attemptMs: host.nowMs(),
            };
        }
    }

    const stateSpent = new Set<string>();
    for (const row of reply.windows) {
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
            let liveNow: boolean | null = null;
            try {
                if (stateTarget.property === "fullscreen") {
                    liveNow = host.readLiveFullscreen(win);
                } else if (stateTarget.property === "maximized") {
                    liveNow = host.readLiveMaximized(win);
                } else if (stateTarget.property === "sticky") {
                    liveNow = host.readLiveSticky(win);
                }
            } catch (error) {
                void error;
                continue;
            }
            if (liveNow === stateTarget.value) {
                continue;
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
            stateSpent.add(row.win);
        }
        if (row.frame !== null && row.frame_auth === "controlled" && row.frame_hold === "" && !stateSpent.has(row.win)) {
            const liveNow = host.readLiveFrame(win);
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
                if (fs === true || observed.fullScreen) {
                    veto = true;
                }
                if (win.minimized === true || observed.minimized) {
                    veto = true;
                }
                if (liveNow.x !== observed.rect.x || liveNow.y !== observed.rect.y || liveNow.w !== observed.rect.w || liveNow.h !== observed.rect.h) {
                    veto = true;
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
                    log.debug(`frame already-at-target ${row.win}`);
                    veto = true;
                }
                let threw = false;
                let ok = false;
                let readback: [number, number, number, number] | null = null;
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
                        readback = after === null ? null : [after.x, after.y, after.w, after.h];
                    } catch (error) {
                        void error;
                        readback = null;
                    }
                }
                if (!veto) {
                    out.frames.push({
                        win: row.win,
                        target: [target[0], target[1], target[2], target[3]],
                        disposition: { kind: "called", setter: setterOf(ok, threw) },
                        readback,
                        dpiBefore: null,
                        dpiAfter: null,
                        attemptId: host.nextFrameAttemptId(),
                        attemptMs: host.nowMs(),
                        purpose: row.frame_op !== "" ? { kind: "float-placement", op: row.frame_op, pre } : { kind: "layout" },
                    });
                }
            } else {
                log.debug(`frame veto ${row.win}`);
            }
        }
    }

    // Member transfers: native workspace writes are M2, so no setter
    // is ever called here. Feedback exists only on an exact live read:
    // already-at-target when the live membership equals the target,
    // else refused-before-call with only the exact live post read.
    // Without an exact read the transfer holds silently (no row).
    for (const transfer of reply.transfers) {
        if (transfer.kind !== "window") {
            continue;
        }
        const win = resolveLive(transfer.win);
        if (win === null) {
            continue;
        }
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative === "") {
            continue;
        }
        const live = host.readLiveMembership(win);
        if (live === null) {
            continue;
        }
        const ref = memberRef(live.out, live.ws);
        const atTarget = live.out === transfer.out && live.ws === targetNative;
        out.members.push({
            op: transfer.op,
            win: transfer.win,
            out: transfer.out,
            ws: transfer.ws,
            disposition: atTarget ? { kind: "already-at-target" } : { kind: "refused-before-call" },
            pre: atTarget ? ref : null,
            post: ref,
            attemptMs: host.nowMs(),
        });
    }
    // View changes (workspace activation) are likewise M2: no setter,
    // and the view lane carries only actual calls, so it stays empty.

    return out;
}

export function frameRectOf(win: WindowLike): { x: number; y: number; w: number; h: number } | null {
    return readFrameRect(win);
}

