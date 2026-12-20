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
    WorldCreationAttempt,
    WorldVisibilitySample,
    WorldAfterShown,
} from "../../ts/world-client/src/index";
import { compareU64, isCanonicalU64 } from "../../ts/world-client/src/index";
import { compatActivateWorkspace, compatChangeWindowWorkspace, compatMaximize, compatMoveWindowToMonitor, compatUnmaximize, readFrameRect } from "./compat";
import { silentLogger, type OmnitilerLogger } from "./log";
import { stableSequenceId, windowLivenessOk, type ObservedWindowFact } from "./observe";

export interface ApplyHost {
    readonly displayLastUserTime: () => number;
    readonly isStillListed: (win: WindowLike) => boolean;
    readonly overviewVisible: () => boolean;
    readonly readLiveFrame: (win: WindowLike) => { x: number; y: number; w: number; h: number } | null;
    readonly readLiveMembership: (win: WindowLike) => { out: string; ws: string } | null;
    readonly readLiveFullscreen: (win: WindowLike) => boolean | null;
    readonly readLiveMaximized: (win: WindowLike) => boolean | null;
    readonly readLiveSticky: (win: WindowLike) => boolean | null;
    // Fresh-roster resolution by lifetime native id: the only license
    // to touch a workspace object is membership in the roster
    // enumerated for this apply; unresolved ids return null.
    readonly resolveWorkspaceByNativeId: (nativeId: string) => WorkspaceLike | null;
    readonly readLiveView: () => { out: string; ws: string } | null;
    readonly primaryOutputId: () => string | null;
    // Tri-state selector read: null means unreadable. Callers treat
    // null (and throws) as the restrictive primary-only reading at
    // restrictive gates, and require a positive true to relax the
    // empty-bind / unresolved-workspace gates for a static target.
    readonly workspacesOnlyOnPrimary: () => boolean | null;
    readonly monitorIndexOfOut: (out: string) => number | null;
    readonly nativeDynamicRoster: () => boolean;
    readonly inventoryComplete: () => boolean;
    readonly creationSpent: (op: string) => boolean;
    // Fresh roster ids (lifetime namespace) or null when unreadable.
    readonly rosterNativeIds: () => string[] | null;
    // Static-roster actuation: null/false when the setter is absent;
    // a throwing setter propagates to the caller.
    readonly createNativeWorkspace: () => WorkspaceLike | null;
    readonly removeNativeWorkspace: (ws: WorkspaceLike) => boolean;
    // Fresh occupant count on that workspace across every output,
    // or null when unreadable (unknown occupancy keeps).
    readonly workspaceWindowCount: (ws: WorkspaceLike) => number | null;
    readonly resolveWindow: (winId: string) => WindowLike | null;
    readonly focusedWinId: () => string | null;
    // Proved focus-follows-cursor lane: the host setting is
    // desired AND accepted by core. Absent or throwing reads as
    // unproved. Only hover-cause requests consult it; every other
    // cause (explicit commands included) actuates regardless.
    readonly focusFollowsCursorProved?: () => boolean;
    readonly inScope: (winId: string) => boolean;
    // Broker-clock stamp (canonical u64 from the bound session), never
    // wall time.
    readonly nowMs: () => string;
    readonly nextFrameAttemptId: () => string;
    // Follow-view spend-once fence (optional; absent reads as
    // undispatched): production arms the op before the native
    // activation so a refused/threw/async view write never
    // re-activates under the same retained operation, mirroring
    // KWin's dispatchedOps. Cleared with the generation.
    readonly viewDispatched?: (op: string) => boolean;
    readonly markViewDispatched?: (op: string) => void;
    // Retire dispatched ops core no longer publishes (see the prune
    // in applyWorldReply); absent reads as retain-to-generation-end.
    readonly pruneViewDispatched?: (transfers: WorldReply["transfers"]) => void;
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
    creations: WorldCreationAttempt[];
    deferredCreations: DeferredCreationAttempt[];
}

// A creation whose same-turn post-call roster readback was
// unavailable: preserved locally and completed once against the
// first later full roster readback (uncorrelated), never fabricated.
export interface DeferredCreationAttempt {
    readonly op: string;
    readonly ws: string;
    readonly out: string;
    readonly setter: FrameSetter;
    readonly before: string[];
    readonly attemptMs: string;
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
    const out: ApplyOutcome = { deferredOverview: false, stopped: false, focusFeedback: null, frames: [], members: [], views: [], states: [], creations: [], deferredCreations: [] };

    // Bound dispatched-op retention to live operations, before and
    // independent of the overview veto below: retention depends only
    // on publication completeness, never on actuation. Production
    // only reaches apply on a fresh ready non-stale publication
    // (the capture loop gates both), where transfers projects every
    // retained window flight - held and follow-stripped alike; only
    // a static standalone view is omitted. An op absent there has
    // settled or been superseded and is never republished
    // (operation ids are not reused), so its spend-once guard
    // retires. Flights temporarily omitted from incomplete or stale
    // replies never reach apply, so omission alone never prunes.
    try {
        host.pruneViewDispatched?.(reply.transfers);
    } catch (error) {
        void error;
    }
    try {
        if (host.overviewVisible()) {
            out.deferredOverview = true;
            log.debug("event=apply-deferred-overview-visible");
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

    // Shared live-view proof for one (output, native workspace) pair,
    // used by the afterShown scope/bracket checks and the follow lane.
    // The primary-labelled readLiveView can only name its own output, so
    // per-scope proof follows the GNOME workspace model instead: a
    // proved static secondary (selector positively true, output not the
    // proved primary) always shows its sole logical workspace; under a
    // positively read all-outputs selector every output shares the one
    // global active native; under the restrictive reading (true or
    // unreadable) only the primary-labelled read proves, for its own
    // output only. Unreadable reads never prove.
    const liveScopeShows = (out: string, native: string | null): boolean => {
        let selector: boolean | null = null;
        let primary: string | null = null;
        try {
            selector = host.workspacesOnlyOnPrimary();
        } catch (error) {
            void error;
            selector = null;
        }
        try {
            primary = host.primaryOutputId();
        } catch (error) {
            void error;
            primary = null;
        }
        if (selector === true && primary !== null && out !== primary) {
            return true;
        }
        if (native === null || native === "") {
            return false;
        }
        let view: { out: string; ws: string } | null = null;
        try {
            view = host.readLiveView();
        } catch (error) {
            void error;
            view = null;
        }
        if (view === null) {
            return false;
        }
        if (selector === false) {
            return view.ws === native;
        }
        return view.out === out && view.ws === native;
    };

    const isStaticSecondary = (out: string): boolean => {
        try {
            const primary = host.primaryOutputId();
            return host.workspacesOnlyOnPrimary() === true && primary !== null && out !== primary;
        } catch (error) {
            void error;
            return false;
        }
    };

    // Genuine arrival brackets, KWin-shaped: core proves a spent
    // afterShown focus only from before/after visibility samples
    // bracketing the member's live home/frame reads at the reply
    // watermark, so an empty arrival could never settle proven.
    // Lifetime binds the listed ref to the subject's own stable id;
    // visible is true only on a positive shown witness (not
    // minimized/host-hidden and homed on the showing workspace),
    // false only on proven minimized/host-hidden, else null.
    const bracketObs: string | null = isCanonicalU64(reply.obs) ? reply.obs : null;
    const sampleVisibility = (winId: string, win: WindowLike): WorldVisibilitySample | null => {
        if (bracketObs === null) {
            return null;
        }
        let listed: boolean | null = null;
        try {
            listed = host.isStillListed(win);
        } catch (error) {
            void error;
            listed = null;
        }
        const selfId = stableSequenceId(win);
        let lifetimeMatched: boolean | null = null;
        if (listed === null) {
            lifetimeMatched = null;
        } else if (!listed) {
            lifetimeMatched = false;
        } else {
            lifetimeMatched = selfId === null ? null : selfId === winId;
        }
        let minimized: boolean | null = null;
        let hostHidden: boolean | null = null;
        try {
            minimized = win.minimized === true ? true : win.minimized === false ? false : null;
        } catch (error) {
            void error;
            minimized = null;
        }
        try {
            hostHidden = typeof win.is_hidden === "function"
                ? (win.is_hidden() === true ? true : win.is_hidden() === false ? false : null)
                : null;
        } catch (error) {
            void error;
            hostHidden = null;
        }
        let visible: boolean | null = null;
        if (minimized === true || hostHidden === true) {
            visible = false;
        } else if (minimized === false && hostHidden === false) {
            let home: { out: string; ws: string } | null = null;
            try {
                home = host.readLiveMembership(win);
            } catch (error) {
                void error;
                home = null;
            }
            if (home !== null && liveScopeShows(home.out, home.ws)) {
                visible = true;
            }
        }
        return {
            obs: bracketObs,
            lifetimeMatched,
            visible,
            suppressionOwned: false,
            minimized,
            hostHidden,
        };
    };

    const sampleBracket = (winId: string, win: WindowLike): WorldArrivalBracket | null => {
        if (bracketObs === null) {
            return null;
        }
        const before = sampleVisibility(winId, win);
        if (before === null) {
            return null;
        }
        let home: { out: string; ws: string } | null = null;
        try {
            const live = host.readLiveMembership(win);
            home = live !== null && live.out !== "" && live.ws !== "" ? { out: live.out, ws: live.ws } : null;
        } catch (error) {
            void error;
            home = null;
        }
        let frame: [number, number, number, number] | null = null;
        try {
            const live = host.readLiveFrame(win);
            frame = live !== null
                && Number.isInteger(live.x) && Number.isInteger(live.y)
                && Number.isInteger(live.w) && Number.isInteger(live.h)
                ? [live.x, live.y, live.w, live.h]
                : null;
        } catch (error) {
            void error;
            frame = null;
        }
        const after = sampleVisibility(winId, win);
        if (after === null) {
            return null;
        }
        return { win: winId, obs: bracketObs, before, home, frame, after };
    };
    // Selection readiness for one focus request carrying frozen
    // afterShown dependencies, judged before any focus spend: only
    // the frozen projection proves, sampled through genuine brackets
    // at this reply's watermark. Anything merely absent, stale, or
    // unreadable defers (not-ready): the envelope stays unspent with
    // no feedback row, so a later capture reevaluates the same id and
    // sibling actuation proceeds this turn. A member homed in a
    // departing scope defers; departing scopes themselves prove
    // nothing (an echo still naming them is the expected lag).
    const checkSelectionReady = (
        after: WorldAfterShown,
    ): { status: "proven" | "not-ready"; arrival: WorldArrivalBracket[] } => {
        const notReady = { status: "not-ready" as const, arrival: [] as WorldArrivalBracket[] };
        if (bracketObs === null || !isCanonicalU64(after.obs) || compareU64(reply.obs, after.obs) < 0) {
            return notReady;
        }
        const arrival: WorldArrivalBracket[] = [];
        for (const member of after.members) {
            if (after.departing.some((s) => s.out === member.out && s.ws === member.ws)) {
                return notReady;
            }
            const win = resolveLive(member.win);
            const row = reply.workspaces.find((w) => w.id === member.ws && w.out === member.out);
            if (win === null || row === undefined) {
                return notReady;
            }
            const bracket = sampleBracket(member.win, win);
            if (bracket === null) {
                return notReady;
            }
            const native = row.bind !== "" ? row.bind : null;
            const staticScope = isStaticSecondary(member.out);
            if (bracket.home === null || bracket.home.out !== member.out
                || (!staticScope && (native === null || bracket.home.ws !== native))) {
                return notReady;
            }
            if (member.frame === null) {
                if (bracket.frame === null) {
                    return notReady;
                }
            } else if (bracket.frame === null
                || bracket.frame[0] !== member.frame[0] || bracket.frame[1] !== member.frame[1]
                || bracket.frame[2] !== member.frame[2] || bracket.frame[3] !== member.frame[3]) {
                return notReady;
            }
            if (bracket.before.lifetimeMatched !== true || bracket.before.minimized !== false
                || bracket.before.hostHidden !== false || bracket.before.visible !== true
                || bracket.after.lifetimeMatched !== true || bracket.after.minimized !== false
                || bracket.after.hostHidden !== false || bracket.after.visible !== true) {
                return notReady;
            }
            arrival.push(bracket);
        }
        for (const scope of [...after.views, ...after.selected]) {
            const row = reply.workspaces.find((w) => w.id === scope.ws && w.out === scope.out);
            if (row === undefined) {
                return notReady;
            }
            if (!liveScopeShows(scope.out, row.bind !== "" ? row.bind : null)) {
                return notReady;
            }
        }
        return { status: "proven", arrival };
    };

    const focusRequest = reply.focusRequest;
    let provenArrival: WorldArrivalBracket[] = [];
    let focusDeferred = false;
    if (focusRequest !== null && focusRequest.afterShown !== null) {
        const ready = checkSelectionReady(focusRequest.afterShown);
        if (ready.status === "proven") {
            provenArrival = ready.arrival;
        } else {
            focusDeferred = true;
        }
    }
    if (focusRequest !== null && !focusDeferred) {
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
        let arrival: WorldArrivalBracket[] = provenArrival;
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
            // A proven afterShown spends through the ordinary gates
            // below riding the genuine brackets sampled above; core
            // settles arrival from those facts, never from the setter.
            // Hover fence: a retained focus-follows-cursor request
            // is only as live as the host lane that minted it. Core
            // revalidates its retained request against game,
            // gesture, and domain fences but not against the FFC
            // setting or cursor evidence, so when the lane is
            // disabled or its publication unproved the request is
            // superseded here - a truthful not-called terminal
            // that retires the id while sibling actuation in this
            // reply proceeds untouched.
            if (noCallReason === null && focusRequest.cause === "focus-follows-cursor") {
                let proved = false;
                try {
                    proved = host.focusFollowsCursorProved?.() === true;
                } catch (error) {
                    void error;
                    proved = false;
                }
                if (!proved) {
                    noCallReason = "focus-superseded";
                }
            }
            // Gaming fence: automatic focus never targets a live or
            // previously observed fullscreen window, nor an unknown
            // fullscreen read. A currently known fullscreen target may
            // be focused only on an explicit command (arrival/scope
            // gates above still apply); unknown stays vetoed for
            // every cause.
            const explicitCommand = focusRequest.cause === "explicit-command";
            const observedFullscreen = observedByWin.get(targetId)?.fullScreen === true;
            if (noCallReason === null && fullscreen === null) {
                noCallReason = "focus-fullscreen";
            }
            if (noCallReason === null && fullscreen === true && !explicitCommand) {
                noCallReason = "focus-fullscreen";
            }
            if (noCallReason === null && !explicitCommand && observedFullscreen) {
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
                if (liveMaximized !== false || observed.maximized === true) {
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
                    log.debug(`event=frame-already-at-target win=${row.win}`);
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
                log.debug(`event=frame-veto win=${row.win}`);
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

    // Member transfers: feedback exists only on an exact live read.
    // Already-at-target spends without a call; otherwise the target
    // workspace object and monitor must roster-resolve before any
    // setter runs (called rows carry exact pre/post live refs, post
    // null when unreadable). An unresolvable target refuses before
    // the call with only the exact live post read. Without an exact
    // live read the transfer holds silently (no row).
    for (const transfer of reply.transfers) {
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

    // Follow views: a send-follow window transfer carries its view
    // switch on the same operation (core mints no kind:"view"
    // transfer for it; the frozen afterShown selection owns the
    // obligation). Once the member proves homed at the translated
    // target, switch the view under that operation with the same
    // proved-primary gate as the view lane below; an already-showing
    // target needs no write and no row. A superseded outputs.view
    // fence and a spend-once dispatched guard bound retries to one
    // native write per operation per generation. Every other fence
    // failure holds silently for the next capture.
    for (const transfer of reply.transfers) {
        if (transfer.kind !== "window" || transfer.follow !== true || transfer.held === true) {
            continue;
        }
        if (reply.transfers.some((t) => t.kind === "view" && t.out === transfer.out && t.ws === transfer.ws)) {
            continue;
        }
        // Superseded-target fence: only a follow whose transfer
        // target is still the reply's current logical view for the
        // output may switch it; a retained flight published after
        // its binding moved on never reasserts the old view.
        const outRow = reply.outputs.find((o) => o.out === transfer.out);
        if (outRow === undefined || outRow.view !== transfer.ws) {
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
        let primaryOnly = false;
        let primaryOut: string | null = null;
        try {
            primaryOnly = host.workspacesOnlyOnPrimary() !== false;
            primaryOut = host.primaryOutputId();
        } catch (error) {
            void error;
            continue;
        }
        if (primaryOnly && (primaryOut === null || transfer.out !== primaryOut)) {
            continue;
        }
        let home: { out: string; ws: string } | null = null;
        try {
            home = host.readLiveMembership(win);
        } catch (error) {
            void error;
            home = null;
        }
        if (home === null || home.out !== transfer.out || home.ws !== targetNative) {
            continue;
        }
        let view: { out: string; ws: string } | null = null;
        try {
            view = host.readLiveView();
        } catch (error) {
            void error;
            view = null;
        }
        if (liveScopeShows(transfer.out, targetNative)) {
            continue;
        }
        // Spend-once (bounded retry): an op already dispatched this
        // generation never re-activates, so a refused/threw/async
        // landing cannot fight a user switch-back turn after turn.
        // An unreadable dispatch read holds silently, never writes.
        let alreadyDispatched = false;
        try {
            alreadyDispatched = host.viewDispatched?.(transfer.op) === true;
        } catch (error) {
            void error;
            continue;
        }
        if (alreadyDispatched) {
            continue;
        }
        let targetWs: WorkspaceLike | null = null;
        try {
            targetWs = host.resolveWorkspaceByNativeId(targetNative);
        } catch (error) {
            void error;
            targetWs = null;
        }
        if (targetWs === null) {
            continue;
        }
        try {
            host.markViewDispatched?.(transfer.op);
        } catch (error) {
            void error;
        }
        const preRef = view === null ? null : { kind: "native" as const, out: view.out, ws: view.ws };
        let ok = false;
        let threw = false;
        try {
            ok = compatActivateWorkspace(targetWs, host.displayLastUserTime());
        } catch (error) {
            void error;
            threw = true;
        }
        let postRef: { kind: "native"; out: string; ws: string } | null = null;
        try {
            const after = host.readLiveView();
            postRef = after === null ? null : { kind: "native" as const, out: after.out, ws: after.ws };
        } catch (error) {
            void error;
            postRef = null;
        }
        out.views.push({
            op: transfer.op,
            out: transfer.out,
            ws: transfer.ws,
            disposition: { kind: "called", setter: setterOf(ok, threw) },
            pre: preRef,
            post: postRef,
            base: preRef,
            attemptMs: host.nowMs(),
        });
    }

    // View changes: the view lane carries only actual activations, so
    // every fence failure holds silently (no row). Under
    // workspaces-only-on-primary only the proved primary output may
    // activate; a static secondary (or an unproved primary) never
    // switches the view. Overview visibility already deferred the
    // whole apply above.
    for (const transfer of reply.transfers) {
        if (transfer.kind !== "view") {
            continue;
        }
        let primaryOnly = false;
        let primaryOut: string | null = null;
        try {
            // Unreadable (null) reads as primary-only: only the
            // proved primary output may activate the view.
            primaryOnly = host.workspacesOnlyOnPrimary() !== false;
            primaryOut = host.primaryOutputId();
        } catch (error) {
            void error;
            continue;
        }
        if (primaryOnly && (primaryOut === null || transfer.out !== primaryOut)) {
            continue;
        }
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative === "") {
            continue;
        }
        let targetWs: WorkspaceLike | null = null;
        try {
            targetWs = host.resolveWorkspaceByNativeId(targetNative);
        } catch (error) {
            void error;
            targetWs = null;
        }
        if (targetWs === null) {
            continue;
        }
        let pre: { out: string; ws: string } | null = null;
        try {
            pre = host.readLiveView();
        } catch (error) {
            void error;
            pre = null;
        }
        const preRef = pre === null ? null : { kind: "native" as const, out: pre.out, ws: pre.ws };
        let ok = false;
        let threw = false;
        try {
            ok = compatActivateWorkspace(targetWs, host.displayLastUserTime());
        } catch (error) {
            void error;
            threw = true;
        }
        let postRef: { kind: "native"; out: string; ws: string } | null = null;
        try {
            const after = host.readLiveView();
            postRef = after === null ? null : { kind: "native" as const, out: after.out, ws: after.ws };
        } catch (error) {
            void error;
            postRef = null;
        }
        out.views.push({
            op: transfer.op,
            out: transfer.out,
            ws: transfer.ws,
            disposition: { kind: "called", setter: setterOf(ok, threw) },
            pre: preRef,
            post: postRef,
            base: preRef,
            attemptMs: host.nowMs(),
        });
    }

    return out;
}

export function frameRectOf(win: WindowLike): { x: number; y: number; w: number; h: number } | null {
    return readFrameRect(win);
}
