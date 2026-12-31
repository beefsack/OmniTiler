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
    WorldFocusCause,
    WorldAfterShown,
    WorldArrivalBracket,
    WorldReply,
    WorldVisibilitySample,
} from "../../ts/world-client/src/index";
import { compareU64, isCanonicalU64 } from "../../ts/world-client/src/index";
import { carriedRectTuple, compatActivateWorkspace, compatActivateWorkspaceWithFocus, readRawHidden } from "./compat";
import { stableSequenceId, type ObservedWindowFact } from "./observe";
import type { ApplyHost, ApplyOutcome } from "./apply-lane-types";

export interface SelectionLaneContext {
    readonly host: ApplyHost;
    readonly reply: WorldReply;
    readonly observedByWin: ReadonlyMap<string, ObservedWindowFact>;
    readonly resolveLive: (winId: string) => WindowLike | null;
    readonly setterOf: (ok: boolean, threw: boolean) => FrameSetter;
    // Focused window of the exact cut sent beside this reply ("" for
    // known no-client). Undefined or null when unavailable: the
    // positive-close spend guard then stays out of the way.
    readonly cutFocusedWin?: string | null | undefined;
    // False when a focus transition landed between this reply's
    // exact cut and this apply (the capture-loop epoch fence):
    // a live foreground equal to the cut's may still be a newer
    // user pick (same-window ABA), so clear spends and the local
    // focusless tail stand down. Undefined keeps the fence out
    // (direct lane calls without capture provenance).
    readonly cutFocusIntact?: boolean | undefined;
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

// The one focus-admission veto, shared by the deferred spend
// (spendFocusRequest) and the first-turn activate_with_focus ride
// (dispatchView below) so neither path can focus a window the
// other would refuse: automatic focus never targets a live or
// previously observed fullscreen window, nor an unknown
// fullscreen read; unknown stays vetoed for every cause.
// A currently known fullscreen target may be focused only on an
// explicit command (arrival/scope gates still apply elsewhere).
// Minimized or unreadable-minimized targets never spend.
function focusAdmissionVeto(
    cause: WorldFocusCause,
    fullscreen: boolean | null,
    minimized: boolean | null,
    observedFullscreen: boolean,
): FocusNoCallReason | null {
    const explicitCommand = cause === "explicit-command";
    if (fullscreen === null) {
        return "focus-fullscreen";
    }
    if (fullscreen === true && !explicitCommand) {
        return "focus-fullscreen";
    }
    if (!explicitCommand && observedFullscreen) {
        return "focus-fullscreen";
    }
    if (minimized !== false) {
        return "focus-show-blocked";
    }
    return null;
}

// Live ledger membership read for the owned focus gate: an
// unreadable answer counts as held, so the exemption below
// never fires on missing evidence.
function ledgerHolds(host: ApplyHost, win: WindowLike): boolean {
    const read = host.isSuppressedByUs;
    if (read === undefined) {
        return false;
    }
    try {
        return read(win) === true;
    } catch (error) {
        void error;
        return true;
    }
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
        // Owned mode (stage 4): the ledger is the suppression
        // witness. Native mode never reads it and suppressionOwned
        // stays false, keeping native samples byte-identical.
        let suppressionOwned = false;
        if (host.ownedMode === true) {
            try {
                suppressionOwned = host.isSuppressedByUs?.(win) === true;
            } catch (error) {
                void error;
                suppressionOwned = false;
            }
        }
        let visible: boolean | null = null;
        if (minimized === true || hostHidden === true) {
            visible = false;
        } else if (minimized === false && hostHidden === false) {
            if (host.ownedMode === true) {
                // Live evidence only: not minimized, not raw-hidden
                // (both read above), and not held in our ledger.
                visible = suppressionOwned ? false : true;
            } else {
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
        }
        return {
            obs: bracketObs,
            lifetimeMatched,
            visible,
            suppressionOwned,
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
        let liveOut: string | null = null;
        try {
            const live = host.readLiveMembership(win);
            home = live !== null && live.out !== "" && live.ws !== "" ? { out: live.out, ws: live.ws } : null;
            liveOut = live !== null && live.out !== "" ? live.out : null;
        } catch (error) {
            void error;
            home = null;
            liveOut = null;
        }
        let frame: [number, number, number, number] | null = null;
        try {
            frame = carriedRectTuple(host.readLiveFrame(win));
        } catch (error) {
            void error;
            frame = null;
        }
        const after = sampleVisibility(winId, win);
        if (after === null) {
            return null;
        }
        if (host.ownedMode === true) {
            // Output arm (stage 4, G8): core proves against the
            // frozen member home output; the logical-workspace half
            // of the proof is core's retained homing, which the host
            // cannot read. The live output read between the samples
            // is the whole location evidence the host owns.
            return { win: winId, obs: bracketObs, before, kind: "output", out: liveOut, home: null, frame, after };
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
            if (host.ownedMode === true) {
                // Output arm: the live output read must name the
                // frozen member output. The native bind comparison
                // has no meaning without native homes (bind is
                // always empty in owned replies).
                if (bracket.kind !== "output" || bracket.out !== member.out || member.out === "") {
                    return notReady;
                }
            } else {
                const native = row.bind !== "" ? row.bind : null;
                if (bracket.home === null || bracket.home.out !== member.out
                    || native === null || bracket.home.ws !== native) {
                    return notReady;
                }
            }
            // A readable live frame is necessary.
            if (bracket.frame === null) {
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
            if (host.ownedMode === true) {
                // No native view to prove against: the reply's own
                // output view must name the frozen scope, and every
                // frozen member bracket above already proved its
                // member live-shown on its output.
                const outRow = reply.outputs.find((o) => o.out === scope.out);
                if (outRow === undefined || outRow.view !== scope.ws) {
                    return notReady;
                }
            } else if (!liveScopeShows(host, scope.out, row.bind !== "" ? row.bind : null)) {
                return notReady;
            }
        }
        return { status: "proven", arrival };
    };

    return { checkSelectionReady };
}

// Whether the clear request's frozen scope is the live shown scope:
// owned mode reads the reply's own output view; native mode reads
// the live view through liveScopeShows. An unreadable or unbound
// native scope never proves here (callers only ask when a view
// write is actually pending for the scope).
function clearScopeShows(ctx: SelectionLaneContext, out: string, ws: string): boolean {
    const { host, reply } = ctx;
    if (host.ownedMode === true) {
        const outRow = reply.outputs.find((o) => o.out === out);
        return outRow !== undefined && outRow.view === ws;
    }
    const row = reply.workspaces.find((w) => w.id === ws && w.out === out);
    if (row === undefined || row.bind === "") {
        return false;
    }
    return liveScopeShows(host, out, row.bind);
}

// Foreground reads bracketing one correlated native activation:
// `from` sampled immediately before the activate call and `to`
// immediately after it. Mutter's activate_with_focus with no focus
// window focuses the destination's default (MRU) window inline,
// before returning (verified in the tagged GNOME 48.0 and 51.2
// meta_workspace_activate_with_focus: the default-window focus is
// called in-line, not deferred), so a transition observed strictly
// inside this bracket was caused by that call itself. An undefined
// side is an unproved read and qualifies nothing.
interface ClearBracket {
    readonly from: string | null | undefined;
    readonly to: string | null | undefined;
}

// The clear arm (kind:"clear"): unset the foreground without naming
// a window, or refuse through the ordinary feedback lane with
// target:null. Waits (unspent, no feedback) while a correlated view
// for the frozen scope is still pending in this reply, a frozen
// afterShown scope is not yet showing, or the live foreground read
// is unproved. Refuses terminally - spent
// once, latch first - on a locked or unproved session,
// a broken capture focus epoch, or a live
// foreground that moved after this reply's cut (a newer independent
// focus always wins; different-window ABA is caught by equality,
// same-window ABA by the epoch fence). A proved windowless
// foreground settles as the equality no-call (foregroundProven
// with post:null), mirroring the window arm's already-at-target
// verdict. The spend-once latch marks before the native call, so
// a retained re-emission after missing feedback never re-spends
// the same (id, rev).
// `bracket` (same-turn retry after a correlated activation whose
// view read back proved) licenses exactly one supersession: the
// live foreground still equals the bracket's post-activation read,
// the bracket's pre-activation read was the cut's own foreground,
// the only transition landed strictly inside the activate call,
// and the capture epoch was intact when this apply began. Live
// focus before the bracket differing from the cut, live focus
// after the bracket differing from its post read, a broken epoch
// (ABA before this apply), or any unproved bracket read keeps the
// ordinary superseded refusal, so a newer user choice always wins.
// The lock veto is unchanged either way; an unproved live
// foreground defers unspent (above) on both paths.
function spendClearFocusRequest(
    ctx: SelectionLaneContext,
    out: ApplyOutcome,
    request: Extract<WorldReply["focusRequest"], { kind: "clear" }>,
    bracket?: ClearBracket,
): void {
    const { host, reply } = ctx;
    let alreadySpent = false;
    try {
        alreadySpent = host.focusClearSpent(request.id, request.rev) === true;
    } catch (error) {
        void error;
    }
    if (alreadySpent) {
        return;
    }
    // Readiness: a pending correlated view, or an unshown frozen
    // afterShown scope, defers unspent (no row, no latch) for a
    // later capture of the same retained id.
    if (request.afterShown !== null) {
        for (const scope of [...request.afterShown.views, ...request.afterShown.selected]) {
            if (!clearScopeShows(ctx, scope.out, scope.ws)) {
                return;
            }
        }
    } else if (reply.transfers.some((t) => t.kind === "view" && t.out === request.out && t.ws === request.ws)) {
        if (!clearScopeShows(ctx, request.out, request.ws)) {
            return;
        }
    }
    const readProved = (): string | null | undefined => {
        try {
            return host.provedForeground();
        } catch (error) {
            void error;
            return undefined;
        }
    };
    const markSpent = (): void => {
        try {
            host.markFocusClearSpent(request.id, request.rev);
        } catch (error) {
            void error;
        }
    };
    const refuse = (reason: FocusNoCallReason, pre: string | null, proven: boolean): void => {
        markSpent();
        out.focusFeedback = {
            id: request.id,
            target: null,
            rev: request.rev,
            disposition: { kind: "not-called", reason },
            pre,
            post: pre,
            foregroundProven: proven,
            arrival: [],
            attemptMs: host.nowMs(),
        };
    };
    let locked = true;
    try {
        locked = host.sessionLocked() !== false;
    } catch (error) {
        void error;
        locked = true;
    }
    if (locked) {
        const fg = readProved();
        refuse("focus-scope-held", typeof fg === "string" ? fg : null, false);
        return;
    }
    if (host.unsetInputFocus === undefined) {
        const fg = readProved();
        refuse("focus-unsupported", typeof fg === "string" ? fg : null, false);
        return;
    }
    const proved = readProved();
    if (proved === undefined) {
        // Unknown live foreground: defer unspent with no feedback
        // (no latch, no row), mirroring the pending-view waits
        // above. A later ordinary capture re-emits the retained
        // request and rejudges it against a readable foreground;
        // newer intent and lock vetoes still apply there.
        return;
    }
    if (proved === null) {
        refuse("focus-no-reason", null, true);
        return;
    }
    const cutForeground: string | null | undefined = typeof ctx.cutFocusedWin === "string"
        ? (ctx.cutFocusedWin === "" ? null : ctx.cutFocusedWin)
        : undefined;
    const ownTransition = bracket !== undefined
        && bracket.from !== undefined && bracket.to !== undefined
        && bracket.from !== bracket.to
        && cutForeground !== undefined && bracket.from === cutForeground
        && ctx.cutFocusIntact !== false
        && proved === bracket.to;
    if (bracket !== undefined && bracket.to !== undefined && proved !== bracket.to) {
        // Focus moved again after the bracketed activation (or the
        // bracketed transition is not what is live now): newer user
        // focus wins, including a return to the cut window (ABA
        // after the bracket), which the equality checks below
        // would otherwise mistake for the cut's own foreground.
        refuse("focus-superseded", proved, false);
        return;
    }
    if (!ownTransition) {
        if (ctx.cutFocusIntact === false) {
            refuse("focus-superseded", proved, false);
            return;
        }
        if (typeof ctx.cutFocusedWin === "string" && proved !== ctx.cutFocusedWin) {
            refuse("focus-superseded", proved, false);
            return;
        }
    }
    markSpent();
    let ok = false;
    let threw = false;
    try {
        ok = host.unsetInputFocus() === true;
    } catch (error) {
        void error;
        threw = true;
    }
    const postProved = readProved();
    const post: string | null = typeof postProved === "string" ? postProved : null;
    const setter: FrameSetter = threw ? "threw" : ok ? "accepted" : "refused";
    out.focusFeedback = {
        id: request.id,
        target: null,
        rev: request.rev,
        disposition: { kind: "called", setter },
        reason: setter === "refused" ? "native-refused" : "",
        pre: proved,
        post,
        foregroundProven: postProved === null,
        arrival: [],
        attemptMs: host.nowMs(),
    };
}

export function spendFocusRequest(ctx: SelectionLaneContext, out: ApplyOutcome): void {
    const { host, reply, observedByWin } = ctx;
    const lane = makeSelectionLane(ctx);
    const focusRequest = reply.focusRequest;
    let provenArrival: WorldArrivalBracket[] = [];
    let focusDeferred = false;
    if (host.ownedFocusDeadline === "spent") {
        return;
    }
    if (focusRequest?.kind === "clear") {
        spendClearFocusRequest(ctx, out, focusRequest);
        return;
    }
    const expired = host.ownedFocusDeadline === "expired" && focusRequest?.afterShown != null;
    if (!expired && focusRequest !== null && focusRequest.afterShown !== null) {
        // A proved-minimized target is refused here, never
        // deferred: activate() would unminimise it, and the
        // spend block below turns the veto into a terminal
        // not-called feedback instead of a forever-deferred
        // request. Unreadable/null reads keep the readiness
        // deferral exactly as before.
        // Owned only: native keeps its defer-and-rejudge
        // behaviour for a minimised afterShown target unchanged.
        let targetMinimized = false;
        const targetWin = host.ownedMode === true ? ctx.resolveLive(focusRequest.target) : null;
        if (targetWin !== null) {
            try {
                targetMinimized = targetWin.minimized === true;
            } catch (error) {
                void error;
            }
        }
        if (!targetMinimized) {
            const ready = lane.checkSelectionReady(focusRequest.afterShown, focusRequest.target);
            if (ready.status === "proven") {
                provenArrival = ready.arrival;
            } else {
                focusDeferred = true;
            }
        }
    }
    // Shared with the spend block below when the matching-View check
    // resolves the target: one live resolution and one home read serve
    // both, instead of repeating them on the proved path.
    let focusWin: WindowLike | null | undefined;
    let focusHome: { out: string; ws: string } | null | undefined;
    if (focusRequest !== null && !focusDeferred && focusRequest.afterShown === null) {
        // A direct focus scoped to a bound View still pending in this
        // reply (select, then explicit Focus on the selected workspace
        // before the switch lands): the frozen destination is proven
        // only by one live home read naming the bound native scope
        // AND that scope showing. Anything else - unbound scope,
        // unreadable home, view not yet switched - defers unspent
        // like a not-ready afterShown, so the retained id is rejudged
        // after arrival instead of terminally show-blocking here.
        // Sticky targets show on the showing workspace regardless of
        // home and keep the ordinary gates below. Under a positively
        // read all-outputs selector the command output's View switches
        // the one shared native workspace, so a View on another output
        // naming the exact same native bind matches too; primary-only
        // and unreadable selectors keep the exact out/ws match only.
        if (reply.transfers.some((t) => t.kind === "view")) {
            const scopeRow = reply.workspaces.find((w) => w.id === focusRequest.ws && w.out === focusRequest.out);
            const scopeNative = scopeRow?.bind ?? "";
            let matchingView = reply.transfers.some((t) => t.kind === "view"
                && t.out === focusRequest.out && t.ws === focusRequest.ws);
            if (!matchingView && scopeNative !== "") {
                let selector: boolean | null = null;
                try {
                    selector = host.workspacesOnlyOnPrimary();
                } catch (error) {
                    void error;
                }
                if (selector === false) {
                    matchingView = reply.transfers.some((t) => {
                        if (t.kind !== "view") {
                            return false;
                        }
                        const row = reply.workspaces.find((w) => w.id === t.ws && w.out === t.out);
                        return (row?.bind ?? "") === scopeNative;
                    });
                }
            }
            if (matchingView) {
                focusWin = ctx.resolveLive(focusRequest.target);
                if (focusWin !== null) {
                    try {
                        focusHome = host.readLiveMembership(focusWin);
                    } catch (error) {
                        void error;
                        focusHome = null;
                    }
                    const proved = scopeNative !== "" && focusHome !== null
                        && focusHome.out === focusRequest.out && focusHome.ws === scopeNative
                        && liveScopeShows(host, focusHome.out, focusHome.ws);
                    if (!proved) {
                        let sticky: boolean | null = null;
                        try {
                            sticky = host.readLiveSticky(focusWin);
                        } catch (error) {
                            void error;
                        }
                        if (sticky !== true) {
                            focusDeferred = true;
                        }
                    }
                }
            }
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
        const win = focusWin === undefined ? ctx.resolveLive(targetId) : focusWin;
        const observedRow = reply.windows.find((w) => w.win === targetId);
        let noCallReason: FocusNoCallReason | null = null;
        // Diagnostic only (never on the wire feedback): which
        // concrete showability check produced focus-show-blocked.
        let showBlockedCause: string | null = null;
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
            if (expired) {
                out.focusDeadlineAlreadyFocused = true;
            }
        } else if (focusRequest.cause === "positive-close"
            && (ctx.cutFocusIntact === false
                || (typeof ctx.cutFocusedWin === "string"
                    && ((pre !== null && pre !== ctx.cutFocusedWin)
                        || (pre === null && ctx.cutFocusedWin !== ""))))) {
            // Live focus moved after this cut was sent (it is neither
            // the target, handled above, nor the cut's own fallback):
            // the user acted meanwhile, on any display, so never steal
            // focus back for the close correction. A null live focus
            // vetoes only when the cut itself named a fallback; an
            // empty cut with no live focus is the normal state just
            // after a close, and the correction proceeds.
            noCallReason = "focus-superseded";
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
            // Gaming fence (focusAdmissionVeto, shared with the
            // first-turn activate_with_focus ride below).
            const observedFullscreen = observedByWin.get(targetId)?.fullScreen === true;
            const veto = focusAdmissionVeto(focusRequest.cause, fullscreen, minimized, observedFullscreen);
            if (noCallReason === null && veto !== null) {
                noCallReason = veto;
                if (veto === "focus-show-blocked") {
                    showBlockedCause = minimized === null ? "minimized-unreadable" : "minimized";
                }
            }
            if (noCallReason === null && expired) {
                noCallReason = "focus-show-blocked";
                showBlockedCause = "deadline-expired";
                out.focusDeadlineSpent = true;
            }
            // Ordinary activation can switch workspaces. Require
            // fresh raw showability and home proof unless the
            // afterShown bracket already established them.
            if (noCallReason === null && focusRequest.afterShown === null) {
                let showBlocked = false;
                if (minimized !== false) {
                    showBlockedCause = minimized === null ? "minimized-unreadable" : "minimized";
                    showBlocked = true;
                } else if (readRawHidden(win) !== false) {
                    showBlockedCause = "raw-hidden";
                    showBlocked = true;
                }
                if (showBlocked) {
                    noCallReason = "focus-show-blocked";
                } else if (host.ownedMode === true && !ledgerHolds(host, win)) {
                    // Owned and actually shown (raw-hidden read
                    // above passed, ledger membership rechecked
                    // live): the native workspace/scope proof has
                    // no meaning - every owned window lives on
                    // the one native workspace and the logical
                    // scope is core's visibility target, already
                    // shown in phase 1 of this apply.
                } else {
                    let home = focusHome;
                    if (home === undefined) {
                        try {
                            home = host.readLiveMembership(win);
                        } catch (error) {
                            void error;
                            home = null;
                        }
                    }
                    if (home === null || !liveScopeShows(host, home.out, home.ws)) {
                        noCallReason = "focus-show-blocked";
                        showBlockedCause = home === null ? "home-unreadable" : "scope-not-shown";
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
            if (reason === "focus-show-blocked" || reason === "focus-fullscreen") {
                try {
                    host.log?.debug(reason === "focus-show-blocked"
                        ? `event=focus-request-dropped reason=${reason} cause=${showBlockedCause ?? "unknown"}`
                        : `event=focus-request-dropped reason=${reason}`);
                } catch (error) {
                    void error;
                }
            }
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
    // Bracket of the latest correlated clear activation this pass
    // whose view read back proved (see spendClearFocusRequest).
    let clearBracket: ClearBracket | undefined;
    const readProvedForeground = (): string | null | undefined => {
        try {
            return host.provedForeground();
        } catch (error) {
            void error;
            return undefined;
        }
    };

    // Late-arrival proof, before every write guard below: a
    // dispatched view whose readback did not show the target may
    // land after the fact. Live arrival (the per-scope read)
    // proves it applied without another write, even when the op
    // is held, settled absent, or no lane reaches it again.
    try {
        for (const [op, target] of host.unprovenViews?.() ?? []) {
            if (target.ws !== "" && liveScopeShows(host, target.out, target.ws)) {
                host.noteViewApplied?.(op, target.out);
            }
        }
    } catch (error) {
        void error;
    }

    // One shared dispatch for every view activation (follow,
    // post-retirement follow, standalone): sample the selector and
    // the proved primary live at this dispatch point, apply the
    // proved-primary gate, arm the spend-once guard, activate, and
    // read back once. The selector sampled here labels both pre and
    // post refs, so a mid-turn selector flip cannot split the pair.
    // Callers own target resolution and fences; this helper owns
    // only the native write and its row.
    const dispatchView = (req: {
        op: string;
        out: string;
        ws: string;
        targetNative: string;
        // True only for the standalone lane carrying a user's own
        // selection switch (explicit cmdSeq, no parent). Gates both
        // the first-turn focus ride and the focusless fence.
        selectionSwitch: boolean;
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
        // Spend before activating: even an accepted call may land after
        // readback or after a user switch-back. Report setter outcomes for
        // core settlement rather than retrying this operation. A throwing
        // dispatch guard must not allow an untracked native write.
        let alreadyDispatched = false;
        try {
            alreadyDispatched = host.viewDispatched?.(req.op) === true;
        } catch (error) {
            void error;
            return false;
        }
        if (alreadyDispatched) {
            // Live arrival since the dispatch readback proves this
            // op landed; record it (no write) instead of leaving
            // the fence unproven forever.
            try {
                if (liveScopeShows(host, req.out, req.targetNative)) {
                    host.noteViewApplied?.(req.op, req.out);
                }
            } catch (error) {
                void error;
            }
            return false;
        }
        try {
            host.markViewDispatched?.(req.op, req.out, req.targetNative);
        } catch (error) {
            void error;
            return false;
        }
        const preRef = viewRefFor(view, req.out, selector);
        // Selection-bound focus rides the activation itself, on a
        // user's own selection switch only: naming the focus window
        // in activate_with_focus stops Mutter's default MRU pick
        // (which can land on a sticky window homed on another
        // output) from taking focus first. Follow sends keep the
        // plain activation and the deferred spend: their arrival
        // is not bracket-proven on this first turn, and the
        // populated-switch default pick this ride fixes is the
        // standalone selection shape. Fenced to the frozen target
        // homing at this scope, or a sticky target (shown on every
        // workspace), and to the shared focus-admission vetoes;
        // anything else keeps the plain activation and the
        // deferred spend lane decides later.
        let focusWin: WindowLike | null = null;
        const focusReq = reply.focusRequest;
        // Two core shapes name the focus beside this view: bound to
        // it (afterShown op) or scoped to its destination while the
        // view is still pending (afterShown-less deferred spend).
        // Either may ride; anything else stays plain.
        if (req.selectionSwitch && focusReq !== null && focusReq !== undefined && focusReq.kind === "window"
            && (focusReq.afterShown?.op === req.op
                || (focusReq.afterShown == null && focusReq.out === req.out && focusReq.ws === req.ws))) {
            try {
                const candidate = ctx.resolveLive(focusReq.target);
                if (candidate !== null) {
                    const home = host.readLiveMembership(candidate);
                    let sticky: boolean | null = null;
                    try {
                        sticky = host.readLiveSticky(candidate);
                    } catch (error) {
                        void error;
                    }
                    if (home !== null
                        && ((home.out === req.out && home.ws === req.targetNative) || sticky === true)) {
                        let fullscreen: boolean | null = null;
                        try {
                            fullscreen = host.readLiveFullscreen(candidate);
                        } catch (error) {
                            void error;
                        }
                        let minimized: boolean | null = null;
                        try {
                            const value = candidate.minimized;
                            minimized = typeof value === "boolean" ? value : null;
                        } catch (error) {
                            void error;
                        }
                        const observedFullscreen = ctx.observedByWin.get(focusReq.target)?.fullScreen === true;
                        if (focusAdmissionVeto(focusReq.cause, fullscreen, minimized, observedFullscreen) === null) {
                            focusWin = candidate;
                        }
                    }
                }
            } catch (error) {
                void error;
                focusWin = null;
            }
        }
        // A retained clear correlated with this activation (its
        // frozen scope names this dispatch) brackets the call:
        // native mode only, plain activation only (a focus ride
        // names its own window and never belongs to a clear).
        const clearReq = reply.focusRequest?.kind === "clear" ? reply.focusRequest : null;
        const clearCorrelated = clearReq !== null && host.ownedMode !== true && focusWin === null
            && (clearReq.afterShown !== null
                ? [...clearReq.afterShown.views, ...clearReq.afterShown.selected]
                    .some((s) => s.out === req.out && s.ws === req.ws)
                : clearReq.out === req.out && clearReq.ws === req.ws);
        const bracketFrom = clearCorrelated ? readProvedForeground() : undefined;
        let ok = false;
        let threw = false;
        try {
            const time = host.displayLastUserTime();
            ok = (focusWin !== null && compatActivateWorkspaceWithFocus(targetWs, focusWin, time))
                || compatActivateWorkspace(targetWs, time);
        } catch (error) {
            void error;
            threw = true;
        }
        const bracketTo = clearCorrelated ? readProvedForeground() : undefined;
        let postRef: { kind: "native"; out: string; ws: string } | null = null;
        try {
            const after = host.readLiveView();
            postRef = viewRefFor(after, req.out, selector);
        } catch (error) {
            void error;
            postRef = null;
        }
        // Proven application ends the op's unproven retention; the
        // applied target then retains the fence until superseded.
        if (postRef !== null && postRef.out === req.out && postRef.ws === req.targetNative) {
            // Only a read-back-proved activation may license the
            // same-turn clear retry below; a refused or unproved
            // activation leaves the retained clear to its ordinary
            // later adjudication.
            if (clearCorrelated && ok && !threw) {
                clearBracket = { from: bracketFrom, to: bracketTo };
            }
            try {
                host.noteViewApplied?.(req.op, req.out);
            } catch (error) {
                void error;
            }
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
            // Already showing proves this op applied (KDE parity):
            // record it so unproven retention ends and the applied
            // target owns the fence from here.
            try {
                host.noteViewApplied?.(transfer.op, transfer.out);
            } catch (error) {
                void error;
            }
            continue;
        }
        dispatchView({ op: transfer.op, out: transfer.out, ws: transfer.ws, targetNative, selectionSwitch: false });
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
            dispatchView({ op: retired.op, out: retired.out, ws: retired.ws, targetNative, selectionSwitch: false });
        }
    }

    // View changes: the view lane carries only actual activations, so
    // every fence failure holds silently (no row). Under
    // workspaces-only-on-primary only the proved primary output may
    // activate; a static secondary (or an unproved primary) never
    // switches the view. Overview visibility already deferred the
    // whole apply above.
    for (const transfer of reply.transfers) {
        if (transfer.kind !== "view" || transfer.held === true) {
            continue;
        }
        const targetRow = reply.workspaces.find((w) => w.id === transfer.ws && w.out === transfer.out);
        const targetNative = targetRow?.bind ?? "";
        if (targetNative === "") {
            continue;
        }
        // A user's own selection switch is the standalone view
        // carrying its originating explicit command with no
        // migration parent; policy views (no cmdSeq) and refill
        // views (parented) stay plain applies.
        const selectionSwitch = transfer.cmdSeq !== null && transfer.parent === null;
        dispatchView({ op: transfer.op, out: transfer.out, ws: transfer.ws, targetNative, selectionSwitch });
    }

    // Same-turn retained-clear retry: the spend before the views
    // deferred while this correlated scope was not yet showing.
    // Now that the activation landed and read back proved in this
    // same synchronous pass, re-judge the clear once under the
    // bracket license: only the bracketed in-turn fallback may be
    // spent over; live focus differing before or after the bracket,
    // a broken epoch, or an uncertain read keeps the ordinary
    // refusal (or the ordinary spend when focus never moved). The lock
    // still vetoes the spend; an unproved live foreground defers unspent.
    // Retrying here, before any later capture snapshots the
    // fallback as a newer user foreground, is what restores the
    // pre-clear empty-selection coverage in this turn.
    if (clearBracket !== undefined && host.ownedMode !== true
        && reply.focusRequest?.kind === "clear") {
        spendClearFocusRequest(ctx, out, reply.focusRequest, clearBracket);
    }
}
