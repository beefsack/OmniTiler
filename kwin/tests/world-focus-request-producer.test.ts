// Genuine-producer retained focus requests (v4): for each of the four
// typed causes (explicit-command, automatic-admission, positive-close,
// focus-follows-cursor) the issuing plus three unchanged re-emissions are
// minted by actual core report ingestion through the real
// `broker_world_eval` broker (never synthesized here); all four carry one
// identical focusRequest row while the reply revision advances. The
// issuing and both intermediate publications are SKIPPED (never passed to
// applyWorldReply); only the latest applies, with exactly one native
// setter and feedback carrying the immutable issuing rev (different from
// the latest publication rev). Two redeliveries of the latest stay
// silent. The SAME latest-only consumer then settles end to end: the
// actual retained feedback rows plus the stateful mock backend facts are
// synced to the genuine fake native, a fresh report is built via the
// genuine production capture (`captureWorldObservation`) and encoder
// (`buildWorldReportV4InnerJson`), and the core ingests it and retires
// the request (focusRequest:null). The production entry never receives
// the issuing or intermediate replies (its dispatch stays unanswered).
// No live KWin; broker binaries run through the suite's execution-only
// launcher, never `cargo run`.
//
// Cause keying is by the typed core cause string only, never inferred
// from id prefixes. The cursor lane that enables the focus-follows-cursor
// leg is observation-side only: the settings revision (focusFollowsCursor)
// rides the genuine DiscoverWorld settings lane and the protocol
// `cursorHit` fact rides the genuine producer capture (the encoder emits
// the captured `cursorWindow` windowAt identity verbatim as `cursorHit`
// alongside the raw lane) into the core; the raw lane is validated and
// stripped broker-side while `cursorHit` passes through. The FOCUS
// REQUEST itself is minted by the core, never hand-built. Consumer
// observations are built from the genuine inner-report bytes of the
// intercepted dispatch (native window homing/rects, native order/current,
// focused/foregroundKnown, screens); the focus row's logical scope is
// translated through the accepted reply's own workspace bindings, never
// by logical/native string equality, and an unbound scope fails closed.
// Gap/outer stay the adapter constants, presentation stays the disabled
// lane.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { applyWorldReply, type ApplyEnv } from "../src/world-apply";
import { WorldAdapterState } from "../src/world-state";
import { captureWorldObservation } from "../src/world-observe";
import {
    buildCaptureEnvelope,
    isCoreWorldReply,
    parseWorldReply,
    type WorldRosterFeedback,
} from "../../ts/world-client/src/index";
import { buildWorldReportV4InnerJson } from "../src/world-report";
import { applyWorldRoster, createWorldRosterSpendState } from "../src/world-roster";
import {
    deskById,
    discover,
    lastDescribeReply,
    makeHarness,
    truthfulClientFor,
    winById,
    type FakeDesktop,
    type FakeWindow,
    type Harness,
} from "./world-producer-harness";

type Obs = ApplyEnv["observation"];

// Disabled observation presentation lane (adapter constants: no
// foreground styling, no overlays, empty pager).
const DISABLED_OBS_PRESENTATION: Obs["presentation"] = {
    foreground: "", minimized: false, maximized: false, fullscreen: false, cloaked: false,
    hiddenWorkspace: false, shell: false, frame: null, borderEnabled: false, underlayEnabled: false,
    borderGap: 0, borderWidth: 0, underlayExtension: 0, chordHeld: false, moveWindow: "",
    paused: false, pagerOrder: [], pagerFrames: [],
};

// Genuine inner-report row shapes the consumer observation is built from
// (probe-env verified against the intercepted dispatch bytes).
interface GenuineReportWindow {
    win: string;
    out: string;
    rect: [number, number, number, number];
    minimized: boolean;
    hostHidden: boolean;
    hints: { minW: number | null; minH: number | null; maxW: number | null; maxH: number | null };
    nativeWs: string | null;
    fullscreen: boolean;
    maximized: boolean;
    sticky: boolean;
}

interface GenuineReport {
    windows: GenuineReportWindow[];
    native: Array<{ out: string; order: string[]; current: string; occupancy?: Array<{ native: string; count: number | null }> }>;
    focused: string;
    foregroundKnown: boolean;
    gesture: boolean;
    cursor: [number, number] | null;
    screens: Array<{ out: string; full: [number, number, number, number]; work: [number, number, number, number]; complete: boolean }>;
}

function genuineReportOf(payload: string): GenuineReport {
    const envelope = JSON.parse(payload) as Record<string, unknown>;
    const report = envelope["report"] as Record<string, unknown>;
    assert.ok(report !== undefined && typeof report === "object", "dispatch envelope carries the genuine inner report");
    return {
        windows: report["windows"] as GenuineReportWindow[],
        native: report["native"] as GenuineReport["native"],
        focused: report["focused"] as string,
        foregroundKnown: report["foregroundKnown"] as boolean,
        gesture: report["gesture"] as boolean,
        cursor: (report["cursor"] as [number, number] | null) ?? null,
        screens: report["screens"] as GenuineReport["screens"],
    };
}

function screenRect(report: GenuineReport, out: string): { x: number; y: number; w: number; h: number } {
    const row = report.screens.find((s) => s.out === out);
    const tuple = row?.work ?? row?.full ?? [0, 0, 800, 600];
    return { x: tuple[0], y: tuple[1], w: tuple[2], h: tuple[3] };
}

// Consumer observation from genuine inner-report bytes only: every window
// row carries its NATIVE homing (never the logical scope), topology order
// and current come from the native lane, and the foreground stamps come
// from the report's own focused/foregroundKnown.
function consumerObs(report: GenuineReport, refs: Map<string, object>): Obs {
    // Genuine precondition for this proof: every subject homes to exactly
    // one native desktop, with no minimized or host-hidden lifetimes.
    for (const w of report.windows) {
        assert.ok(typeof w.nativeWs === "string" && w.nativeWs !== "", `genuine report homes ${w.win} to one native desktop`);
        assert.equal(w.minimized, false, `genuine report carries ${w.win} unminimized`);
        assert.equal(w.hostHidden, false, `genuine report carries ${w.win} host-shown`);
    }
    const primary = report.native[0]?.out ?? "out";
    return {
        mode: "per-output-local",
        topology: report.native.map((n, index) => ({
            out: n.out, order: [...n.order], current: n.current, complete: true,
            rect: screenRect(report, n.out), primary: index === 0,
        })),
        bindings: [],
        domains: report.native.map((n) => {
            const rows = report.windows.filter((w) => w.out === n.out);
            return {
                id: n.out, ws: n.current, bounds: screenRect(report, n.out),
                gap: 8, outer: 0,
                focused: rows.some((w) => w.win === report.focused) ? report.focused : "",
                readable: true, hold: "",
                complete: true,
                windows: rows.map((w) => ({
                    win: w.win, ref: refs.get(w.win) as object, out: w.out, ws: w.nativeWs as string,
                    rect: { x: w.rect[0], y: w.rect[1], w: w.rect[2], h: w.rect[3] },
                    floating: false, fitExcluded: false,
                    fullscreen: w.fullscreen, maximized: w.maximized, sticky: w.sticky,
                    fixedAuto: false, fixedSuppress: false, nativeWs: w.nativeWs,
                    hints: { ...w.hints },
                    minimized: w.minimized,
                })),
                closed: [],
            };
        }),
        minimized: [],
        predicate: "both-axes-fixed",
        complete: true,
        gesture: report.gesture,
        focusedGlobal: report.focused,
        foregroundKnown: report.foregroundKnown,
        screens: report.screens.map((s, index) => ({
            out: s.out,
            full: { x: s.full[0], y: s.full[1], w: s.full[2], h: s.full[3] },
            work: { x: s.work[0], y: s.work[1], w: s.work[2], h: s.work[3] },
            gap: 8, outer: 0, complete: s.complete, primary: s.out === primary && index === 0,
            manufacturer: null, model: null, serial: null,
        })),
        windowFacts: [], floatIntent: [], tileIntent: [], views: [], closed: [], hostOwned: false, equalCount: true,
        native: report.native.map((n) => ({
            out: n.out, order: [...n.order], current: n.current,
            occupancy: (n.occupancy ?? n.order.map((native) => ({ native, count: null })))
                .map((o) => ({ native: o.native, count: o.count })),
        })),
        cursor: report.cursor === null ? null : { x: report.cursor[0], y: report.cursor[1] },
        actionForeground: null, actionCached: null, actionOutputs: [],
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation: DISABLED_OBS_PRESENTATION,
    };
}

async function awaitDispatch(h: Harness, from: number): Promise<number> {
    for (let round = 0; round < 200; round += 1) {
        const index = h.calls.findIndex((call, at) => at >= from && call.method === "DescribeWorld" && !h.answered.has(at));
        if (index >= 0) {
            return index;
        }
        h.runTimers();
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
    }
    assert.ok(false, "expected the genuine capture to dispatch through the production broker");
    throw new Error("unreachable");
}

// Newcomer construction mirrors the harness's own truthful native shape
// (DECOR insets via truthfulClientFor, live frame/client echo setters,
// desktops setter). Admission legs only: no fullscreen/maximize echo.
function attachWindow(
    h: Harness,
    id: string,
    frame: { x: number; y: number; width: number; height: number },
    homeArg?: FakeDesktop,
): FakeWindow {
    const mkSignal = (): {
        handlers: Array<(payload?: unknown) => void>;
        signal: { connect: (handler: (payload?: unknown) => void) => void; disconnect: (handler: (payload?: unknown) => void) => void };
    } => {
        const handlers: Array<(payload?: unknown) => void> = [];
        return {
            handlers,
            signal: {
                connect: (handler: (payload?: unknown) => void): void => {
                    handlers.push(handler);
                },
                disconnect: (handler: (payload?: unknown) => void): void => {
                    const index = handlers.indexOf(handler);
                    if (index >= 0) {
                        handlers.splice(index, 1);
                    }
                },
            },
        };
    };
    const outputChanged = mkSignal();
    const winDesktopsChanged = mkSignal();
    const winHiddenChanged = mkSignal();
    const winFrameChanged = mkSignal();
    const home = homeArg ?? winById(h, "win-a").desktops[0];
    assert.ok(home !== undefined, "existing desktop to home the newcomer");
    const win = {
        internalId: id, managed: true, deleted: false, transient: false, transientFor: null, dialog: false, modal: false, wantsInput: true,
        normalWindow: true,
        frameGeometry: { ...frame },
        clientGeometry: truthfulClientFor(frame),
        output: { name: "out" },
        desktops: [home],
        minimized: false,
        hidden: false,
        fullScreen: false,
        maximizeMode: 0,
        onAllDesktops: false,
        minSize: { width: 100, height: 100 },
        maxSize: { width: 2147483647, height: 2147483647 },
        pid: 1234,
        resourceClass: "Example",
        caption: `Window ${id}`,
        windowRole: "normal",
        desktopFileName: "example.app",
        resizeable: true,
        keepAbove: false,
        keepBelow: false,
        outputChanged: outputChanged.signal,
        desktopsChanged: winDesktopsChanged.signal,
        hiddenChanged: winHiddenChanged.signal,
        frameGeometryChanged: winFrameChanged.signal,
        __signals: { outputChanged, desktopsChanged: winDesktopsChanged, hiddenChanged: winHiddenChanged, frameGeometryChanged: winFrameChanged },
    } as unknown as FakeWindow;
    let liveFrame = win.frameGeometry;
    let liveClient = truthfulClientFor(liveFrame);
    Object.defineProperty(win, "frameGeometry", {
        configurable: true,
        get: () => liveFrame,
        set: (rect: { x: number; y: number; width: number; height: number }) => {
            liveFrame = rect;
            liveClient = truthfulClientFor(rect);
            return true;
        },
    });
    Object.defineProperty(win, "clientGeometry", {
        configurable: true,
        get: () => liveClient,
        set: (rect: { x: number; y: number; width: number; height: number }) => {
            liveClient = rect;
            return true;
        },
    });
    let desks = win.desktops;
    Object.defineProperty(win, "desktops", {
        configurable: true,
        get: () => desks,
        set: (refs: FakeWindow["desktops"]) => {
            desks = refs;
            return true;
        },
    });
    h.wins.push(win);
    return win;
}

interface Minted {
    requests: string[];
    raws: string[];
    replies: Array<ApplyEnv["reply"]>;
    revs: string[];
}

// The entry's own dispatch stays unanswered: the adapter never observes
// these publications through its own apply path. All four broker replies
// come from actual report ingestion of the entry's genuine bytes.
async function mintFour(h: Harness, dispatch: number): Promise<Minted> {
    const issuing = h.calls[dispatch]?.payload as string;
    const envelope = JSON.parse(issuing) as Record<string, unknown>;
    const seqBase = Number.parseInt(envelope["sourceSeq"] as string, 10);
    assert.ok(Number.isInteger(seqBase) && seqBase >= 1, "genuine capture carries a canonical sourceSeq");
    const requests: string[] = [issuing];
    const rawReplies: string[] = [];
    rawReplies.push(await h.bridge.send("DescribeWorld", issuing));
    // The command rides only the issuing capture. Re-emissions are
    // commandless observations: replaying the inline batch would execute
    // the same press four times instead of advancing one retained reply.
    const { inlineCommands: issuingCommands, ...commandlessEnvelope } = envelope as Record<string, unknown> & {
        inlineCommands?: unknown;
    };
    void issuingCommands;
    for (let i = 1; i <= 3; i += 1) {
        const predecessor = JSON.parse(rawReplies[i - 1]!) as { rev: string };
        const report = envelope["report"] as Record<string, unknown>;
        const clone = {
            ...(commandlessEnvelope as object),
            source: `${envelope["source"] as string}-r${String(i + 1)}`,
            sourceSeq: String(seqBase + i),
            report: { ...report, focusChanges: { after: predecessor.rev, events: [] } },
        };
        const payload = JSON.stringify(clone);
        requests.push(payload);
        rawReplies.push(await h.bridge.send("DescribeWorld", payload));
    }
    // The interval advances to each incorporation without replaying the
    // issuing events. The native snapshot itself never changes.
    const stripped = requests.map((payload) => {
        const body = (JSON.parse(payload) as { report: Record<string, unknown> }).report;
        const { focusChanges, ...rest } = body;
        void focusChanges;
        return JSON.stringify(rest);
    });
    assert.equal(stripped[1], stripped[0], "first re-emission request identical");
    assert.equal(stripped[2], stripped[0], "second re-emission request identical");
    assert.equal(stripped[3], stripped[0], "third re-emission request identical");
    const replies = rawReplies.map((raw) => {
        const parsed = parseWorldReply(raw);
        assert.ok(parsed !== null && isCoreWorldReply(parsed), "genuine broker reply parses as a core reply");
        if (!isCoreWorldReply(parsed)) {
            throw new Error("unreachable");
        }
        return parsed;
    });
    const revs = replies.map((r) => {
        assert.ok(r.rev !== undefined, "genuine reply carries a revision");
        return r.rev as string;
    });
    assert.ok(BigInt(revs[1] as string) > BigInt(revs[0] as string), "reply rev advances across re-emissions");
    assert.ok(BigInt(revs[2] as string) > BigInt(revs[1] as string), "reply rev advances again");
    assert.ok(BigInt(revs[3] as string) > BigInt(revs[2] as string), "reply rev advances a third time");
    return { requests, raws: rawReplies, replies, revs };
}

// Native binding for one logical scope through the accepted reply's own
// workspace rows (never native string equality or ordinals).
function nativeOf(reply: ApplyEnv["reply"], out: string, logical: string): string | null {
    for (const row of reply.workspaces as Array<{ out: string; id: string; bind: string }>) {
        if (row.out === out && row.id === logical) {
            return row.bind !== "" ? row.bind : null;
        }
    }
    return null;
}

// Latest-only proof plus same-consumer settle for one typed cause: the
// four minted publications carry one identical focusRequest row; the
// consumer applies ONLY the latest against the genuine observation with a
// stateful env; duplicates stay silent; the null envelope retires; then
// the SAME consumer settles via its actual feedback rows and mock backend
// facts through the genuine production capture and encoder, and the core
// retires the request. The production entry never receives the issuing or
// intermediate replies.
async function proveLatestOnly(h: Harness, dispatch: number, minted: Minted, opts: {
    cause: string;
    target: string;
    cmdSeq: string | null;
    expectArrival: boolean;
    extraFocusChecks?: (issued: NonNullable<ApplyEnv["reply"]["focusRequest"]>, latest: ApplyEnv["reply"]) => void;
}): Promise<void> {
    const { replies, revs } = minted;
    const closes = replies.map((r) => r.focusRequest);
    const firstReq = closes[0];
    if (firstReq === null || firstReq === undefined) {
        throw new Error("unreachable");
    }
    assert.ok(closes[0] !== null && closes[1] !== null && closes[2] !== null && closes[3] !== null, "all four genuine publications mint focusRequest");
    assert.deepEqual(closes[1], closes[0], "first re-emission is identical");
    assert.deepEqual(closes[2], closes[0], "second re-emission is identical");
    assert.deepEqual(closes[3], closes[0], "third re-emission is identical");
    const issued = firstReq;
    assert.equal(issued.cause, opts.cause, "typed core cause, never inferred");
    assert.equal((issued.kind === "window" ? issued.target : ""), opts.target, "frozen target exact");
    assert.equal(issued.cmdSeq ?? null, opts.cmdSeq, "command correlation exact");
    if (opts.expectArrival) {
        assert.ok(issued.afterShown !== null && issued.afterShown !== undefined, "selection-backed request carries frozen arrival deps");
    } else {
        assert.ok(issued.afterShown === null || issued.afterShown === undefined, "request without selection backing carries no arrival deps");
    }
    opts.extraFocusChecks?.(issued, replies[3] as ApplyEnv["reply"]);
    assert.equal(issued.rev, revs[0], "focus rev is the immutable issuing rev");
    assert.notEqual(issued.rev, revs[3], "issuing rev differs from the latest publication rev");
    // Consumer: a fresh adapter that never observed the issuing or
    // intermediate publications applies ONLY the latest.
    const latest = replies[3] as ApplyEnv["reply"];
    const state = new WorldAdapterState(latest.adapter, "owner-a");
    assert.ok(state.onDiscovery(latest.gen, latest.adapter), "consumer binds the genuine generation");
    state.invalidate();
    const flight = state.beginCapture(latest.source, null);
    assert.ok(flight !== null, "consumer opens the genuine source flight");
    assert.deepEqual(
        state.acceptReply(latest, latest.source, state.currentInvalid),
        { applied: true, reason: "accepted" },
    );
    const wins = (latest.windows as Array<{ win: string; out: string; ws: string }>).map((w) => ({
        win: w.win, out: w.out, ws: w.ws,
    }));
    const report = genuineReportOf(minted.requests[3] as string);
    assert.deepEqual(
        wins.map((w) => w.win).sort(),
        report.windows.map((w) => w.win).sort(),
        "consumer window set exact against the genuine report",
    );
    const focusRow = latest.focusRequest;
    assert.ok(focusRow !== null, "genuine focus row present on the latest publication");
    // Consumer refs are the actual fake-native lifetimes, so the stateful
    // env below and the later genuine settlement capture share one truth.
    const liveRefs = new Map<string, object>();
    for (const w of wins) {
        const live = winById(h, w.win) as unknown as object;
        assert.ok(live !== undefined, `fake native carries ${w.win}`);
        liveRefs.set(w.win, live);
    }
    const observation = consumerObs(report, liveRefs);
    const refs = new Map<string, object>();
    for (const domain of observation.domains) {
        for (const w of domain.windows) {
            refs.set(w.win, w.ref);
        }
    }
    // Homes and frames start from the genuine report. The selector uses
    // the live fake surface, while focus updates the mock foreground.
    const fg: { current: string | null } = { current: report.focused };
    const focusCalls: string[] = [];
    const appliedRevs: string[] = [];
    const liveHome = new Map<string, { out: string; ws: string }>();
    const liveRect = new Map<string, { x: number; y: number; w: number; h: number }>();
    for (const w of report.windows) {
        liveHome.set(w.win, { out: w.out, ws: w.nativeWs as string });
        liveRect.set(w.win, { x: w.rect[0], y: w.rect[1], w: w.rect[2], h: w.rect[3] });
    }
    const surface = h.workspace as {
        desktops: FakeDesktop[];
        currentDesktopForScreen: (screen: { name: string }) => FakeDesktop;
        setCurrentDesktopForScreen: (desk: FakeDesktop, screen: { name: string }) => void;
    };
    const outs = new Map(report.native.map(({ out }) => [out, { name: out }]));
    const desktop = (native: string): FakeDesktop | null =>
        surface.desktops.find((desk) => desk.id === native) ?? null;
    const current = (out: string): string | null => {
        const screen = outs.get(out);
        return screen === undefined ? null : surface.currentDesktopForScreen(screen).id;
    };
    const select = (out: string, native: string): boolean => {
        const screen = outs.get(out);
        const desk = desktop(native);
        if (screen === undefined || desk === null) return false;
        surface.setCurrentDesktopForScreen(desk, screen);
        return true;
    };
    const rosterSpend = createWorldRosterSpendState();
    const roster: { feedback?: WorldRosterFeedback } = {};
    const watermark = state.currentInvalid;
    const idOf = (ref: object): string | null => {
        for (const [id, r] of refs) {
            if (r === ref) {
                return id;
            }
        }
        return null;
    };
    const countingApply = (reply: ApplyEnv["reply"]): ReturnType<typeof applyWorldReply> => {
        const plan = reply.rosterPlan;
        appliedRevs.push(reply.rev);
        return applyWorldReply({
            state,
            observation,
            reply,
            dispatchWatermark: watermark,
            takeResult: null,
            log: () => undefined,
            isStillListed: (ref) => idOf(ref) !== null,
            readActiveWindowId: () => fg.current,
            readWindowId: (ref) => idOf(ref),
            readLiveRect: (ref) => {
                const id = idOf(ref);
                return id === null ? null : liveRect.get(id) ?? null;
            },
            readLiveMembership: (ref) => {
                const id = idOf(ref);
                const home = id === null ? undefined : liveHome.get(id);
                return home === undefined ? null : { ...home };
            },
            readLiveSafety: () => ({ minimized: false, fullscreen: false, maximized: false, sticky: false }),
            readLiveVisibility: () => ({ minimized: false, hostHidden: false, visible: true }),
            setGeometry: (ref, rect) => {
                const id = idOf(ref);
                if (id === null) {
                    return false;
                }
                liveRect.set(id, { ...rect });
                return true;
            },
            setMembership: () => { throw new Error("no membership here"); },
            sendToOutput: () => { throw new Error("no send here"); },
            resolveOutput: (out) => outs.get(out) ?? null,
            resolveDesktop: desktop,
            switchView: (deskRef, outRef) => {
                const desk = surface.desktops.find((candidate) => candidate === deskRef);
                const screen = [...outs.values()].find((candidate) => candidate === outRef);
                return desk !== undefined && screen !== undefined && select(screen.name, desk.id);
            },
            ...(plan === undefined ? {} : { runRoster: (focus, memberArrived) => {
                const settled = applyWorldRoster(plan, {
                    fresh: () => state.boundGen === reply.gen && state.lastAcceptedRev === reply.rev &&
                        state.currentInvalid === watermark && !observation.gesture,
                    read: () => {
                        const order = surface.desktops.map((desk) => desk.id);
                        const currents = new Map<string, string>();
                        for (const out of outs.keys()) {
                            const native = current(out);
                            if (native === null) return null;
                            currents.set(out, native);
                        }
                        const occupants = new Map(order.map((native) => [native, new Map<string, string>()]));
                        for (const win of h.wins) {
                            for (const desk of win.desktops) occupants.get(desk.id)?.set(win.internalId, win.output.name);
                        }
                        return { order, currents, occupants };
                    },
                    memberHome: (id) => {
                        const win = h.wins.find((candidate) => candidate.internalId === id);
                        return win?.desktops.length === 1
                            ? { out: win.output.name, native: win.desktops[0]!.id } : null;
                    },
                    canAffect: (win) => refs.has(win),
                    canWrite: (out) => outs.has(out),
                    // This plan only changes the selector; any other roster mutation cannot settle.
                    canRemove: () => false,
                    append: () => false,
                    move: () => false,
                    select,
                    remove: () => false,
                    memberArrived,
                    focus,
                }, rosterSpend);
                assert.equal(settled.stopped, null, "genuine roster plan settles synchronously");
                if (settled.feedback !== null) roster.feedback = settled.feedback;
            } }),
            createDesktop: () => null,
            removeDesktop: () => false,
            focusWindow: (ref) => {
                const id = idOf(ref);
                if (id === null) {
                    return false;
                }
                focusCalls.push(id);
                fg.current = id;
                return true;
            },
            desktopOccupants: () => ({ total: 0, readable: true }),
            desktopVisible: (id) => [...outs.keys()].some((out) => current(out) === id),
            readLiveView: current,
            desktopById: desktop,
            minDesktops: 2,
        });
    };
    // SKIP by construction: the issuing and both intermediate replies
    // (indices 0, 1, 2) are never passed to applyWorldReply; only the
    // latest (index 3) applies.
    const viewWritesBefore = h.viewWrites.length;
    const first = countingApply(latest);
    assert.equal(first.effects, 1, "latest publication dispatches exactly once");
    assert.deepEqual(focusCalls, [(issued.kind === "window" ? issued.target : "")], "one native setter names the frozen target");
    assert.deepEqual(appliedRevs, [revs[3]], "only the latest publication reached apply");
    const rows = state.focusFeedbacksForReport();
    assert.equal(rows.length, 1, "one raw feedback row");
    assert.equal(rows[0]?.id, issued.id, "feedback id preserved");
    assert.equal(rows[0]?.target, (issued.kind === "window" ? issued.target : ""), "feedback target preserved");
    assert.equal(rows[0]?.rev, issued.rev, "feedback carries the immutable issuing rev, not the publication rev");
    assert.deepEqual(rows[0]?.disposition, { kind: "called", setter: "accepted" }, "truthful raw disposition");
    assert.equal(rows[0] && "reason" in rows[0] ? rows[0].reason : undefined, "", "ordinary call carries no reason");
    assert.equal(rows[0]?.pre, report.focused, "truthful raw pre from the genuine report");
    assert.equal(rows[0]?.post, (issued.kind === "window" ? issued.target : ""), "truthful raw post");
    assert.equal(rows[0]?.foregroundProven, true, "fresh post proves the target");
    assert.equal(rows[0]?.attemptMs, latest.clock, "write stamp is the latest broker clock");
    if (opts.expectArrival) {
        const members = (issued.afterShown as { members: Array<{ win: string }> }).members.map((m) => m.win);
        assert.deepEqual((rows[0]?.arrival ?? []).map((b) => b.win), members, "arrival samples exactly the frozen members");
        assert.deepEqual(h.viewWrites.slice(viewWritesBefore), ["out->ws2"], "latest plan selects the native target once");
        const plan = latest.rosterPlan;
        assert.ok(plan !== undefined, "populated selection publishes a roster plan");
        assert.equal(roster.feedback?.op, plan.op, "selector feedback names the genuine roster operation");
        assert.equal(roster.feedback?.rev, plan.rev, "selector feedback names the applied roster publication");
        assert.deepEqual(roster.feedback?.steps, [{
            step: plan.views[0]?.step,
            status: "applied",
            before: { kind: "current", native: "ws1" },
            after: { kind: "current", native: "ws2" },
        }], "roster feedback proves the live selector transition");
        for (const b of rows[0]?.arrival ?? []) {
            assert.equal(b.obs, latest.obs, "bracket obs is the latest reply obs");
        }
    } else {
        assert.deepEqual(rows[0]?.arrival ?? [], [], "request without afterShown rides empty arrival");
    }
    // Two unchanged redeliveries of the latest stay silent.
    const second = countingApply(latest);
    assert.equal(second.effects, 0, "first redelivery is duplicate-spent");
    const third = countingApply(latest);
    assert.equal(third.effects, 0, "second redelivery is duplicate-spent");
    assert.deepEqual(focusCalls, [(issued.kind === "window" ? issued.target : "")], "still exactly one native setter overall");
    assert.equal(state.focusFeedbacksForReport().length, 1, "still one feedback row");
    assert.equal(h.viewWrites.length, viewWritesBefore + Number(opts.expectArrival), "redeliveries never rewrite the selector");
    // Null envelope retires through the actual accounting path. The
    // retained feedback rows survive retirement (they ride until the core
    // incorporates them).
    assert.equal(state.observeFocusEnvelope(null, latest.gen), "absent", "null retires");
    assert.ok(!state.isCurrentFocusRequest(issued, latest.gen), "retired record no longer current");
    const actualFeedback = state.focusFeedbacksForReport();
    assert.equal(actualFeedback.length, 1, "settlement carries the actual feedback row");
    // Sync the genuine fake foreground to the mock focus result. The roster
    // selector already changed the live surface inside the same apply.
    try {
        (h.workspace as { activeWindow: unknown }).activeWindow = winById(h, (issued.kind === "window" ? issued.target : ""));
    } catch (error) {
        void error;
        h.activeRef = winById(h, (issued.kind === "window" ? issued.target : ""));
    }
    assert.equal(h.activeRef?.internalId, (issued.kind === "window" ? issued.target : ""), "fake native foreground names the spent target");
    // Same-consumer settle: a fresh report built via the genuine
    // production capture and encoder carries the actual feedback rows and
    // the truthful target observation to the core, which retires the
    // request. The production entry never receives the issuing or
    // intermediate replies: its dispatch stays unanswered.
    const bindMap = new Map<string, { logical: string; out: string }>();
    for (const row of (latest.workspaces as Array<{ out: string; id: string; bind: string }>)) {
        if (row.bind !== "") {
            bindMap.set(`${row.out}\u0000${row.bind}`, { logical: row.id, out: row.out });
        }
    }
    const settleObs = captureWorldObservation({
        nativePerOutput: true,
        workspace: h.workspace,
        readMode: () => "per-output-local",
        readGap: () => 8,
        readOuterGap: () => 0,
        gestureActive: () => false,
        knownClosed: () => [],
        logicalBindingOf: (nativeId, out) => {
            if (out !== undefined) {
                const hit = bindMap.get(`${out}\u0000${nativeId}`);
                return hit === undefined
                    ? null
                    : { logical: hit.logical, out: hit.out, pin: false, disp: false, managed: true };
            }
            for (const [key, value] of bindMap) {
                if (key.endsWith(`\u0000${nativeId}`)) {
                    return { logical: value.logical, out: value.out, pin: false, disp: false, managed: true };
                }
            }
            return null;
        },
        isFloating: () => false,
    });
    assert.ok(settleObs !== null, "genuine settlement capture reads");
    assert.equal(settleObs.focusedGlobal, (issued.kind === "window" ? issued.target : ""), "truthful target observation reaches the core");
    assert.equal(settleObs.foregroundKnown, true, "settlement proves the foreground");
    const inner = buildWorldReportV4InnerJson({
        focusChanges: null,
        observation: settleObs,
        creationAttempts: [],
        frameAttempts: [],
        memberAttempts: [],
        viewAttempts: [],
        stateAttempts: [],
        focusFeedbacks: actualFeedback,
        intentRecords: [],
        ...(roster.feedback === undefined ? {} : { rosterFeedback: roster.feedback }),
    });
    assert.ok(inner !== null, "genuine production encoder spells the settlement report");
    const innerValue = JSON.parse(inner) as Record<string, unknown>;
    assert.deepEqual(innerValue["rosterFeedback"], roster.feedback, "settlement carries the actual roster feedback");
    assert.equal(innerValue["focused"], (issued.kind === "window" ? issued.target : ""), "settlement bytes carry the truthful target");
    assert.equal(
        innerValue["cursorHit"] ?? null,
        innerValue["cursorWindow"] ?? null,
        "cursorHit mirrors the captured windowAt fact",
    );
    const sentFeedback = innerValue["focusFeedback"] as Array<Record<string, unknown>>;
    assert.equal(sentFeedback.length, 1, "settlement bytes carry the actual feedback row");
    assert.equal(sentFeedback[0]?.["id"], issued.id, "settled feedback id exact");
    assert.equal(sentFeedback[0]?.["target"], (issued.kind === "window" ? issued.target : ""), "settled feedback target exact");
    assert.equal(sentFeedback[0]?.["rev"], issued.rev, "settled feedback rev is the issuing rev");
    assert.deepEqual(sentFeedback[0]?.["disposition"], { kind: "called", setter: "accepted" }, "settled feedback disposition truthful");
    const settleEnvelope = JSON.parse(minted.requests[3] as string) as Record<string, unknown>;
    const settleAdapter = settleEnvelope["adapter"] as string;
    const settleGen = settleEnvelope["gen"] as string;
    const settleInvalid = settleEnvelope["nativeInvalid"] as string;
    const seqBase = Number.parseInt(settleEnvelope["sourceSeq"] as string, 10);
    assert.ok(Number.isInteger(seqBase), "genuine capture carries a canonical sourceSeq");
    assert.ok(typeof settleInvalid === "string", "genuine capture carries the native watermark");
    const settlePayload = buildCaptureEnvelope(
        settleAdapter,
        settleGen,
        `settle-${issued.id}`,
        String(seqBase + 100),
        settleInvalid,
        inner,
    );
    const rawSettle = await h.bridge.send("DescribeWorld", settlePayload);
    const parsedSettle = parseWorldReply(rawSettle);
    assert.ok(parsedSettle !== null && isCoreWorldReply(parsedSettle), "genuine broker reply parses as a core reply");
    if (!isCoreWorldReply(parsedSettle)) {
        throw new Error("unreachable");
    }
    assert.equal(parsedSettle.focusRequest ?? null, null, "retained request retires after delivery");
    // The issuing and intermediate replies never reached any adapter: only
    // the latest publication applied here, and the production entry's own
    // dispatch stays unanswered below.
    assert.ok(
        appliedRevs.length === 3 && appliedRevs.every((rev) => rev === revs[3]),
        "only the latest publication reached apply, redelivered twice",
    );
    assert.ok(!h.answered.has(dispatch), "production entry never received the issuing reply");
    assert.equal(h.replies.get(dispatch), undefined, "no issuing bytes were delivered");
    assert.deepEqual(focusCalls, [(issued.kind === "window" ? issued.target : "")], "still exactly one native setter overall");
}

async function settleSinglePopulatedDesktop(h: Harness): Promise<string> {
    const gen = await discover(h);
    await h.settle();
    assert.equal(lastDescribeReply(h)["rosterPlan"], undefined, "the seeded native spare settles startup");
    const desktops = h.workspace["desktops"] as FakeDesktop[];
    assert.deepEqual(desktops.map((desktop) => desktop.id), ["ws1", "ws2"], "startup preserves the KDE floor");
    assert.deepEqual(h.viewWrites, [], "startup does not switch away from the populated desktop");
    return gen;
}

describe("world retained focus requests genuine producer", () => {
    it("skips the issuing and intermediate positive-close publications; latest applies once with the issuing rev", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"], { desktops: ["ws1", "ws2"] });
        try {
            await settleSinglePopulatedDesktop(h);
            // Focus history win-a -> win-c -> win-b, so the MRU survivor
            // excluding the closed win-b is win-c.
            h.activeRef = winById(h, "win-c");
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            await h.settle();
            h.activeRef = winById(h, "win-b");
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            await h.settle();
            // Positive close of the focused lifetime with the host fallback
            // already on win-a (never the frozen winner win-c).
            const at = h.wins.findIndex((w) => w.internalId === "win-b");
            assert.ok(at >= 0, "win-b present before close");
            const [removed] = h.wins.splice(at, 1);
            h.activeRef = winById(h, "win-a");
            const from = h.calls.length;
            h.fire("windowRemoved", removed);
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            const dispatch = await awaitDispatch(h, from);
            assert.equal(h.activeRef?.internalId, "win-a", "close capture carries the win-a fallback");
            const minted = await mintFour(h, dispatch);
            await proveLatestOnly(h, dispatch, minted, {
                cause: "positive-close",
                target: "win-c",
                cmdSeq: null,
                expectArrival: false,
            });
        } finally {
            await h.stop();
        }
    });

    it("skips the issuing and intermediate automatic-admission publications; latest applies once with the issuing rev", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], { desktops: ["ws1", "ws2"] });
        try {
            await settleSinglePopulatedDesktop(h);
            const fresh = attachWindow(h, "win-new", { x: 600, y: 0, width: 200, height: 200 });
            const from = h.calls.length;
            h.fire("windowAdded", fresh);
            h.runTimers();
            const dispatch = await awaitDispatch(h, from);
            const minted = await mintFour(h, dispatch);
            await proveLatestOnly(h, dispatch, minted, {
                cause: "automatic-admission",
                target: "win-new",
                cmdSeq: null,
                expectArrival: false,
            });
        } finally {
            await h.stop();
        }
    });

    it("skips the issuing and intermediate explicit-command publications; latest applies once with the issuing rev", async () => {
        // The two populated cells need a third, empty native spare before a command can drain.
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c", "win-d"], { desktops: ["ws1", "ws2", "ws3"] });
        try {
            winById(h, "win-c").desktops = [deskById(h, "ws2")];
            winById(h, "win-d").desktops = [deskById(h, "ws2")];
            await discover(h);
            await h.settle();
            assert.equal(lastDescribeReply(h)["rosterPlan"], undefined, "startup roster is settled before selection");
            assert.deepEqual(
                (h.workspace["desktops"] as FakeDesktop[]).map((desktop) => desktop.id),
                ["ws1", "ws2", "ws3"],
                "startup keeps both populated desktops and their trailing spare in native order",
            );
            assert.deepEqual(h.viewWrites, [], "startup does not switch away from the origin");
            const from = h.calls.length;
            h.handle.requestWorkspaceSelect(2);
            const dispatch = await awaitDispatch(h, from);
            const issuing = JSON.parse(h.calls[dispatch]?.payload as string) as { inlineCommands?: Array<Record<string, unknown>> };
            assert.equal(issuing.inlineCommands?.length, 1, "selection rides the issuing capture inline");
            assert.equal(issuing.inlineCommands?.[0]?.["op"], "select-numbered", "issuing inline command is the numbered selection");
            const minted = await mintFour(h, dispatch);
            await proveLatestOnly(h, dispatch, minted, {
                cause: "explicit-command",
                target: "win-c",
                cmdSeq: "1",
                expectArrival: true,
                extraFocusChecks: (issued, latest) => {
                    const after = issued.afterShown as {
                        members: Array<{ win: string; out: string; ws: string }>;
                        views: Array<{ out: string; ws: string }>;
                        selected: Array<{ out: string; ws: string }>;
                        departing: Array<{ out: string; ws: string }>;
                    };
                    assert.deepEqual(
                        after.members.map((m) => m.win).sort(),
                        ["win-c", "win-d"],
                        "frozen member set exact",
                    );
                    for (const m of after.members) {
                        assert.equal(m.out, "out", "frozen member output exact");
                        assert.equal(m.ws, issued.ws, "frozen members share the target logical scope");
                        assert.equal(nativeOf(latest, m.out, m.ws), "ws2", "frozen member binds the selected native");
                    }
                    assert.ok(after.selected.length > 0, "frozen selected scopes present");
                    for (const scope of [...after.views, ...after.selected]) {
                        assert.equal(scope.ws, issued.ws, "frozen view/selected scope is the target scope");
                    }
                    assert.ok(
                        after.departing.some((s) => s.ws !== issued.ws),
                        "frozen departing scope differs from the target",
                    );
                },
            });
        } finally {
            await h.stop();
        }
    });

    it("skips the issuing and intermediate focus-follows-cursor publications; latest applies once with the issuing rev", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], { desktops: ["ws1", "ws2"] });
        try {
            const gen = await settleSinglePopulatedDesktop(h);
            // Observation-side enablement only: the settings revision rides
            // the genuine DiscoverWorld settings lane and the pointer
            // facts ride the genuine fake native (cursorPos plus a
            // hit-test windowAt) through the production capture and
            // encoder into the core. The focus request itself stays
            // core-minted.
            const settings = JSON.stringify({
                type: "settings", v: 4, adapter: "test-adapter", gen,
                req: "settings-ffc", rev: "2", values: { focusFollowsCursor: true },
            });
            const settingsReply = JSON.parse(await h.bridge.send("DiscoverWorld", settings)) as Record<string, unknown>;
            assert.equal(settingsReply["status"], "accepted", "core accepts the focus-follows-cursor settings");
            // Point at win-b's settled frame, not its pre-layout seed.
            // Keep the native hit test installed from dispatch through settlement.
            const target = winById(h, "win-b").frameGeometry;
            const cursor = { x: target.x + Math.floor(target.width / 2), y: target.y + Math.floor(target.height / 2) };
            h.workspace["cursorPos"] = cursor;
            (h.workspace as Record<string, unknown>)["windowAt"] = (point: { x: number; y: number }) =>
                h.wins.filter((w) => {
                    const f = w.frameGeometry as { x: number; y: number; width: number; height: number };
                    return point.x >= f.x && point.x < f.x + f.width && point.y >= f.y && point.y < f.y + f.height;
                });
            try {
                const from = h.calls.length;
                h.fire("desktopsChanged");
                h.runTimers();
                const dispatch = await awaitDispatch(h, from);
                const envelope = JSON.parse(h.calls[dispatch]!.payload) as { report: Record<string, unknown> };
                assert.deepEqual(envelope.report["cursor"], [cursor.x, cursor.y], "capture carries the live target point");
                assert.equal(envelope.report["cursorWindow"], "win-b", "capture hit-tests the live win-b lifetime");
                assert.equal(envelope.report["cursorHit"], "win-b", "wire mirrors that same hit into the core");
                const minted = await mintFour(h, dispatch);
                await proveLatestOnly(h, dispatch, minted, {
                    cause: "focus-follows-cursor",
                    target: "win-b",
                    cmdSeq: null,
                    expectArrival: false,
                });
            } finally {
                delete (h.workspace as Record<string, unknown>)["windowAt"];
                (h.workspace as Record<string, unknown>)["cursorPos"] = { x: 2, y: 100 };
            }
        } finally {
            await h.stop();
        }
    });

    async function provePinnedDirectionalFocus(h: Harness, direction: "left" | "right", floating: boolean): Promise<void> {
        const origin = winById(h, "win-a");
        const target = winById(h, "win-b");
        const originFrame = { ...origin.frameGeometry };
        const targetFrame = { ...target.frameGeometry };
        const settledRows = lastDescribeReply(h)["windows"] as Array<Record<string, unknown>>;
        for (const win of [origin, target]) {
            assert.equal(settledRows.find((row) => row["win"] === win.internalId)?.["floating"], floating);
        }
        assert.equal(target.onAllDesktops, true);
        assert.deepEqual(target.desktops, []);
        assert.equal(direction, targetFrame.x < originFrame.x ? "left" : "right");
        assert.equal(h.activeRef?.internalId, "win-a");
        const writes = [h.geometryWrites, h.viewWrites, h.sharedViewWrites, h.outputWrites, h.nativeStateWrites];
        const counts = writes.map((log) => log.length);
        const focusCount = h.focused.length;
        const membershipWrites: string[] = [];
        for (const win of [origin, target]) {
            const descriptor = Object.getOwnPropertyDescriptor(win, "desktops");
            assert.ok(descriptor?.set !== undefined);
            Object.defineProperty(win, "desktops", {
                ...descriptor,
                set(refs: FakeDesktop[]) {
                    membershipWrites.push(win.internalId);
                    descriptor.set?.call(win, refs);
                },
            });
        }

        const from = h.calls.length;
        h.handle.requestFocus(direction);
        const dispatch = await awaitDispatch(h, from);
        const issuing = JSON.parse(h.calls[dispatch]?.payload as string) as {
            inlineCommands?: Array<Record<string, unknown>>;
            report: { windows: GenuineReportWindow[] };
        };
        assert.equal(issuing.inlineCommands?.length, 1);
        assert.equal(issuing.inlineCommands?.[0]?.["op"], "focus-directional");
        assert.equal(issuing.inlineCommands?.[0]?.["direction"], direction);
        const targetRow = issuing.report.windows.find((w) => w.win === "win-b");
        assert.ok(targetRow !== undefined, "genuine report carries the pinned target");
        assert.equal(targetRow.nativeWs ?? null, null);
        assert.equal(targetRow.sticky, true);
        assert.deepEqual(targetRow.rect, [targetFrame.x, targetFrame.y, targetFrame.width, targetFrame.height]);

        await h.flushAt(dispatch);
        const reply = parseWorldReply(h.replies.get(dispatch) as string);
        assert.ok(reply !== null && isCoreWorldReply(reply));
        const issued = reply.focusRequest;
        assert.ok(issued?.kind === "window", "core grants focus to an already-pinned window");
        assert.equal(issued.cause, "explicit-command");
        assert.equal(issued.target, "win-b");
        assert.equal(issued.out, "out");
        assert.equal(issued.afterShown ?? null, null);
        assert.deepEqual(h.focused.slice(focusCount), ["win-b"], "native focus setter names the pinned target exactly once");
        assert.equal(h.activeRef?.internalId, "win-b");

        await h.settle();
        const settled = h.calls.slice(dispatch + 1).flatMap((call) => {
            if (call.method !== "DescribeWorld") return [];
            const envelope = JSON.parse(call.payload) as { report?: { focusFeedback?: Array<Record<string, unknown>> } };
            return envelope.report?.focusFeedback?.filter((row) => row["id"] === issued.id) ?? [];
        });
        assert.equal(settled.length, 1);
        assert.equal(settled[0]?.["target"], "win-b");
        assert.equal(settled[0]?.["rev"], issued.rev);
        assert.deepEqual(settled[0]?.["disposition"], { kind: "called", setter: "accepted" });
        assert.equal(settled[0]?.["pre"], "win-a");
        assert.equal(settled[0]?.["post"], "win-b");
        assert.equal(settled[0]?.["foregroundProven"], true);
        assert.equal(lastDescribeReply(h)["focusRequest"] ?? null, null, "core retires the proven focus request");
        assert.deepEqual(h.focused.slice(focusCount), ["win-b"]);
        assert.deepEqual(writes.map((log) => log.length), counts, "focus writes no geometry, view, output or native state");
        assert.deepEqual(membershipWrites, []);
        assert.deepEqual(origin.frameGeometry, originFrame);
        assert.deepEqual(target.frameGeometry, targetFrame);
    }

    it("settles directional focus to an admitted tile later pinned by KDE", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], { desktops: ["ws1", "ws2"] });
        try {
            await settleSinglePopulatedDesktop(h);
            const origin = winById(h, "win-a");
            const target = winById(h, "win-b");
            const originFrame = { ...origin.frameGeometry };
            const targetFrame = { ...target.frameGeometry };
            const geometryCount = h.geometryWrites.length;
            // Pin outside OmniTiler after core has admitted the tile.
            target.desktops = [];
            for (const changed of target.__signals.desktopsChanged.handlers) changed();
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
            assert.equal(h.geometryWrites.length, geometryCount, "the native pin doesn't reflow the tiles");
            assert.deepEqual(origin.frameGeometry, originFrame);
            assert.deepEqual(target.frameGeometry, targetFrame);
            await provePinnedDirectionalFocus(h, "left", false);
        } finally {
            await h.stop();
        }
    });
    it("settles a directional focus command to a lifecycle-pinned float through the production entry", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], {
            desktops: ["ws1", "ws2"], withIntentStore: true, withNativePreimage: true,
        });
        try {
            await discover(h);
            await h.settle();
            const pinned = winById(h, "win-b");
            h.activeRef = pinned;
            h.fire("windowActivated", pinned);
            h.runTimers();
            await h.settle();
            let from = h.calls.length;
            h.handle.requestSticky();
            await h.flushAt(await awaitDispatch(h, from));
            h.runTimers();
            await h.settle();
            assert.equal(pinned.onAllDesktops, true, "sticky shortcut pins win-b natively");
            assert.deepEqual(pinned.desktops, [], "pinned window carries the empty native desktop list");
            assert.deepEqual(h.nativeStateWrites, ["win-b@onAllDesktops:true"], "sticky-on writes the pin exactly once");
            assert.deepEqual(h.intentRetained, [
                { win: "win-b", data: "{\"v\":1,\"float\":true,\"stickyPrior\":false}" },
            ], "core-minted lifecycle intent row for the pinned float");
            const origin = winById(h, "win-a");
            h.activeRef = origin;
            h.fire("windowActivated", origin);
            h.runTimers();
            await h.settle();
            from = h.calls.length;
            h.handle.requestFloat();
            await h.flushAt(await awaitDispatch(h, from));
            h.runTimers();
            await h.settle();
            assert.deepEqual(h.intentRetained, [
                { win: "win-a", data: "{\"v\":1,\"float\":true,\"stickyPrior\":null}" },
                { win: "win-b", data: "{\"v\":1,\"float\":true,\"stickyPrior\":false}" },
            ], "lifecycle intent rows for pinned target and float origin");
            await provePinnedDirectionalFocus(h, "right", true);
        } finally {
            await h.stop();
        }
    });

    // Selection around a workspace whose remembered focus is pinned:
    // win-b is made active on ws2 and pinned there (KDE natively, or as
    // an OmniTiler sticky float), then selection commands move onto ws2
    // from another desktop, and away from ws2 while the pinned window is
    // focused. Onto selections actuate the native view onto ws2 and the
    // retained focus request names win-b; selecting away actuates onto
    // ws1 and names its remembered ordinary window win-a.
    //
    // Focus characterisation (shared with the populated-selection journey
    // in world-producer-journeys.test.ts): the core grant is evaluated
    // `deferred/not-ready` on the issuing capture - the adapter's own
    // selector echo is not an arrival witness, so no native focus setter
    // fires in this harness and the fake surface never re-focuses by
    // itself. The durable obligation is the retained `focusRequest`
    // survived in later replies; that is what these legs assert. The
    // actual fake focused window therefore stays the pre-switch window
    // after a selection lands - unlike real KWin, whose native desktop
    // switch itself focuses the remembered window (native fallback the
    // fake selector does not emulate); legs assert that stale actual
    // focus explicitly where it matters.
    //
    // Post-landing legs: commands issued straight after the switch lands
    // complete while the selection focus grant is still unproven -
    // numbered selection, directional focus, directional MoveWindow
    // inside the shown workspace, and ordinary membership moves into
    // and out of the sticky-backed workspace (with and without a
    // selection beforehand; see the move-in-with-selection leg for the
    // one fixture-proven refusal). Baseline evidence for the member
    // legs (pre-waiver): the move was inline `ready` but its transfer
    // stayed held with no roster plan, and the next numbered command
    // then failed `transfer-in-flight` - the held move wedged later
    // commands until the fence lifted.
    async function preparePinnedSelection(
        h: Harness,
        pinMode: "none" | "kde" | "omnitiler",
        fromNative: "ws1" | "ws2" | "ws3",
    ): Promise<{ v0: number; f0: number }> {
        winById(h, "win-b").desktops = [deskById(h, "ws2")];
        winById(h, "win-c").desktops = [deskById(h, "ws2")];
        const extra = h.wins.find((w) => w.internalId === "win-d");
        if (extra !== undefined) {
            extra.desktops = [deskById(h, "ws2")];
        }
        await discover(h);
        await h.settle();
        const nativeSwitch = (id: string): void => {
            (h.workspace["setCurrentDesktopForScreen"] as (d: FakeDesktop, s: { name: string }) => void)(
                deskById(h, id), { name: "out" },
            );
        };
        const activate = async (id: string): Promise<void> => {
            h.activeRef = winById(h, id);
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            await h.settle();
        };
        nativeSwitch("ws2");
        await activate("win-b");
        if (pinMode === "kde") {
            winById(h, "win-b").desktops = [];
            for (const changed of winById(h, "win-b").__signals.desktopsChanged.handlers) changed();
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
        } else if (pinMode === "omnitiler") {
            const from = h.calls.length;
            h.handle.requestSticky();
            await h.flushAt(await awaitDispatch(h, from));
            h.runTimers();
            await h.settle();
        }
        if (pinMode !== "none") {
            assert.equal(winById(h, "win-b").onAllDesktops, true, "win-b is pinned on ws2");
        }
        if (fromNative === "ws2") {
            assert.equal(h.activeRef?.internalId, "win-b", "pinned window focused on ws2 before selecting away");
        } else {
            nativeSwitch(fromNative);
            await activate("win-a");
            assert.equal(h.activeRef?.internalId, "win-a", "ordinary window active after leaving ws2");
        }
        const current = (h.workspace["currentDesktopForScreen"] as (s: { name: string }) => FakeDesktop)({ name: "out" });
        assert.equal(current.id, fromNative, "native view staged for the selection leg");
        return { v0: h.viewWrites.length, f0: h.focused.length };
    }

    function nativeCurrentOf(h: Harness): string {
        return (h.workspace["currentDesktopForScreen"] as (s: { name: string }) => FakeDesktop)({ name: "out" }).id;
    }

    async function selectAndDrain(h: Harness, select: () => void): Promise<number> {
        const from = h.calls.length;
        select();
        const dispatch = await awaitDispatch(h, from);
        await h.flushAt(dispatch);
        await h.settle();
        return dispatch;
    }

    function assertViewSelection(
        h: Harness,
        marks: { v0: number; f0: number },
        native: string,
        focusTarget: string,
        focusWs: string,
    ): void {
        assert.deepEqual(h.viewWrites.slice(marks.v0), [`out->${native}`], `selection actuates the native view onto ${native}`);
        assert.equal(nativeCurrentOf(h), native, `native view shows ${native} after selection`);
        assert.deepEqual(h.focused.slice(marks.f0), [], "no native focus setter dispatched: the selection grant stays unproven");
        const focus = lastDescribeReply(h)["focusRequest"] as Record<string, unknown> | null;
        assert.equal(focus?.["target"], focusTarget, "remembered window follows focus");
        assert.equal(focus?.["ws"], focusWs, "focus request names the selected logical workspace");
    }

    async function assertCapturesSettled(h: Harness): Promise<void> {
        const before = h.calls.length;
        h.runTimers();
        await h.settle();
        assert.equal(h.calls.length, before, "no further captures dispatch once settled (no loop)");
        assert.ok(
            h.calls.every((call, index) => call.method !== "DescribeWorld" || h.answered.has(index)),
            "no DescribeWorld capture is left unanswered",
        );
    }

    async function makeSelectionHarness(pinMode: "none" | "kde" | "omnitiler", wide = false, withCreation = false): Promise<Harness> {
        const ids = wide ? ["win-a", "win-b", "win-c", "win-d"] : ["win-a", "win-b", "win-c"];
        return makeHarness("win-a", ids, pinMode === "omnitiler"
            ? { desktops: ["ws1", "ws2", "ws3"], withIntentStore: true, withNativePreimage: true, withNativeCreation: withCreation }
            : { desktops: ["ws1", "ws2", "ws3"], withNativeCreation: withCreation });
    }

    // Two occupied desktops and no spare: the trailing leg must append a
    // fresh native desktop (the harness's faithful creation lane mints the
    // next ordinal id, `ws-3`).
    async function makeTrailingHarness(pinMode: "none" | "kde" | "omnitiler"): Promise<Harness> {
        return makeHarness("win-a", ["win-a", "win-b", "win-c", "win-d"], pinMode === "omnitiler"
            ? { desktops: ["ws1", "ws2"], withIntentStore: true, withNativePreimage: true, withNativeCreation: true }
            : { desktops: ["ws1", "ws2"], withNativeCreation: true });
    }

    it("unpinned trailing selection on an occupied spare appends a fresh native desktop (control)", async () => {
        const h = await makeTrailingHarness("none");
        try {
            assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2"], "no trailing spare native desktop at harness construction");
            const marks = await preparePinnedSelection(h, "none", "ws2");
            assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2", "ws-3"], "the staging appends the trailing native desktop");
            winById(h, "win-a").desktops = [deskById(h, "ws-3")];
            // Keep ws1 occupied (win-d natively there, not the later
            // sender win-c): vacating ws1 would leave a prunable
            // empty leading row and the core would relabel existing
            // natives instead of appending a fresh one.
            winById(h, "win-d").desktops = [deskById(h, "ws1")];
            const selectDispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(0));
            assert.equal(inlineOutcomeOf(h, selectDispatch)["outcome"], "ready", "trailing selection is ready");
            assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2", "ws-3", "ws-4"], "trailing selection appends a fresh native desktop when the spare is occupied");
            assert.deepEqual(h.viewWrites.slice(marks.v0), ["out->ws-4"], "trailing selection actuates the view onto the appended desktop");
            assert.equal(nativeCurrentOf(h), "ws-4", "native view shows the appended desktop");
            await userFocus(h, "win-c");
            const moveDispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(0, false));
            assert.equal(inlineOutcomeOf(h, moveDispatch)["outcome"], "ready", "ordinary send to the trailing workspace is ready");
            assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws-4"], "ordinary sibling membership lands on the appended desktop");
            const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
            assert.ok(transfers.every((t) => t["win"] !== "win-c"), "no transfer for the sent sibling remains held");
            await assertSubsequentNumbered(h, 1, "ws1");
            await assertCapturesSettled(h);
        } finally {
            await h.stop();
        }
    });

    it("unpinned remembered tile follows a numbered selection to its workspace (control)", async () => {
        const h = await makeSelectionHarness("none");
        try {
            const marks = await preparePinnedSelection(h, "none", "ws1");
            await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
            assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
        } finally {
            await h.stop();
        }
    });

    async function userFocus(h: Harness, id: string): Promise<void> {
        h.activeRef = winById(h, id);
        h.fire("windowActivated", h.activeRef);
        h.runTimers();
        await h.settle();
    }

    function inlineOutcomeOf(h: Harness, dispatch: number): Record<string, unknown> {
        const reply = JSON.parse(h.replies.get(dispatch) as string) as Record<string, unknown>;
        const inline = reply["inlineResults"] as Array<Record<string, unknown>>;
        assert.equal(inline.length, 1, "command rides exactly one inline result");
        return inline[0] as Record<string, unknown>;
    }

    async function assertSubsequentNumbered(h: Harness, index: number, native: string): Promise<void> {
        const before = h.viewWrites.length;
        const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(index));
        assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "subsequent numbered command is ready");
        assert.deepEqual(h.viewWrites.slice(before), [`out->${native}`], "subsequent numbered command writes its view");
        assert.equal(nativeCurrentOf(h), native, "native view shows the subsequent target");
    }

    // Logical-row oracles over the settled describe reply: live rows
    // carry `exist: true`; a pruned row is absent or tombstoned
    // (`exist: false`). Window rows name their logical workspace, so
    // ordinal relations read from row `order` without pinning any
    // incidental native desktop id chosen by a roster shrink.
    function assertLogicalRowAbsent(h: Harness, id: string): void {
        const rows = lastDescribeReply(h)["workspaces"] as Array<Record<string, unknown>>;
        assert.ok(Array.isArray(rows), "settled reply carries workspace rows");
        assert.ok(
            !rows.some((row) => row["id"] === id && row["exist"] === true),
            `logical row ${id} has left the settled reply`,
        );
    }

    function workspaceRowOrderOfWin(h: Harness, win: string): number {
        const wins = lastDescribeReply(h)["windows"] as Array<Record<string, unknown>>;
        const entry = wins.find((w) => w["win"] === win);
        assert.ok(entry !== undefined, `${win} carries a settled window row`);
        const rows = lastDescribeReply(h)["workspaces"] as Array<Record<string, unknown>>;
        const row = rows.find((r) => r["id"] === entry["ws"] && r["out"] === entry["out"] && r["exist"] === true);
        assert.ok(row !== undefined, `${win} homes to a live logical row in the settled reply`);
        return row["order"] as number;
    }

    async function landPinnedSelection(h: Harness, pinMode: "kde" | "omnitiler"): Promise<{ v0: number; f0: number }> {
        const marks = await preparePinnedSelection(h, pinMode, "ws1");
        await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
        assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
        assert.equal(h.activeRef?.internalId, "win-a", "actual fake focus stays the pre-switch window (no native fallback in the fake selector)");
        return marks;
    }

    async function unpinWinB(h: Harness, pinMode: "kde" | "omnitiler"): Promise<void> {
        if (pinMode === "kde") {
            winById(h, "win-b").desktops = [deskById(h, "ws2")];
            for (const changed of winById(h, "win-b").__signals.desktopsChanged.handlers) changed();
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
        } else {
            await userFocus(h, "win-b");
            const from = h.calls.length;
            h.handle.requestSticky();
            await h.flushAt(await awaitDispatch(h, from));
            h.runTimers();
            await h.settle();
        }
        assert.equal(winById(h, "win-b").onAllDesktops, false, "win-b unpinned");
        assert.deepEqual(winById(h, "win-b").desktops.map((d) => d.id), ["ws2"], "win-b back on its ws2 native home");
    }

    it("unpinned follow move into a populated workspace completes with a faithful hit test (control)", async () => {
        // Harness correction, isolated: the fake workspace has no
        // windowAt by default, so the production visibility reader
        // rides visible:null and every frozen shown proof defers.
        // Real KWin provides workspace.windowAt(point, -1) (repo
        // KDE port notes); installing the frame-containment hit test
        // this suite already uses for the cursor lane lets the
        // unpinned follow grant prove and the transfer retire. The
        // pinned twin still defers on the pinned member's strictly
        // null live membership (exact cause in the move-in legs).
        const h = await makeSelectionHarness("none");
        try {
            await preparePinnedSelection(h, "none", "ws1");
            (h.workspace as Record<string, unknown>)["windowAt"] = (point: { x: number; y: number }) =>
                h.wins.filter((w) => {
                    const f = w.frameGeometry as { x: number; y: number; width: number; height: number };
                    return point.x >= f.x && point.x < f.x + f.width && point.y >= f.y && point.y < f.y + f.height;
                });
            try {
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(2));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "control follow move in is ready");
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws2"], "win-a membership lands on ws2");
                assert.equal(nativeCurrentOf(h), "ws2", "follow view shows ws2");
                for (let round = 0; round < 3; round += 1) {
                    h.runTimers();
                    await h.settle();
                }
                const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                assert.ok(transfers.every((t) => t["win"] !== "win-a"), "control follow transfer retires once arrival is witnessed");
                const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "subsequent numbered command is ready after retirement");
            } finally {
                delete (h.workspace as Record<string, unknown>)["windowAt"];
            }
            await assertCapturesSettled(h);
        } finally {
            await h.stop();
        }
    });

    for (const pinMode of ["kde", "omnitiler"] as const) {
        it(`${pinMode}-pinned remembered window follows a numbered selection onto its workspace`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws1");
                await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
                assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned remembered window follows a Previous selection onto its workspace`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws1");
                await selectAndDrain(h, () => h.handle.requestWorkspacePrevious());
                assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned remembered window follows a relative-next selection onto its workspace`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws1");
                await selectAndDrain(h, () => h.handle.requestWorkspaceRelative(1));
                assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned remembered window follows a reverse relative selection onto its workspace`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws3");
                await selectAndDrain(h, () => h.handle.requestWorkspaceRelative(-1));
                assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned focused window stays behind when selecting away from its workspace`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws2");
                await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                assertViewSelection(h, marks, "ws1", "win-a", "ws-1");
                assert.equal(winById(h, "win-b").onAllDesktops, true, "pinned window remains pinned after selecting away");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned selection leaves the next numbered command ready and writing the view`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws1");
                await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
                assertViewSelection(h, marks, "ws2", "win-b", "ws-2");
                const before = h.viewWrites.length;
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                const reply = JSON.parse(h.replies.get(dispatch) as string) as Record<string, unknown>;
                const inline = reply["inlineResults"] as Array<Record<string, unknown>>;
                assert.equal(inline.length, 1, "subsequent selection rides exactly one inline command");
                assert.equal(inline[0]?.["outcome"], "ready", "subsequent numbered command is ready");
                assert.deepEqual(h.viewWrites.slice(before), ["out->ws1"], "subsequent numbered command writes the ws1 view");
                assert.equal(nativeCurrentOf(h), "ws1", "native view shows ws1 after the subsequent selection");
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned post-landing directional focus and MoveWindow complete on the shown workspace`, async () => {
            const h = await makeSelectionHarness(pinMode, true);
            try {
                const marks = await landPinnedSelection(h, pinMode);
                await userFocus(h, "win-c");
                const focusedBefore = h.focused.length;
                const focusDispatch = await selectAndDrain(h, () => h.handle.requestFocus("right"));
                assert.equal(inlineOutcomeOf(h, focusDispatch)["outcome"], "ready", "directional focus is ready straight after landing");
                assert.deepEqual(h.focused.slice(focusedBefore), ["win-d"], "directional focus lands on the tile right of win-c");
                assert.equal(h.activeRef?.internalId, "win-d", "win-d is actually focused");
                await assertCapturesSettled(h);
                await userFocus(h, "win-c");
                const geoBefore = h.geometryWrites.length;
                const cFrameBefore = { ...winById(h, "win-c").frameGeometry };
                const moveDispatch = await selectAndDrain(h, () => h.handle.requestMove("right"));
                assert.equal(inlineOutcomeOf(h, moveDispatch)["outcome"], "ready", "directional MoveWindow is ready straight after landing");
                assert.ok(h.geometryWrites.length > geoBefore, "MoveWindow reapplies geometry inside ws2");
                assert.notDeepEqual({ ...winById(h, "win-c").frameGeometry }, cFrameBefore, "win-c frame moves/resizes toward win-d");
                assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws2"], "MoveWindow keeps win-c membership on ws2");
                assert.deepEqual(h.focused.slice(marks.f0), ["win-d"], "the pinned win-b grant never dispatched a focus setter");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned ordinary move out of the sticky-backed workspace completes without a selection beforehand`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                await preparePinnedSelection(h, pinMode, "ws2");
                await userFocus(h, "win-c");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(1));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "move out is ready");
                assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws1"], "win-c membership lands on ws1");
                assert.equal(nativeCurrentOf(h), "ws1", "follow view shows ws1");
                const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                assert.ok(transfers.every((t) => t["win"] !== "win-c"), "no window transfer for win-c remains held");
                await assertSubsequentNumbered(h, 2, "ws2");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned ordinary move out completes with the selection grant still outstanding`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await landPinnedSelection(h, pinMode);
                await userFocus(h, "win-c");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(1));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "move out is ready with the grant outstanding");
                assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws1"], "win-c membership lands on ws1");
                assert.equal(nativeCurrentOf(h), "ws1", "follow view shows ws1");
                assert.deepEqual(h.focused.slice(marks.f0), [], "the pinned win-b grant never dispatched a focus setter");
                await assertSubsequentNumbered(h, 2, "ws2");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned ordinary non-follow move into the sticky-backed workspace completes without a selection beforehand`, async () => {
            // Non-follow separates member/roster settlement from the
            // follow selection: membership lands and no transfer stays
            // held. (The follow move-in leg below settles the same
            // way now that the vacated sole-source predecessor is
            // kept instead of pruned under the pinned home.)
            const h = await makeSelectionHarness(pinMode);
            try {
                await preparePinnedSelection(h, pinMode, "ws1");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(2, false));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "non-follow move in is ready");
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws2"], "win-a membership lands on ws2");
                assert.equal(nativeCurrentOf(h), "ws1", "non-follow keeps the origin view");
                const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                assert.deepEqual(transfers, [], "no transfer remains held after non-follow move-in");
                await assertSubsequentNumbered(h, 2, "ws2");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned move into the sticky-backed workspace with the grant outstanding is refused at the subject, without wedging`, async () => {
            // Fixture evidence: after landing, the only windows homed to
            // the shown ws2 are the pinned win-b (sticky, unsendable)
            // and win-c (already there); the actually focused win-a is
            // homed to ws1, off the shown workspace, so the mover
            // subject is refused before any roster step. No independent
            // subject exists in this harness for a move-in here.
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await landPinnedSelection(h, pinMode);
                assert.equal(h.activeRef?.internalId, "win-a", "actual fake focus is the stale win-a");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(2));
                const outcome = inlineOutcomeOf(h, dispatch);
                assert.equal(outcome["outcome"], "failed", "move-in subject is refused");
                assert.equal(outcome["kind"], "send-refused", "refusal is the send subject fence");
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws1"], "win-a membership unchanged");
                assert.deepEqual(h.focused.slice(marks.f0), [], "no focus setter dispatched");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned plain numbered destination with a pinned sibling accepts later commands`, async () => {
            // The pinned win-b is merely a sibling on the destination:
            // the remembered target is ordinary win-c. The view switch
            // lands and later numbered commands stay accepted, even
            // though the selection grant itself defers forever on the
            // pinned member's strictly null live membership. Prepared
            // on ws2, away to ws1, then numbered back onto the
            // sticky-backed workspace.
            const h = await makeSelectionHarness(pinMode);
            try {
                await preparePinnedSelection(h, pinMode, "ws2");
                await userFocus(h, "win-c");
                await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                assert.equal(nativeCurrentOf(h), "ws1", "away view shows ws1");
                const v0 = h.viewWrites.length;
                const f0 = h.focused.length;
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "numbered onto the pinned-sibling destination is ready");
                assert.deepEqual(h.viewWrites.slice(v0), ["out->ws2"], "view switch onto ws2 actuates");
                assert.equal(nativeCurrentOf(h), "ws2", "native view shows ws2");
                const focus = lastDescribeReply(h)["focusRequest"] as Record<string, unknown> | null;
                assert.equal(focus?.["target"], "win-c", "remembered ordinary target retained");
                assert.deepEqual(h.focused.slice(f0), [], "grant deferred on the pinned sibling member: no focus setter");
                assert.deepEqual(lastDescribeReply(h)["transfers"], [], "no transfer held by a plain selection");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned follow move into the sticky-backed workspace settles with the predecessor kept`, async () => {
            // Moving the sole ws1 window into the pinned home ws2
            // vacates ws1, the sole-source predecessor of that home.
            // The predecessor is now kept (removing it would renumber
            // the pinned home), so no prune relabel is needed: with
            // the faithful windowAt installed, the member write and
            // follow view switch land and the follow transfer
            // settles instead of staying held behind a deferred
            // grant, and the next numbered command runs.
            const h = await makeSelectionHarness(pinMode);
            try {
                await preparePinnedSelection(h, pinMode, "ws1");
                (h.workspace as Record<string, unknown>)["windowAt"] = (point: { x: number; y: number }) =>
                    h.wins.filter((w) => {
                        const f = w.frameGeometry as { x: number; y: number; width: number; height: number };
                        return point.x >= f.x && point.x < f.x + f.width && point.y >= f.y && point.y < f.y + f.height;
                    });
                try {
                    const v0 = h.viewWrites.length;
                    const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(2));
                    assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "follow move in is ready");
                    assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws2"], "member write lands on ws2");
                    assert.equal(nativeCurrentOf(h), "ws2", "follow view switch lands on ws2");
                    for (let round = 0; round < 3; round += 1) {
                        h.runTimers();
                        await h.settle();
                    }
                    const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                    assert.ok(
                        !transfers.some((t) => t["win"] === "win-a" && t["held"] === true),
                        "follow transfer for win-a settles with the predecessor kept",
                    );
                    const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                    assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready after settlement");
                    assert.deepEqual(h.viewWrites.slice(v0), ["out->ws2", "out->ws1"], "kept predecessor is selectable at ordinal 1 after settlement");
                    assert.equal(nativeCurrentOf(h), "ws1", "native view shows the kept predecessor");
                } finally {
                    delete (h.workspace as Record<string, unknown>)["windowAt"];
                }
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned trailing selection from the pinned workspace appends, sends the ordinary sibling, and the next selection actuates`, async () => {
            const h = await makeTrailingHarness(pinMode);
            try {
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2"], "no trailing spare native desktop at harness construction");
                const marks = await preparePinnedSelection(h, pinMode, "ws2");
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2", "ws-3"], "the pinned staging appends the trailing native desktop");
                winById(h, "win-a").desktops = [deskById(h, "ws-3")];
                // Keep ws1 occupied (win-d natively there, not the later
                // sender win-c): vacating ws1 would leave a prunable
                // empty leading row and the core would relabel existing
                // natives instead of appending a fresh one.
                winById(h, "win-d").desktops = [deskById(h, "ws1")];
                const selectDispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(0));
                assert.equal(inlineOutcomeOf(h, selectDispatch)["outcome"], "ready", "trailing selection is ready from the pinned workspace");
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2", "ws-3", "ws-4"], "trailing selection appends a fresh native desktop when the spare is occupied");
                assert.deepEqual(h.viewWrites.slice(marks.v0), ["out->ws-4"], "trailing selection actuates the view onto the appended desktop");
                assert.equal(nativeCurrentOf(h), "ws-4", "native view shows the appended desktop");
                await userFocus(h, "win-c");
                const moveDispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(0, false));
                assert.equal(inlineOutcomeOf(h, moveDispatch)["outcome"], "ready", "ordinary send to the trailing workspace is ready");
                assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws-4"], "ordinary sibling membership lands on the appended desktop");
                assert.equal(winById(h, "win-b").onAllDesktops, true, "pinned window stays pinned");
                const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                assert.ok(transfers.every((t) => t["win"] !== "win-c"), "no transfer for the sent sibling remains held");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned direct trailing send from the pinned workspace appends its destination and lands membership`, async () => {
            const h = await makeTrailingHarness(pinMode);
            try {
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2"], "no trailing spare native desktop at harness construction");
                await preparePinnedSelection(h, pinMode, "ws2");
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id), ["ws1", "ws2", "ws-3"], "the pinned staging appends the trailing native desktop");
                winById(h, "win-a").desktops = [deskById(h, "ws-3")];
                // Keep ws1 occupied (win-d natively there, not the later
                // sender win-c): vacating ws1 would leave a prunable
                // empty leading row and the core would relabel existing
                // natives instead of appending a fresh one.
                winById(h, "win-d").desktops = [deskById(h, "ws1")];
                h.activeRef = winById(h, "win-c");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(0, false));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "direct trailing send is ready from the pinned workspace");
                const desktopIds = ((h.workspace["desktops"] as FakeDesktop[] | undefined) ?? []).map((d) => d.id);
                assert.ok(desktopIds.includes("ws-4"), `direct trailing send appends its destination desktop, got ${desktopIds.join(",")}`);
                assert.deepEqual(winById(h, "win-c").desktops.map((d) => d.id), ["ws-4"], "sent sibling membership lands on the appended desktop");
                assert.equal(nativeCurrentOf(h), "ws2", "non-follow send keeps the pinned origin view");
                assert.equal(winById(h, "win-b").onAllDesktops, true, "pinned window stays pinned");
                const transfers = lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
                assert.ok(transfers.every((t) => t["win"] !== "win-c"), "no transfer for the sent sibling remains held");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned user focus elsewhere then unpin never dispatches the old grant`, async () => {
            const h = await makeSelectionHarness(pinMode);
            try {
                const marks = await landPinnedSelection(h, pinMode);
                assert.equal((lastDescribeReply(h)["focusRequest"] as Record<string, unknown> | null)?.["target"], "win-b", "grant outstanding at landing");
                await userFocus(h, "win-c");
                assert.equal(lastDescribeReply(h)["focusRequest"], null, "user focus retires the outstanding grant");
                assert.deepEqual(h.focused.slice(marks.f0), [], "old win-b request never dispatches after refocus elsewhere");
                await unpinWinB(h, pinMode);
                assert.deepEqual(h.focused.slice(marks.f0), [], "unpin dispatches no win-b focus setter");
                assert.equal(lastDescribeReply(h)["focusRequest"], null, "no grant outstanding after unpin");
                await userFocus(h, "win-c");
                const before = h.viewWrites.length;
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "selection away after unpin is ready");
                assert.deepEqual(h.viewWrites.slice(before), ["out->ws1"], "selection away writes ws1");
                assert.deepEqual(h.focused.slice(marks.f0), [], "old win-b request never dispatches after switch-away");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        // Sole-ordinary-ws1 predecessor retention (approved
        // 2026-12-31): on KDE keep an empty workspace while removing
        // it would renumber a workspace that is a pinned window's
        // home, and remove it once that no longer applies. With ws2
        // backed by the pinned win-b (onAllDesktops, so KWin hides
        // its home), the vacated predecessor (ws-1) is kept while
        // win-b stays pinned, so the ordinary follow/view transfer
        // lands normally and later numbered commands stay ready;
        // unpinning or closing the pin lets the predecessor prune
        // and the numbering relabels. Destination is never the
        // pinned ws2 (that arrival bracket is a separate limit).
        // Unpinned controls below complete by the prune relabel.
        async function stageSoleWs1(h: Harness, pinMode: "kde" | "omnitiler"): Promise<{ v0: number; f0: number }> {
            const marks = await preparePinnedSelection(h, pinMode, "ws1");
            winById(h, "win-d").desktops = [deskById(h, "ws3")];
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
            assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws1"], "sole ordinary window on ws1");
            assert.equal(winById(h, "win-b").onAllDesktops, true, "win-b pinned backing ws2");
            assert.equal(nativeCurrentOf(h), "ws1", "native view on ws1");
            assert.equal(h.activeRef?.internalId, "win-a", "sole ws1 window active");
            return marks;
        }

        async function kdeUnpinWinB(h: Harness): Promise<void> {
            winById(h, "win-b").desktops = [deskById(h, "ws2")];
            for (const changed of winById(h, "win-b").__signals.desktopsChanged.handlers) changed();
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
            assert.equal(winById(h, "win-b").onAllDesktops, false, "win-b unpinned natively");
        }

        async function closeWindowNative(h: Harness, id: string, fallback: string): Promise<void> {
            const at = h.wins.findIndex((w) => w.internalId === id);
            assert.ok(at >= 0, `${id} present before native close`);
            const [removed] = h.wins.splice(at, 1);
            h.activeRef = winById(h, fallback);
            h.fire("windowRemoved", removed);
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            await h.settle();
        }

        function heldTransfers(h: Harness): Array<Record<string, unknown>> {
            return lastDescribeReply(h)["transfers"] as Array<Record<string, unknown>>;
        }

        it(`${pinMode}-pinned sole-ws1 follow move to existing ordinary ws3 keeps the predecessor and lands`, async () => {
            const h = await makeSelectionHarness(pinMode, true, true);
            try {
                const marks = await stageSoleWs1(h, pinMode);
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(3));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "follow move inline is ready");
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws3"], "membership lands on the ordinary destination");
                assert.equal(nativeCurrentOf(h), "ws3", "follow view lands on the destination");
                assert.deepEqual(h.viewWrites.slice(marks.v0), ["out->ws3"], "follow view actuates");
                assert.deepEqual(((h.workspace["desktops"] as FakeDesktop[]) ?? []).map((d) => d.id), ["ws1", "ws2", "ws3", "ws-4"], "kept predecessor stays and the ordinary trailing spare is created");
                assert.deepEqual(heldTransfers(h), [], "no follow transfer stays held");
                // The kept empty predecessor behaves like any empty
                // workspace: selectable at its own number, and the
                // pinned home keeps its number too.
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertSubsequentNumbered(h, 2, "ws2");
                await assertSubsequentNumbered(h, 1, "ws1");
                // A window can open on the kept row while it is shown.
                const fresh = attachWindow(h, "win-new", { x: 600, y: 0, width: 200, height: 200 }, deskById(h, "ws1"));
                h.fire("windowAdded", fresh);
                h.runTimers();
                await h.settle();
                assert.deepEqual(fresh.desktops.map((d) => d.id), ["ws1"], "newcomer opens on the kept predecessor");
                assert.deepEqual(heldTransfers(h), [], "opening on the kept row holds no transfer");
                await closeWindowNative(h, "win-new", "win-c");
                await assertSubsequentNumbered(h, 2, "ws2");
                // Unpinning removes the reason to keep the predecessor:
                // it prunes and the numbering relabels.
                if (pinMode === "kde") {
                    await kdeUnpinWinB(h);
                } else {
                    await unpinWinB(h, pinMode);
                }
                assertLogicalRowAbsent(h, "ws-1");
                assert.ok(
                    workspaceRowOrderOfWin(h, "win-b") < workspaceRowOrderOfWin(h, "win-a"),
                    "settled reply relabels: the former pinned home precedes win-a once the predecessor leaves on unpin",
                );
                const winADesk = winById(h, "win-a").desktops.map((d) => d.id);
                assert.equal(winADesk.length, 1, "win-a stays single-homed once unpinned and the predecessor prunes");
                const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(2));
                assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready after unpin");
                assert.deepEqual(h.viewWrites.slice(-1), [`out->${winADesk[0]}`], "ordinal 2 is win-a's row once the predecessor prunes on unpin");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned sole-ws1 follow move to a new trailing workspace keeps the predecessor and lands`, async () => {
            const h = await makeTrailingHarness(pinMode);
            try {
                const marks = await preparePinnedSelection(h, pinMode, "ws1");
                winById(h, "win-d").desktops = [deskById(h, "ws-3")];
                h.fire("desktopsChanged");
                h.runTimers();
                await h.settle();
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws1"], "sole ordinary window on ws1");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(0));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "trailing follow move inline is ready");
                assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws-4"], "membership lands on the appended trailing destination");
                assert.equal(nativeCurrentOf(h), "ws-4", "follow view lands on the trailing destination");
                assert.deepEqual(h.viewWrites.slice(marks.v0), ["out->ws-4"], "follow view actuates");
                assert.deepEqual(heldTransfers(h), [], "no trailing follow transfer stays held");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertSubsequentNumbered(h, 2, "ws2");
                await closeWindowNative(h, "win-b", "win-c");
                assert.equal(h.wins.find((w) => w.internalId === "win-b"), undefined, "pinned window closed");
                assert.deepEqual(heldTransfers(h), [], "closing the pin holds no transfer");
                assertLogicalRowAbsent(h, "ws-1");
                assert.ok(
                    workspaceRowOrderOfWin(h, "win-d") < workspaceRowOrderOfWin(h, "win-a"),
                    "settled reply relabels: win-d's row precedes win-a's once the kept predecessor leaves on pin close",
                );
                const winADesk = winById(h, "win-a").desktops.map((d) => d.id);
                assert.equal(winADesk.length, 1, "win-a stays single-homed once the pin is gone");
                const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(3));
                assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready after pin close");
                assert.deepEqual(h.viewWrites.slice(-1), [`out->${winADesk[0]}`], "ordinal 3 is win-a's row once the kept predecessor leaves on pin close");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });

        it(`${pinMode}-pinned native close of the sole ws1 window then selecting away keeps the predecessor and lands`, async () => {
            const h = await makeSelectionHarness(pinMode, true, true);
            try {
                const marks = await stageSoleWs1(h, pinMode);
                await closeWindowNative(h, "win-a", "win-c");
                assert.deepEqual(heldTransfers(h), [], "no transfer held right after the native close");
                const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(3));
                assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "selection away inline is ready");
                assert.equal(nativeCurrentOf(h), "ws3", "view lands on ws3");
                assert.deepEqual(h.viewWrites.slice(marks.v0), ["out->ws3"], "selection actuates");
                assert.deepEqual(heldTransfers(h), [], "no view transfer to ws-3 stays held");
                assert.ok(((h.workspace["desktops"] as FakeDesktop[]) ?? []).some((d) => d.id === "ws-4"), "the ordinary trailing spare is created");
                await assertSubsequentNumbered(h, 1, "ws1");
                await assertSubsequentNumbered(h, 2, "ws2");
                if (pinMode === "kde") {
                    await kdeUnpinWinB(h);
                } else {
                    await unpinWinB(h, pinMode);
                }
                assert.deepEqual(heldTransfers(h), [], "unpin holds no view transfer");
                assertLogicalRowAbsent(h, "ws-1");
                assert.ok(
                    workspaceRowOrderOfWin(h, "win-b") < workspaceRowOrderOfWin(h, "win-d"),
                    "settled reply relabels: the former pinned home precedes win-d once the predecessor leaves on unpin",
                );
                const before = h.viewWrites.length;
                const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(3));
                assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "selection away is ready after unpin");
                assert.equal(h.viewWrites.length, before + 1, "selection actuates exactly one view write after unpin");
                await assertCapturesSettled(h);
            } finally {
                await h.stop();
            }
        });
    }

    async function stageSoleWs1Unpinned(h: Harness): Promise<void> {
        await preparePinnedSelection(h, "none", "ws1");
        winById(h, "win-d").desktops = [deskById(h, "ws3")];
        h.fire("desktopsChanged");
        h.runTimers();
        await h.settle();
        assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws1"], "sole ordinary window on ws1");
        assert.equal(winById(h, "win-b").onAllDesktops, false, "win-b ordinary on ws2");
        assert.equal(nativeCurrentOf(h), "ws1", "native view on ws1");
    }

    it("unpinned sole-ws1 follow move to existing ordinary ws3 completes by prune relabel (control)", async () => {
        const h = await makeSelectionHarness("none", true);
        try {
            await stageSoleWs1Unpinned(h);
            const v0 = h.viewWrites.length;
            const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(3));
            assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "follow move is ready");
            assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws2"], "prune relabel binds logical ws-3 to native ws2");
            assert.equal(nativeCurrentOf(h), "ws2", "follow view shows the relabelled destination");
            assert.deepEqual(h.viewWrites.slice(v0), ["out->ws2"], "follow view actuates");
            assert.deepEqual(lastDescribeReply(h)["transfers"], [], "no transfer remains held");
            const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
            assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready");
            assert.equal(nativeCurrentOf(h), "ws1", "later selection shows ws1");
            await assertCapturesSettled(h);
        } finally {
            await h.stop();
        }
    });

    it("unpinned sole-ws1 follow move to a new trailing workspace completes by prune relabel (control)", async () => {
        const h = await makeTrailingHarness("none");
        try {
            await preparePinnedSelection(h, "none", "ws1");
            winById(h, "win-d").desktops = [deskById(h, "ws-3")];
            h.fire("desktopsChanged");
            h.runTimers();
            await h.settle();
            assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws1"], "sole ordinary window on ws1");
            const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceMove(0));
            assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "trailing follow move is ready");
            assert.deepEqual(winById(h, "win-a").desktops.map((d) => d.id), ["ws-3"], "prune relabel binds the trailing destination to native ws-3");
            assert.equal(nativeCurrentOf(h), "ws-3", "follow view shows the trailing destination");
            assert.deepEqual(lastDescribeReply(h)["transfers"], [], "no transfer remains held");
            const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
            assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready");
            assert.equal(nativeCurrentOf(h), "ws1", "later selection shows ws1");
            await assertCapturesSettled(h);
        } finally {
            await h.stop();
        }
    });

    it("unpinned native close of the sole ws1 window then selecting away completes by prune relabel (control)", async () => {
        const h = await makeSelectionHarness("none", true);
        try {
            await stageSoleWs1Unpinned(h);
            const at = h.wins.findIndex((w) => w.internalId === "win-a");
            const [removed] = h.wins.splice(at, 1);
            h.activeRef = winById(h, "win-c");
            h.fire("windowRemoved", removed);
            h.fire("windowActivated", h.activeRef);
            h.runTimers();
            await h.settle();
            const v0 = h.viewWrites.length;
            const dispatch = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(3));
            assert.equal(inlineOutcomeOf(h, dispatch)["outcome"], "ready", "selection away is ready");
            assert.equal(nativeCurrentOf(h), "ws2", "prune relabel binds logical ws-3 to native ws2");
            assert.deepEqual(h.viewWrites.slice(v0), ["out->ws2"], "selection actuates");
            assert.deepEqual(lastDescribeReply(h)["transfers"], [], "no view transfer remains held");
            const after = await selectAndDrain(h, () => h.handle.requestWorkspaceSelect(1));
            assert.equal(inlineOutcomeOf(h, after)["outcome"], "ready", "later numbered command is ready");
            assert.equal(nativeCurrentOf(h), "ws1", "later selection shows ws1");
            await assertCapturesSettled(h);
        } finally {
            await h.stop();
        }
    });
});
