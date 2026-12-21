// Selection / focus / view lane extracted from apply.ts (N3 split):
// frozen afterShown readiness, the one-shot focus spend, follow views
// (including held and post-retirement arrival), and standalone view
// activations. Frame/state/member lanes stay in apply.ts. Shared
// helpers and the resolveLive closure arrive via SelectionLaneContext
// so ordering inside applyWorldReply is unchanged.

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type {
    FocusCalledReason,
    FocusNoCallReason,
    FrameSetter,
    WorldAfterShown,
    WorldArrivalBracket,
    WorldReply,
    WorldVisibilitySample,
} from "../../ts/world-client/src/index";
import { compareU64, isCanonicalU64 } from "../../ts/world-client/src/index";
import { compatActivateWorkspace, readRawHidden } from "./compat";
import { stableSequenceId, type ObservedWindowFact } from "./observe";
import type { ApplyHost, ApplyOutcome } from "./apply-lane-types";

export interface SelectionLaneContext {
    readonly host: ApplyHost;
    readonly reply: WorldReply;
    readonly observedByWin: ReadonlyMap<string, ObservedWindowFact>;
    readonly resolveLive: (winId: string) => WindowLike | null;
    readonly setterOf: (ok: boolean, threw: boolean) => FrameSetter;
}


// A genuine arrival bracket home for one frozen member, or null when
// the member is not homed at its frozen target through the reply's
// own binding. Host-owned proof demands the native home explicitly
// (matching core's prove_selection_arrival matches_native gate): an
// empty or mismatched bind never proves, static scope included.
function homedArrivalBracket(
    ctx: SelectionLaneContext,
    member: WorldAfterShown["members"][number],
): { out: string; ws: string } | null {
    const { host, reply } = ctx;
    const win = ctx.resolveLive(member.win);
    const row = reply.workspaces.find((w) => w.id === member.ws && w.out === member.out);
    if (win === null || row === undefined) {
        return null;
    }
    const native = row.bind !== "" ? row.bind : null;
    if (native === null) {
        return null;
    }
    let home: { out: string; ws: string } | null = null;
    try {
        home = host.readLiveMembership(win);
    } catch (error) {
        void error;
        home = null;
    }
    if (home === null || home.out !== member.out || home.ws !== native) {
        return null;
    }
    return { out: home.out, ws: home.ws };
}

// Post-retirement follow candidate from the frozen selection: every
// frozen member proves homed at its frozen target (native home
// explicit), outputs.view still names one of the frozen views, and
// no kind:"view" transfer covers it. The caller applies the
// proved-primary gate and spend-once fence; this helper only judges
// the frozen homing facts.
function postRetirementFollowCandidate(
    ctx: SelectionLaneContext,
    eligibleScope: (out: string, ws: string) => boolean,
): { op: string; out: string; ws: string } | null {
    const { reply } = ctx;
    const after = reply.focusRequest?.afterShown;
    if (after === null || after === undefined || after.op === "") {
        return null;
    }
    if (!isCanonicalU64(after.obs) || !isCanonicalU64(reply.obs) || compareU64(reply.obs, after.obs) < 0) {
        return null;
    }
    if (after.members.length === 0) {
        return null;
    }
    for (const member of after.members) {
        if (after.departing.some((s) => s.out === member.out && s.ws === member.ws)) {
            return null;
        }
        if (homedArrivalBracket(ctx, member) === null) {
            return null;
        }
    }
    // Distinct from the live-flight path: while a same-op Window
    // flight is still published (follow, non-follow, or superseded),
    // the follow lane above owns or intentionally drops it; the
    // frozen fallback must never resurrect it.
    if (reply.transfers.some((t) => t.kind === "window" && t.op === after.op)) {
        return null;
    }
    const view = after.views.find((scope) => {
        const outRow = reply.outputs.find((o) => o.out === scope.out);
        return outRow !== undefined && outRow.view === scope.ws && eligibleScope(scope.out, scope.ws);
    });
    if (view === undefined) {
        return null;
    }
    if (reply.transfers.some((t) => t.kind === "view" && t.out === view.out && t.ws === view.ws)) {
        return null;
    }
    return { op: after.op, out: view.out, ws: view.ws };
}

// Shared view-ref labelling: readLiveView always stamps the proved
// primary output, but under a positively read all-outputs selector
// the one global active native belongs to every output, so refs for
// a secondary target carry transfer.out (core's effective_view_pre/
// post reject refs whose output disagrees with the target output).
function viewRefFor(
    view: { out: string; ws: string } | null,
    targetOut: string,
    selector: boolean | null,
): { kind: "native"; out: string; ws: string } | null {
    if (view === null) {
        return null;
    }
    return { kind: "native", out: selector === false ? targetOut : view.out, ws: view.ws };
}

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
function liveScopeShows(host: ApplyHost, out: string, native: string | null): boolean {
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
}

function makeSelectionLane(ctx: SelectionLaneContext) {
    const { host, reply } = ctx;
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
        try {
            const value = win.minimized;
            minimized = typeof value === "boolean" ? value : null;
        } catch (error) {
            void error;
        }
        const hostHidden = readRawHidden(win);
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
            if (home !== null && liveScopeShows(host, home.out, home.ws)) {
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
        targetId: string,
    ): { status: "proven" | "not-ready"; arrival: WorldArrivalBracket[] } => {
        const notReady = { status: "not-ready" as const, arrival: [] as WorldArrivalBracket[] };
        if (bracketObs === null || !isCanonicalU64(after.obs) || compareU64(reply.obs, after.obs) < 0) {
            return notReady;
        }
        // Receipt-predicate parity with core's prove_selection_arrival
        // and the host-owned target-membership invariant in feedback:
        // zero frozen members prove nothing, and a frozen set that
        // omits its own focus target never settles arrival-ready.
        if (after.members.length === 0) {
            return notReady;
        }
        if (!after.members.some((member) => member.win === targetId)) {
            return notReady;
        }
        const arrival: WorldArrivalBracket[] = [];
        for (const member of after.members) {
            if (after.departing.some((s) => s.out === member.out && s.ws === member.ws)) {
                return notReady;
            }
            const win = ctx.resolveLive(member.win);
            const row = reply.workspaces.find((w) => w.id === member.ws && w.out === member.out);
            if (win === null || row === undefined) {
                return notReady;
            }
            const bracket = sampleBracket(member.win, win);
            if (bracket === null) {
                return notReady;
            }
            const native = row.bind !== "" ? row.bind : null;
            if (bracket.home === null || bracket.home.out !== member.out
                || native === null || bracket.home.ws !== native) {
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
            if (!liveScopeShows(host, scope.out, row.bind !== "" ? row.bind : null)) {
                return notReady;
            }
        }
        return { status: "proven", arrival };
    };

    return { checkSelectionReady };
}

export function spendFocusRequest(ctx: SelectionLaneContext, out: ApplyOutcome): void {
    const { host, reply, observedByWin } = ctx;
    const lane = makeSelectionLane(ctx);
    const focusRequest = reply.focusRequest;
    let provenArrival: WorldArrivalBracket[] = [];
    let focusDeferred = false;
    if (focusRequest !== null && focusRequest.afterShown !== null) {
        const ready = lane.checkSelectionReady(focusRequest.afterShown, focusRequest.target);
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
        const win = ctx.resolveLive(targetId);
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
            } catch (error) {
                void error;
            }
            try {
                const value = win.minimized;
                minimized = typeof value === "boolean" ? value : null;
            } catch (error) {
                void error;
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
            if (noCallReason === null && minimized !== false) {
                noCallReason = "focus-show-blocked";
            }
            // Ordinary activation can switch workspaces. Require
            // fresh raw showability and home proof unless the
            // afterShown bracket already established them.
            if (noCallReason === null && focusRequest.afterShown === null) {
                if (minimized !== false || readRawHidden(win) !== false) {
                    noCallReason = "focus-show-blocked";
                } else {
                    let home: { out: string; ws: string } | null = null;
                    try {
                        home = host.readLiveMembership(win);
                    } catch (error) {
                        void error;
                        home = null;
                    }
                    if (home === null || !liveScopeShows(host, home.out, home.ws)) {
                        noCallReason = "focus-show-blocked";
                    }
                }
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
                    setter = ctx.setterOf(false, threw);
                }
                try {
                    post = host.focusedWinId();
                } catch (error) {
                    void error;
                    post = null;
                }
            }
        }
        if (called) {
            const reason: FocusCalledReason = setter === "refused" ? "native-refused" : "";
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
}

export function applyFollowAndStandaloneViews(ctx: SelectionLaneContext, out: ApplyOutcome): void {
    const { host, reply } = ctx;

    // One shared dispatch for every view activation (follow,
    // post-retirement follow, standalone): sample the selector and
    // the proved primary live at this dispatch point, apply the
    // proved-primary gate, arm the spend-once guard where the lane
    // carries one, activate, and read back once. The selector
    // sampled here labels both pre and post refs, so a mid-turn
    // selector flip cannot split the pair. Callers own target
    // resolution and fences; this helper owns only the native
    // write and its row.
    const dispatchView = (req: {
        op: string;
        out: string;
        ws: string;
        targetNative: string;
        spendOnce: boolean;
    }): boolean => {
        let selector: boolean | null = null;
        let primaryOut: string | null = null;
        let readsOk = true;
        try {
            selector = host.workspacesOnlyOnPrimary();
            primaryOut = host.primaryOutputId();
        } catch (error) {
            void error;
            readsOk = false;
        }
        if (!readsOk) {
            return false;
        }
        const primaryOnly = selector !== false;
        if (primaryOnly && (primaryOut === null || req.out !== primaryOut)) {
            return false;
        }
        let targetWs: WorkspaceLike | null = null;
        try {
            targetWs = host.resolveWorkspaceByNativeId(req.targetNative);
        } catch (error) {
            void error;
            targetWs = null;
        }
        if (targetWs === null) {
            return false;
        }
        let view: { out: string; ws: string } | null = null;
        try {
            view = host.readLiveView();
        } catch (error) {
            void error;
            view = null;
        }
        // Spend-once (bounded retry): an op already dispatched this
        // generation never re-activates, so a refused/threw/async
        // landing cannot fight a user switch-back turn after turn.
        // An unreadable dispatch read holds silently, never writes.
        // Marking is unconditional: a standalone dispatch records its
        // op so a lingering afterShown cannot re-activate it once the
        // flight retires and the user switches back, while the
        // spend-once pre-check alone gates live-flight retries. A
        // throwing mark fails closed like a throwing dispatch read:
        // the guard did not record, so the write must not happen.
        if (req.spendOnce) {
            let alreadyDispatched = false;
            try {
                alreadyDispatched = host.viewDispatched?.(req.op) === true;
            } catch (error) {
                void error;
                return false;
            }
            if (alreadyDispatched) {
                return false;
            }
        }
        try {
            host.markViewDispatched?.(req.op);
        } catch (error) {
            void error;
            return false;
        }
        const preRef = viewRefFor(view, req.out, selector);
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
            postRef = viewRefFor(after, req.out, selector);
        } catch (error) {
            void error;
            postRef = null;
        }
        out.views.push({
            op: req.op,
            out: req.out,
            ws: req.ws,
            disposition: { kind: "called", setter: ctx.setterOf(ok, threw) },
            pre: preRef,
            post: postRef,
            base: preRef,
            attemptMs: host.nowMs(),
        });
        return true;
    };

    // Follow views: a send-follow window transfer carries its view
    // switch on the same operation (core mints no kind:"view"
    // transfer for it; the frozen afterShown selection owns the
    // obligation). Once the member proves homed at the translated
    // target, switch the view under that operation with the same
    // proved-primary gate as the view lane below; an already-showing
    // target needs no write and no row. A superseded outputs.view
    // fence and a spend-once dispatched guard bound retries to one
    // native write per operation per generation. Every other fence
    // failure holds silently for the next capture. A held flight is
    // included: its member leg was already spent and stays fenced
    // in the member lane, but an exact arrival still earns the view.
    for (const transfer of reply.transfers) {
        if (transfer.kind !== "window" || transfer.follow !== true) {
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
        const win = ctx.resolveLive(transfer.win);
        if (win === null) {
            continue;
        }
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative === "") {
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
        if (liveScopeShows(host, transfer.out, targetNative)) {
            continue;
        }
        dispatchView({ op: transfer.op, out: transfer.out, ws: transfer.ws, targetNative, spendOnce: true });
    }

    // Post-retirement follow: core may retire the Window transfer on
    // observed arrival without minting a View transfer, leaving
    // outputs.view and the frozen afterShown still waiting. Drive the
    // same view switch from the frozen selection, distinct from the
    // live-flight path above: while any same-op Window flight is
    // still published the fallback stays out, so an unsuccessful or
    // superseded flight is never resurrected by the frozen facts.
    // The eligible frozen scope is the first frozen view that still
    // names outputs.view, is not already showing, and passes the
    // proved-primary gate - a pending scope with authority to
    // actually activate.
    const eligibleScope = (scopeOut: string, scopeWs: string): boolean => {
        const row = reply.workspaces.find((w) => w.id === scopeWs && w.out === scopeOut);
        const native = row?.bind ?? "";
        if (native === "") {
            return false;
        }
        // Already-showing scopes need no write and must not mask a
        // later pending scope that does carry activation authority.
        if (liveScopeShows(host, scopeOut, native)) {
            return false;
        }
        let selector: boolean | null = null;
        let primaryOut: string | null = null;
        try {
            selector = host.workspacesOnlyOnPrimary();
            primaryOut = host.primaryOutputId();
        } catch (error) {
            void error;
            return false;
        }
        return !(selector !== false && (primaryOut === null || scopeOut !== primaryOut));
    };
    const retired = postRetirementFollowCandidate(ctx, eligibleScope);
    if (retired !== null) {
        const targetRow = reply.workspaces.find((w) => w.id === retired.ws && w.out === retired.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative !== "" && !liveScopeShows(host, retired.out, targetNative)) {
            dispatchView({ op: retired.op, out: retired.out, ws: retired.ws, targetNative, spendOnce: true });
        }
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
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative === "") {
            continue;
        }
        dispatchView({ op: transfer.op, out: transfer.out, ws: transfer.ws, targetNative, spendOnce: false });
    }
}
