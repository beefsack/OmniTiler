// Extension enable/disable sequencing (presentation subset) plus
// the report/creation-lane fences that ride with it: buildReport
// primary proofs, creation lane eviction/attribution, and the M3
// presentation adapter unit and lifecycle tests. Split from
// shell-bridge.test.ts; see tests/support for the shared fakes and
// harness.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorkspaceLike } from "gi://Meta";
import { completePendingCreations, mergeCreationAttempt, retireDelivered, type CreationLaneState, type PendingCreationState } from "../src/capture-loop";
import type { GnomeOverlayHost, LiveWindowJoin, NativeOverlayActorLike } from "../src/overlays";
import { Widget } from "./gjs/St";
import { cssPxFromActorUnits, deriveHiddenWorkspace, deriveMoveWindow, derivePagerFrames, derivePagerOrder, GnomePresentationAdapter, themeScaleFactor, type PresentationAdapterPort } from "../src/presentation";
import { FALLBACK_APPEARANCE, resolveGnomeAppearance, type GnomeAppearance } from "../src/appearance";
import type { ActiveGrabFacts } from "../src/input";
import { buildReport } from "../src/report";
import { createState, gnomeCapabilities } from "../src/runtime-state";
import type { WorldReply } from "../../ts/world-client/src/index";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __fireOverview, __setPagerSurfacePresent, overview, panel } from "./gjs/main";
import { FakeManager, FakeWindow, FakeWindowActor, FakeWindowGroup, replyShell } from "./support/shell-fakes";
import { acceptCapture, acceptPlannerBind, adapterSnapshot, bootParked, cleanGlobal, emptyRetained, FakeOverlayRenderer, flushMicrotasks, grabFacts, m3BorderWidget, m3PreviewWidget, m3ReportWitness, m3Setup, m3WakeAndCapture, makeAdapterHarness, outputRow, pendingPlannerBody, snapshotWith, visibleBorderPresentation } from "./support/shell-harness";

// Preview-join harness with per-window live homes: the shared
// adapter harness returns one `state.home` for every token, which
// cannot prove a mover source home distinct from its insertion
// neighbour's destination home (cross-output previews).
function makePreviewHarness(ownedMode = false): {
    adapter: GnomePresentationAdapter;
    renderer: FakeOverlayRenderer;
    state: {
        grab: ActiveGrabFacts | null;
        focused: string | null;
        homes: Map<string, { out: string; ws: string }>;
        paintable: ((out: string) => boolean) | null;
        joins: Map<string, LiveWindowJoin>;
        structural: string;
    };
} {
    const renderer = new FakeOverlayRenderer();
    const state: {
        grab: ActiveGrabFacts | null;
        focused: string | null;
        homes: Map<string, { out: string; ws: string }>;
        paintable: ((out: string) => boolean) | null;
        joins: Map<string, LiveWindowJoin>;
        structural: string;
    } = {
        grab: null,
        focused: "71",
        homes: new Map(),
        paintable: null,
        joins: new Map(),
        structural: "0",
    };
    const port: PresentationAdapterPort = {
        windowGroup: (): unknown => null,
        current: (win: string): LiveWindowJoin | null => state.joins.get(win) ?? null,
        liveHome: (win: string): { out: string; ws: string } | null => state.homes.get(win) ?? null,
        outputPaintable: (out: string): boolean => state.paintable === null ? true : state.paintable(out),
        borderPaintable: (out: string): boolean => state.paintable === null ? true : state.paintable(out),
        activeGrab: (): ActiveGrabFacts | null => state.grab,
        focusedWindow: (): string | null => state.focused,
        invalidWatermark: (): string => "1",
        structuralWatermark: (): string => state.structural,
        tokenOfActor: (): string | null => null,
        stage: (): unknown => null,
        appearance: (): GnomeAppearance => FALLBACK_APPEARANCE,
        ownedMode: (): boolean => ownedMode,
        log: {
            debug: (): void => undefined,
            info: (): void => undefined,
            warn: (): void => undefined,
            error: (): void => undefined,
        } as unknown as PresentationAdapterPort["log"],
    };
    const adapter = new GnomePresentationAdapter(port, null, {
        createRenderer: (): FakeOverlayRenderer => renderer,
    });
    return { adapter, renderer, state };
}

// One broker workspace row for preview-resolution fixtures: the
// logical `id` the preview carries, bound to the native roster id
// the live homes and roster still speak (`bind: ""` is unbound).
function previewWorkspaceRow(id: string, out: string, bind: string, order = 0, exist = true): WorldReply["workspaces"][number] {
    return {
        id, out, bind, scope: { kind: "output", out }, order, mode: "tiled", exist, hold: "", trailing: false,
    };
}

// One core reply window row for owned-preview fixtures, shaped as a
// real owned drag reply publishes it: controlled frame/member
// authority, a concrete allocation, and the gesture-barrier
// visibility hold. `shown` is the composed level visibility.
function ownedWindowRow(win: string, out: string, ws: string, shown = true): WorldReply["windows"][number] {
    return {
        win, out, ws, alloc: [0, 0, 200, 150], frame: [0, 0, 200, 150],
        frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: { shown, rev: "1", fallback: false },
        visibility_auth: "hold", visibility_hold: "gesture-barrier", state: [],
    };
}

// Install the fake St.ThemeContext singleton at a live factor;
// flip `scale_factor` and fireChanged() to model a Shell scale
// change (st-theme-context.c emits "changed" on scale-factor
// changes), mirroring the pager-strip installer.
function installThemeContext(factor: number): {
    scale_factor: number;
    fireChanged(): void;
    handlerCount(): number;
} {
    const handlers = new Map<number, () => void>();
    let nextId = 1;
    const context = {
        scale_factor: factor,
        connect(_signal: string, callback: () => void): number {
            const id = nextId;
            nextId += 1;
            handlers.set(id, callback);
            return id;
        },
        disconnect(id: number): void {
            handlers.delete(id);
        },
        fireChanged(): void {
            for (const callback of [...handlers.values()]) {
                callback();
            }
        },
        handlerCount(): number {
            return handlers.size;
        },
    };
    gjsFake.themeContext = context;
    return context;
}

// Recording-renderer adapter over a stageful port: captures the
// overlay host the adapter builds so scale sampling/rendering is
// observable at the real seam.
function makeStagefulAdapter(): {
    adapter: GnomePresentationAdapter;
    renderer: FakeOverlayRenderer;
    capturedHost: () => GnomeOverlayHost;
} {
    const renderer = new FakeOverlayRenderer();
    let host: GnomeOverlayHost | null = null;
    const port: PresentationAdapterPort = {
        windowGroup: (): unknown => null,
        current: (): LiveWindowJoin | null => null,
        liveHome: (): { out: string; ws: string } | null => null,
        outputPaintable: (): boolean => true,
        borderPaintable: (): boolean => true,
        activeGrab: (): ActiveGrabFacts | null => null,
        focusedWindow: (): string | null => "71",
        invalidWatermark: (): string => "1",
        structuralWatermark: (): string => "0",
        tokenOfActor: (): string | null => null,
        stage: (): unknown => ({ fakeStage: true }),
        appearance: (): GnomeAppearance => FALLBACK_APPEARANCE,
        ownedMode: (): boolean => false,
        log: {
            debug: (): void => undefined,
            info: (): void => undefined,
            warn: (): void => undefined,
            error: (): void => undefined,
        } as unknown as PresentationAdapterPort["log"],
    };
    const adapter = new GnomePresentationAdapter(port, null, {
        createRenderer: (candidate: GnomeOverlayHost): FakeOverlayRenderer => {
            host = candidate;
            return renderer;
        },
    });
    return {
        adapter,
        renderer,
        capturedHost: (): GnomeOverlayHost => {
            assert.ok(host !== null, "adapter host captured");
            return host;
        },
    };
}

describe("extension enable/disable sequencing", () => {
    it("M2: buildReport refuses primary-only single-screen reports without a proved primary", () => {
        const one = [outputRow("o0", 0)];
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, null), null);
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, -1), null);
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, undefined), null);
        assert.notEqual(buildReport(snapshotWith(one, true), [], emptyRetained, 0), null);
    });

    it("M2: two encodable screens are safe undesignated; held-only submits, zero outputs refuse everywhere", () => {
        const two = [outputRow("o0", 0), outputRow("o1", 1)];
        assert.notEqual(buildReport(snapshotWith(two, true), [], emptyRetained, null), null);
        // A sole held (null-scale) row is identifiable and decoder-
        // held narrowly in core, so its report submits in both modes
        // (pending inline lanes reach core); only genuinely empty
        // outputs refuse.
        const heldOnly = [outputRow("o0", 0, null)];
        assert.notEqual(buildReport(snapshotWith(heldOnly, true), [], emptyRetained, 0), null);
        assert.notEqual(buildReport(snapshotWith(heldOnly, false), [], emptyRetained, 0), null);
        assert.equal(buildReport(snapshotWith([], false), [], emptyRetained, 0), null);
        assert.equal(buildReport(snapshotWith([], true), [], emptyRetained, 0), null);
    });

    it("L2: creation lane eviction keeps the spent-op fence for the undelivered receipt", () => {
        // Claim 6 / 51eb42db parity: evicting the local receipt row must
        // not retire its spent fence. The core never consumed the
        // evicted attempt, so it republishes the same desire op and a
        // retired fence would execute a second native creation. The
        // lane stays bounded; the fence wedges until a proven end
        // (delivery retirement or generation rotation), never a retry.
        const lane: CreationLaneState = { retained: { creations: [] }, creationSpent: new Set<string>() };
        for (let i = 0; i < 1030; i += 1) {
            mergeCreationAttempt(lane, {
                op: `op-${i}`, ws: "ws", out: "o0", setter: "accepted",
                before: [], after: [], created: null, attemptMs: "1",
            });
        }
        assert.equal(lane.retained.creations.length, 1024);
        assert.equal(lane.creationSpent.size, 1030);
        assert.equal(lane.creationSpent.has("op-0"), true, "evicted receipt keeps its fence");
        assert.equal(lane.retained.creations[0]?.op, "op-6");
    });

    it("creation spend stays while a deferred receipt is still pending at retirement", () => {
        // Seam justification: this guard cannot be reached through
        // a sent capture. The capture loop completes pending
        // creations into the retained lane before snapshotRetained
        // (capture-loop.ts completePendingCreations call site), so
        // by delivery time the receipt is either delivered with
        // that capture or still pending with no capture sent at
        // all (an unreadable roster sends nothing). No real
        // capture/reply sequence retires while pendingCreations
        // still holds the op, so the pendingOps guard in
        // retireDelivered is pinned here at the unit seam; every
        // other retirement case drives the real capture loop in
        // shell-bridge.test.ts.
        const row = {
            op: "op-c1", ws: "ws-c", out: "o0", setter: "accepted" as const,
            before: [] as string[], after: [] as string[], created: null, attemptMs: "1",
        };
        const delivered = { frames: [], members: [], views: [], states: [], creations: [row], focus: [] };
        const reply = {
            nativeCreations: [],
            outputs: [{ out: "o0", view: "", mode: "tiled", hold: "" }],
        } as unknown as WorldReply;
        const state = createState();
        state.retained.creations = [row];
        state.creationSpent.add("op-c1");
        state.pendingCreations = [{
            op: "op-c1", ws: "ws-c", out: "o0", setter: "accepted",
            before: [], attemptMs: "1",
        }];
        retireDelivered(state, delivered, reply, true);
        assert.equal(state.retained.creations.length, 0, "delivered row retires");
        assert.equal(state.creationSpent.has("op-c1"), true, "pending deferred receipt retains the spend");
    });

    it("L3: a fresh workspace claimed by two pending creations attributes to neither", () => {
        const single: PendingCreationState = {
            retained: { creations: [] },
            creationSpent: new Set<string>(),
            pendingCreations: [{ op: "op-1", ws: "ws-c", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" }],
        };
        completePendingCreations(single, snapshotWith([outputRow("o0", 0)], false, ["w0", "w1"]), 0);
        assert.equal(single.retained.creations[0]?.created, "w1");

        const shared: PendingCreationState = {
            retained: { creations: [] },
            creationSpent: new Set<string>(),
            pendingCreations: [
                { op: "op-1", ws: "ws-c", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" },
                { op: "op-2", ws: "ws-d", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" },
            ],
        };
        completePendingCreations(shared, snapshotWith([outputRow("o0", 0)], false, ["w0", "w1"]), 0);
        assert.equal(shared.retained.creations.length, 2);
        assert.equal(shared.retained.creations[0]?.created, null);
        assert.equal(shared.retained.creations[1]?.created, null);
    });

    it("M3: witness mints only on a stable complete foreground join", () => {
        const { adapter, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null);
        assert.deepEqual(material.witness, { win: "71", obs: "1", frame: [10, 20, 200, 150], foreground: "71" });
        assert.equal(material.fact.hiddenWorkspace, false);
        // Fence break suppresses only the witness.
        const fence = adapter.beginFence();
        state.watermark = "2";
        assert.equal(adapter.deriveIngress(snap, [], fence)?.witness ?? null, null);
        // Closed foreground suppresses.
        assert.equal(adapter.deriveIngress(snap, ["71"], adapter.beginFence())?.witness ?? null, null);
        // Incomplete inventory suppresses.
        assert.equal(adapter.deriveIngress({ ...snap, complete: false }, [], adapter.beginFence())?.witness ?? null, null);
        // Minimized foreground suppresses.
        win.minimized = true;
        const minimizedSnap = adapterSnapshot([win], win, manager);
        assert.equal(adapter.deriveIngress(minimizedSnap, [], adapter.beginFence())?.witness ?? null, null);
    });

    it("M3: hiddenWorkspace and moveWindow derivations fence correctly", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(72, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[1] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        assert.equal(deriveHiddenWorkspace(snap), true);
        win.alwaysOnAll = true;
        assert.equal(deriveHiddenWorkspace(adapterSnapshot([win], win, manager)), false);
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "72")), "72");
        assert.equal(deriveMoveWindow(snap, grabFacts("resize", "72")), "");
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "72", true)), "");
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "99")), "");
        assert.equal(deriveMoveWindow(snap, null), "");
    });

    it("M3: pager frames null minimized live; order joins emitted top-first", () => {
        const { adapter, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(81, "App", { x: 1, y: 2, width: 30, height: 40 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(82, "App", { x: 5, y: 6, width: 70, height: 80 }, manager.workspaces[0] as WorkspaceLike);
        winB.minimized = true;
        const snap = adapterSnapshot([winA, winB], winA, manager);
        const frames = derivePagerFrames(snap);
        assert.deepEqual(frames.find((f) => f.win === "82")?.live, null);
        assert.deepEqual(frames.find((f) => f.win === "81")?.live, { x: 1, y: 2, w: 30, h: 40 });
        const group = new FakeWindowGroup();
        const actorA = winA.get_compositor_private() as unknown as FakeWindowActor;
        const actorB = winB.get_compositor_private() as unknown as FakeWindowActor;
        group.insert_child_above(actorA, null);
        group.insert_child_above({}, null);
        group.insert_child_above(actorB, null);
        state.group = group;
        state.tokens.set(actorA, "81");
        state.tokens.set(actorB, "82");
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null);
        assert.deepEqual(material.fact.pagerOrder, ["82", "81"]);
        assert.deepEqual(derivePagerOrder(["82", "82", "81", "99"], ["81", "82"]), ["82", "81"]);
        assert.deepEqual(derivePagerOrder(null, ["81"]), []);
        state.group = {
            get_children: (): never => { throw new Error("unreadable"); },
        };
        assert.deepEqual(adapter.deriveIngress(snap, [], adapter.beginFence())?.fact.pagerOrder, []);
    });

    it("M3: border receipt mismatch hides border while pager projects verbatim", () => {
        const { adapter, renderer, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const presentation = visibleBorderPresentation(material.witness);
        adapter.acceptReply(replyShell([], { presentation }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        assert.equal(pagerState.updates.length, 1);
        const bad = visibleBorderPresentation({ ...material.witness, obs: "999" });
        adapter.acceptReply(replyShell([], { presentation: bad }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, false);
        // The pager consumes the core presentation untouched.
        assert.equal(pagerState.updates.length, 2);
        assert.equal((pagerState.updates[1] as WorldReply["presentation"]).border.visible, true);
    });

    it("M3: border refusal logs once per episode, clears on success and on no applicable border", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const good = visibleBorderPresentation(material.witness);
        const refusedWarns = (): string[] => state.warns.filter((m) => m.includes("presentation-border-refused"));
        const refusedDebugs = (): string[] => state.debugs.filter((m) => m.includes("presentation-border-refused"));
        // Renderer refusal (border valid, renderer does not show it):
        // the renderer's closed reason threads through the result at
        // debug level; first refusal logs, the repeat is silent, and
        // ordinary refusals never warn.
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "output-unpaintable" };
        adapter.acceptReply(replyShell([], { presentation: good }));
        adapter.acceptReply(replyShell([], { presentation: good }));
        assert.deepEqual(refusedDebugs(), ["event=presentation-border-refused reason=output-unpaintable"]);
        assert.deepEqual(refusedWarns(), []);
        // Success clears the episode: a later refusal logs again.
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null };
        adapter.acceptReply(replyShell([], { presentation: good }));
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "output-unpaintable" };
        adapter.acceptReply(replyShell([], { presentation: good }));
        assert.equal(refusedDebugs().length, 2);
        // Witness mismatch is the one refusal that warns (once per
        // episode, replacing the old duplicate witness warn).
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null };
        adapter.acceptReply(replyShell([], { presentation: good }));
        const bad = visibleBorderPresentation({ ...material.witness, obs: "999" });
        adapter.acceptReply(replyShell([], { presentation: bad }));
        adapter.acceptReply(replyShell([], { presentation: bad }));
        assert.deepEqual(refusedWarns(), ["event=presentation-border-refused reason=witness-mismatch"]);
        assert.deepEqual(state.warns.filter((m) => m.includes("witness-mismatch-hidden")), []);
        // No applicable window (border not visible) clears too.
        const hidden = { ...good, border: { ...good.border, visible: false } };
        adapter.acceptReply(replyShell([], { presentation: hidden }));
        adapter.acceptReply(replyShell([], { presentation: bad }));
        assert.equal(refusedWarns().length, 2);
        // Single-slot semantics: a reason transition replaces the
        // episode, so alternating determining checks each log once
        // (at debug level).
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "subject-hidden" };
        adapter.acceptReply(replyShell([], { presentation: good }));
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "output-unpaintable" };
        adapter.acceptReply(replyShell([], { presentation: good }));
        assert.deepEqual(refusedDebugs().at(-2), "event=presentation-border-refused reason=subject-hidden");
        assert.deepEqual(refusedDebugs().at(-1), "event=presentation-border-refused reason=output-unpaintable");
        assert.equal(refusedWarns().length, 2);
        // Redaction: no line names the native window id.
        for (const line of [...refusedWarns(), ...refusedDebugs()]) {
            assert.ok(!line.includes("71"), `border refusal leaked window id: ${line}`);
        }
    });

    it("M3: frame-signal refusal with no intervening capture logs once through the episode", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const good = visibleBorderPresentation(material.witness);
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null };
        adapter.acceptReply(replyShell([], { presentation: good }));
        const refusedWarns = (): string[] => state.warns.filter((m) => m.includes("presentation-border-refused"));
        const refusedDebugs = (): string[] => state.debugs.filter((m) => m.includes("presentation-border-refused"));
        assert.deepEqual(refusedWarns(), []);
        assert.deepEqual(refusedDebugs(), []);
        // No intervening capture: the renderer reports the shown
        // border's disappearance directly at debug level; repeats
        // stay silent and ordinary events never warn.
        renderer.host?.onBorderHidden?.("subject-fullscreen");
        renderer.host?.onBorderHidden?.("subject-fullscreen");
        assert.deepEqual(refusedDebugs(), ["event=presentation-border-refused reason=subject-fullscreen"]);
        assert.deepEqual(refusedWarns(), []);
        // Zero-scale is filtered on every path: a transient
        // animation collapse never logs, even as a disappearance.
        renderer.host?.onBorderHidden?.("zero-scale");
        assert.deepEqual(refusedDebugs(), ["event=presentation-border-refused reason=subject-fullscreen"]);
        // Frame-signal promotion success clears the episode, so the
        // next identical refusal logs again (no intervening capture).
        renderer.host?.onBorderShown?.();
        renderer.host?.onBorderHidden?.("subject-fullscreen");
        assert.equal(refusedDebugs().filter((m) => m.includes("reason=subject-fullscreen")).length, 2);
        assert.deepEqual(refusedWarns(), []);
    });

    it("M3: restyle refusal of a previously applicable border logs its reason once", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.deepEqual(state.warns.filter((m) => m.includes("presentation-border-refused")), []);
        // Restyle now refuses the retained, previously applicable border.
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "restyle-failed" };
        adapter.restyleAppearance();
        adapter.restyleAppearance();
        assert.deepEqual(
            state.debugs.filter((m) => m.includes("presentation-border-refused")),
            ["event=presentation-border-refused reason=restyle-failed"],
        );
        assert.deepEqual(state.warns.filter((m) => m.includes("presentation-border-refused")), []);
    });

    it("M3: accepted presentation projects to both pager surfaces; teardown disposes both independently", () => {
        const { adapter, pagerState, stripState, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        // Either surviving surface receives the same accepted
        // presentation; neither gates the other.
        assert.equal(pagerState.updates.length, 1);
        assert.equal(stripState.updates.length, 1);
        assert.equal(stripState.updates[0], pagerState.updates[0]);
        state.appearance = {
            colors: { border: "#111111", underlay: "rgba(1, 2, 3, 0.4)", preview: "rgba(4, 5, 6, 0.25)", pagerHighlight: "#444444" },
            dragPreviewEnabled: true,
        };
        adapter.restyleAppearance();
        assert.ok(pagerState.highlights.includes("#444444"));
        assert.ok(stripState.highlights.includes("#444444"));
        adapter.dropGeneration();
        assert.equal(pagerState.clears, 1);
        assert.equal(stripState.clears, 1);
        // A throwing menu dispose must not spare the strip (and
        // vice versa on the next adapter).
        pagerState.disposeThrows = true;
        adapter.dispose();
        assert.equal(stripState.disposed, true);
    });

    it("M3: preview joins drag facts and fences every mismatch", () => {
        const { adapter, renderer, state } = makePreviewHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        adapter.deriveIngress(snap, [], adapter.beginFence());
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        const domainNativeWs = snap.native[0]?.current ?? "";
        // The broker preview carries logical workspace ids; this
        // reply binds them to the native roster ids the homes and
        // roster still speak. Single-workspace fake: the source
        // and destination natives are the same roster workspace.
        assert.equal(domainNativeWs, row.nativeWs);
        const workspaces = [previewWorkspaceRow("ws-1", row.out, row.nativeWs)];
        // Mover 71 lives at the source home; neighbour 72 lives
        // at the destination home. Same output here, but the
        // homes are keyed per window so a swapped identity fails.
        state.homes.set("71", { out: row.out, ws: row.nativeWs });
        state.homes.set("72", { out: row.out, ws: domainNativeWs });
        state.grab = grabFacts("move", "71");
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: "ws-1",
            sourceOut: row.out, sourceWs: "ws-1", rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: {
                domainOut: row.out, domainWs: "ws-1", leaf: "71", win: "71",
                rev: "1", prior: null, priorOut: row.out, priorWs: "ws-1",
            }, win: "72",
        };
        const acceptPreview = (dragPreview: WorldReply["dragPreview"], rows: WorldReply["workspaces"] = workspaces): void => {
            adapter.acceptReply(replyShell([], { workspaces: rows, dragPreview }));
        };
        acceptPreview(preview);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, preview);
        // Singleton fallback: the neighbour may equal the mover.
        acceptPreview({ ...preview, win: "71" });
        assert.equal(renderer.accepts.at(-1)?.preview?.win, "71");
        // Cross-output singleton while the mover is still live on
        // the source output: core shields the mover's homing to
        // the source until release, so no domain live home exists
        // to join; the at-source arm alone carries the preview.
        adapter.deriveIngress({
            ...snap,
            native: [...snap.native, { out: "o-DST", order: ["w9"], current: "w9", occupancy: [] }],
        }, [], adapter.beginFence());
        acceptPreview({
            id: "g1", rev: "1", domainOut: "o-DST", domainWs: "ws-2",
            sourceOut: row.out, sourceWs: "ws-1", rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: {
                domainOut: "o-DST", domainWs: "ws-2", leaf: "71", win: "71",
                rev: "1", prior: null, priorOut: row.out, priorWs: "ws-1",
            }, win: "71",
        }, [
            previewWorkspaceRow("ws-1", row.out, row.nativeWs),
            previewWorkspaceRow("ws-2", "o-DST", "w9", 1),
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview?.win, "71", "cross-output singleton paints while mover is at source");
        adapter.deriveIngress(snap, [], adapter.beginFence());
        // Unbound (empty bind), nonexistent, and ambiguous binds
        // fence closed even though every live home still joins the
        // native ids: resolution comes only from this reply's rows.
        acceptPreview(preview, [previewWorkspaceRow("ws-1", row.out, "")]);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        acceptPreview(preview, [previewWorkspaceRow("ws-1", row.out, row.nativeWs, 0, false)]);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        acceptPreview(preview, [
            previewWorkspaceRow("ws-1", row.out, row.nativeWs),
            previewWorkspaceRow("ws-other", row.out, row.nativeWs, 1),
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        // Missing hover carries no mover proof and fails closed,
        // even when the top-level win equals the grab token.
        acceptPreview({ ...preview, hover: null, win: "71" });
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        acceptPreview({ ...preview, id: "g2" });
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "71", true);
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("resize", "71");
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "99");
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        // The grab token naming the neighbour is not the mover.
        state.grab = grabFacts("move", "72");
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "71");
        // Live foreground must be the mover, not the neighbour.
        state.focused = "72";
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.focused = "71";
        // Mover no longer at its source home.
        state.homes.set("71", { out: row.out, ws: "elsewhere" });
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.set("71", { out: row.out, ws: row.nativeWs });
        // Neighbour not at the destination home (wrong workspace,
        // wrong output, then unproven): every case fences while
        // the mover join stays clean.
        state.homes.set("72", { out: row.out, ws: "elsewhere" });
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.set("72", { out: "o-elsewhere", ws: domainNativeWs });
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.delete("72");
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.set("72", { out: row.out, ws: domainNativeWs });
        // Destination workspace absent from the native roster
        // fences even when the neighbour home matches it.
        state.homes.set("72", { out: row.out, ws: "missing-ws" });
        acceptPreview({ ...preview, domainWs: "ws-missing" }, [
            ...workspaces, previewWorkspaceRow("ws-missing", row.out, "missing-ws", 1),
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.set("72", { out: row.out, ws: domainNativeWs });
        // Domain output not paintable fences even with a clean join.
        state.paintable = (out: string): boolean => out !== preview.domainOut;
        acceptPreview(preview);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.paintable = null;
        // Cross-output: source and destination differ, the mover
        // stays at the source and the neighbour at the destination.
        const crossSnap = {
            ...snap,
            native: [...snap.native, { out: "o-DST", order: ["w9"], current: "w9", occupancy: [] }],
        };
        adapter.deriveIngress(crossSnap, [], adapter.beginFence());
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        const crossWorkspaces = [
            ...workspaces, previewWorkspaceRow("ws-2", "o-DST", "w9", 1),
        ];
        const crossPreview = {
            ...preview, domainOut: "o-DST", domainWs: "ws-2", win: "72",
            hover: { ...preview.hover, domainOut: row.out, domainWs: "ws-1", priorOut: "o-DST", priorWs: "ws-2" },
        };
        acceptPreview(crossPreview, crossWorkspaces);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview);
        state.homes.set("71", { out: "o-DST", ws: "w9" });
        acceptPreview(crossPreview, crossWorkspaces);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "the mover has crossed onto the destination");

        for (const home of [
            { out: "o-DST", ws: row.nativeWs },
            { out: "o-THIRD", ws: "w9" },
            null,
        ]) {
            if (home === null) {
                state.homes.delete("71");
            } else {
                state.homes.set("71", home);
            }
            acceptPreview(crossPreview, crossWorkspaces);
            assert.equal(renderer.accepts.at(-1)?.preview, null);
        }

        state.homes.set("71", { out: "o-DST", ws: "w9" });
        state.grab = grabFacts("move", "71", true);
        acceptPreview(crossPreview, crossWorkspaces);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "71");
        // Bad target home cross-output: the neighbour at the
        // mover's source home is not in the destination domain.
        state.homes.set("72", { out: row.out, ws: row.nativeWs });
        acceptPreview(crossPreview, crossWorkspaces);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        state.homes.set("71", { out: row.out, ws: row.nativeWs });
        acceptPreview(crossPreview, crossWorkspaces);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "the mover is back on the source");
        state.homes.set("72", { out: row.out, ws: row.nativeWs });
        acceptPreview(preview, crossWorkspaces);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, preview, "the pointer has returned to the source domain");

        // Emptied source: the secondary source row's native bind
        // is empty and its native roster row is empty once its
        // sole window (the mover) rehomes cross-output, while
        // the destination bind still resolves. The preview
        // survives only from the crossed arm: the mover's live
        // home is already the proved domain.
        const emptiedCrossWorkspaces = [
            previewWorkspaceRow("ws-1", row.out, ""),
            previewWorkspaceRow("ws-2", "o-DST", "w9", 1),
        ];
        const emptiedSnap = {
            ...crossSnap,
            native: [
                { out: row.out, order: [], current: "", occupancy: [] },
                { out: "o-DST", order: ["w9"], current: "w9", occupancy: [] },
            ],
        };
        adapter.deriveIngress(emptiedSnap, [], adapter.beginFence());
        state.homes.set("71", { out: "o-DST", ws: "w9" });
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        acceptPreview(crossPreview, emptiedCrossWorkspaces);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "the mover has crossed to the proved domain from an emptied source");
        for (const [label, home] of [
            ["wrong workspace", { out: "o-DST", ws: row.nativeWs }],
            ["wrong output", { out: "o-THIRD", ws: "w9" }],
            ["at source with unproved source bind", { out: row.out, ws: row.nativeWs }],
        ] as const) {
            state.homes.set("71", home);
            acceptPreview(crossPreview, emptiedCrossWorkspaces);
            assert.equal(renderer.accepts.at(-1)?.preview, null, label);
        }
        state.homes.set("71", { out: "o-DST", ws: "w9" });
        // Stale or replaced-id live grab fences the crossed join.
        state.grab = grabFacts("move", "71", true);
        acceptPreview(crossPreview, emptiedCrossWorkspaces);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "stale grab");
        state.grab = grabFacts("move", "71", false, "g2");
        acceptPreview(crossPreview, emptiedCrossWorkspaces);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "replaced grab id");
        state.grab = grabFacts("move", "71");
        // Unproved destination (empty bind) fences even crossed.
        acceptPreview(crossPreview, [
            previewWorkspaceRow("ws-1", row.out, ""),
            previewWorkspaceRow("ws-2", "o-DST", "", 1),
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "unproved destination");

        state.homes.set("72", { out: "o-DST", ws: "w9" });
        state.paintable = (out: string): boolean => out !== "o-DST";
        acceptPreview(crossPreview, crossWorkspaces);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.paintable = null;
        // Same output never bypasses the source bind: moving
        // within one output to a proved domain workspace still
        // needs the explicit at-source proof.
        const sameOutSnap = {
            ...crossSnap,
            native: [
                { out: row.out, order: [row.nativeWs, "w9"], current: row.nativeWs, occupancy: [] },
                { out: "o-DST", order: ["w9"], current: "w9", occupancy: [] },
            ],
        };
        adapter.deriveIngress(sameOutSnap, [], adapter.beginFence());
        state.homes.set("71", { out: row.out, ws: "w9" });
        state.homes.set("72", { out: row.out, ws: "w9" });
        acceptPreview({
            ...preview, domainWs: "ws-1d", win: "72",
            hover: { ...preview.hover, domainWs: "ws-1d", priorOut: row.out, priorWs: "ws-1" },
        }, [
            previewWorkspaceRow("ws-1", row.out, ""),
            previewWorkspaceRow("ws-1d", row.out, "w9", 1),
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview, null);
    });

    it("M3: owned preview joins on logical workspaces when every bind is empty", () => {
        const { adapter, renderer, state } = makePreviewHarness(true);
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const srcOut = snap.windows[0]?.out ?? "";
        // Owned captures build no native roster rows: the snapshot
        // the adapter holds carries none, so no bind/roster proof
        // is available and the reply's logical rows must carry it.
        adapter.deriveIngress({ ...snap, native: [] }, [], adapter.beginFence());
        // Live homes speak native lifetime ids (never the logical
        // ids); only presence + output may join in owned mode.
        state.homes.set("71", { out: srcOut, ws: "w0" });
        state.homes.set("72", { out: srcOut, ws: "w1" });
        state.grab = grabFacts("move", "71", false, "7");
        const moverRow = ownedWindowRow("71", srcOut, "ws-1");
        const targetRow = ownedWindowRow("72", srcOut, "ws-1");
        const samePreview = {
            id: "7", rev: "1", domainOut: srcOut, domainWs: "ws-1",
            sourceOut: srcOut, sourceWs: "ws-1", rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: {
                domainOut: srcOut, domainWs: "ws-1", leaf: "71", win: "71",
                rev: "1", prior: null, priorOut: srcOut, priorWs: "ws-1",
            }, win: "72",
        };
        const ownedWorkspaces = (domainOut: string, domainWs: string): WorldReply["workspaces"] => [
            previewWorkspaceRow("ws-1", srcOut, ""),
            previewWorkspaceRow(domainWs, domainOut, ""),
        ];
        const ownedOutputs = (viewOut: string, view: string): WorldReply["outputs"] => {
            const rows: WorldReply["outputs"] = [
                { out: srcOut, view: srcOut === viewOut ? view : "ws-1", mode: "tiled", hold: "" },
            ];
            if (viewOut !== srcOut) {
                rows.push({ out: viewOut, view, mode: "tiled", hold: "" });
            }
            return rows;
        };
        const acceptOwned = (
            dragPreview: WorldReply["dragPreview"],
            windows: WorldReply["windows"],
            workspaces: WorldReply["workspaces"],
            outputs: WorldReply["outputs"],
        ): void => {
            adapter.acceptReply(replyShell(windows, { workspaces, outputs, dragPreview }));
        };
        // Same output, populated domain: the domain workspace is
        // core-shown on its output and the target row sits in it.
        acceptOwned(samePreview, [moverRow, targetRow], [previewWorkspaceRow("ws-1", srcOut, "")], ownedOutputs(srcOut, "ws-1"));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, samePreview, "same-output owned preview paints");

        // Cross-output, populated domain.
        const crossPreview = {
            ...samePreview, domainOut: "o-DST", domainWs: "ws-9", win: "72",
            hover: { ...samePreview.hover, domainOut: "o-DST", domainWs: "ws-9" },
        };
        const crossTargetRow = ownedWindowRow("72", "o-DST", "ws-9");
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        acceptOwned(crossPreview, [moverRow, crossTargetRow], ownedWorkspaces("o-DST", "ws-9"), ownedOutputs("o-DST", "ws-9"));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "cross-output owned preview paints");
        // The mover has crossed live onto the domain output.
        state.homes.set("71", { out: "o-DST", ws: "w9" });
        acceptOwned(crossPreview, [moverRow, crossTargetRow], ownedWorkspaces("o-DST", "ws-9"), ownedOutputs("o-DST", "ws-9"));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "crossed mover still paints cross-output");
        state.homes.set("71", { out: srcOut, ws: "w0" });

        // Cross-output, empty domain: the singleton target is the
        // mover itself and no window row sits in the shown domain
        // workspace. The mover is still live on the source output:
        // core shields its homing to the source until release, so
        // the singleton paints from the at-source arm alone.
        const emptyPreview = { ...crossPreview, win: "71" };
        acceptOwned(emptyPreview, [moverRow], ownedWorkspaces("o-DST", "ws-9"), ownedOutputs("o-DST", "ws-9"));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, emptyPreview, "cross-output empty owned preview paints while mover is at source");
        state.homes.set("71", { out: "o-DST", ws: "w9" });
        acceptOwned(emptyPreview, [moverRow], ownedWorkspaces("o-DST", "ws-9"), ownedOutputs("o-DST", "ws-9"));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, emptyPreview, "cross-output empty owned preview paints once crossed");
        state.homes.set("71", { out: srcOut, ws: "w0" });
        state.homes.set("72", { out: "o-DST", ws: "w9" });

        const acceptCross = (windows: WorldReply["windows"]): void => {
            acceptOwned(crossPreview, windows, ownedWorkspaces("o-DST", "ws-9"), ownedOutputs("o-DST", "ws-9"));
        };
        // Live negatives only: core-row shapes below are guaranteed
        // by prune_drag_preview at publish, so no synthetic core
        // reply can carry them beside a live preview.
        state.homes.delete("71");
        acceptCross([moverRow, crossTargetRow]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "mover live home missing");
        state.homes.set("71", { out: srcOut, ws: "w0" });
        state.homes.delete("72");
        acceptCross([moverRow, crossTargetRow]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "target live home missing");
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        state.homes.set("71", { out: "o-THIRD", ws: "w0" });
        acceptCross([moverRow, crossTargetRow]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "mover live on a third output");
        state.homes.set("71", { out: srcOut, ws: "w0" });
        state.homes.set("72", { out: srcOut, ws: "w1" });
        acceptCross([moverRow, crossTargetRow]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "target live on the source output");
        state.homes.set("72", { out: "o-DST", ws: "w9" });
        state.focused = "72";
        acceptCross([moverRow, crossTargetRow]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "foreground is not the mover");
        state.focused = "71";
        // Source view switches mid-drag: core keeps publishing the
        // preview (and the mover's composed visibility follows the
        // hidden source workspace), so the preview remains shown.
        acceptOwned(crossPreview, [ownedWindowRow("71", srcOut, "ws-1", false), crossTargetRow], ownedWorkspaces("o-DST", "ws-9"), [
            { out: srcOut, view: "ws-other", mode: "tiled", hold: "" },
            { out: "o-DST", view: "ws-9", mode: "tiled", hold: "" },
        ]);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "preview remains shown when the source view switches");
        // Domain view moves off the domain workspace: core prunes
        // the preview, so the newer reply carries dragPreview null
        // and no earlier paint is preserved.
        acceptCross([moverRow, crossTargetRow]);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, crossPreview, "painted before the domain view moves");
        acceptOwned(null, [moverRow, crossTargetRow], ownedWorkspaces("o-DST", "ws-9"), [
            { out: srcOut, view: "ws-1", mode: "tiled", hold: "" },
            { out: "o-DST", view: "ws-other", mode: "tiled", hold: "" },
        ]);
        assert.equal(renderer.accepts.at(-1)?.preview, null, "pruned preview (null) on the newer reply after the domain view moves");
        // Discriminator: the identical owned-shaped reply on a
        // native adapter (no owned licence) fences, even though
        // every core row and live join would satisfy the owned arm
        // and the snapshot carries no native roster.
        const nativeAdapter = makePreviewHarness(false);
        nativeAdapter.adapter.deriveIngress({ ...snap, native: [] }, [], nativeAdapter.adapter.beginFence());
        nativeAdapter.state.homes.set("71", { out: srcOut, ws: "w0" });
        nativeAdapter.state.homes.set("72", { out: "o-DST", ws: "w9" });
        nativeAdapter.state.grab = grabFacts("move", "71", false, "7");
        nativeAdapter.adapter.acceptReply(replyShell([moverRow, crossTargetRow], {
            workspaces: ownedWorkspaces("o-DST", "ws-9"),
            outputs: ownedOutputs("o-DST", "ws-9"),
            dragPreview: crossPreview,
        }));
        assert.equal(nativeAdapter.renderer.accepts.at(-1)?.preview, null, "owned-shaped reply fences without the owned licence");
    });

    it("M3: fullscreen change hides on loss only, never rearms on exit", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        renderer.result = { ...renderer.result, borderShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        const acceptsAfterShow = renderer.accepts.length;
        // Exit-side signal (still paintable): no re-accept, no rearm.
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 0);
        // Loss-side signal: hide-only retirement runs, never accept.
        state.paintable = (out: string): boolean => out !== "o-HDMI-1";
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 1);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        // A shape the renderer had not shown stays stripped on loss.
        const second = makeAdapterHarness();
        const material2 = second.adapter.deriveIngress(snap, [], second.adapter.beginFence());
        assert.ok(material2 !== null && material2.witness !== null);
        second.state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        second.adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material2.witness) }));
        second.state.paintable = (): boolean => false;
        second.adapter.handleFullscreenChanged();
        assert.equal(second.renderer.accepts.length, 1);
        assert.equal(second.renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("M3: fullscreen change retires the border on the focused-window gate, not the monitor-wide one", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        renderer.result = { ...renderer.result, borderShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        const acceptsAfterShow = renderer.accepts.length;
        // An unfocused fullscreen window on the same monitor (the
        // monitor-wide gate shut, the focused-window gate open)
        // must not retire the border of the ordinary focused win.
        state.paintable = (): boolean => false;
        state.borderPaintable = (): boolean => true;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 0);
        // The focused window itself becomes fullscreen (or focus
        // returns to a fullscreen window): the focused gate shuts
        // and the very same signal retires the border at once,
        // even though the monitor-wide gate reopened.
        state.paintable = (): boolean => true;
        state.borderPaintable = (): boolean => false;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 1);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("M3: fullscreen change retires the underlay on the monitor-wide gate while the border stays", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-HDMI-1", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        renderer.result = { ...renderer.result, borderShown: true, underlayShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
        }));
        const acceptsBefore = renderer.accepts.length;
        // Unfocused fullscreen on the monitor: monitor-wide gate
        // shut, border gate open. Only the underlay retires.
        state.paintable = (): boolean => false;
        state.borderPaintable = (): boolean => true;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBefore);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["underlay"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, true);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.underlay.status, "hidden");
    });

    it("M3: async zero-scale promotion survives an underlay-only fullscreen loss; async hide retires on the next loss", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-HDMI-1", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        // The reply parks the border at zero scale (animation
        // still collapsed); it is not shown yet.
        renderer.result = { ...renderer.result, borderShown: false, borderRefusal: "zero-scale", underlayShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
        }));
        const acceptsBefore = renderer.accepts.length;
        // The animation completes with no intervening reply: the
        // frame-signal promotion shows the border asynchronously
        // through onBorderShown.
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null };
        renderer.host?.onBorderShown?.();
        // Another (unfocused) window goes fullscreen: the
        // monitor-wide gate shuts (underlay loss) while the
        // focused-window border gate stays open. The border is
        // neither targeted nor unshown, so it must survive.
        state.paintable = (): boolean => false;
        state.borderPaintable = (): boolean => true;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBefore);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["underlay"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, true);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.underlay.status, "hidden");
        // Symmetric async hide: a fresh reply re-shows border and
        // underlay, then a frame signal hides the border for a
        // real reason with no intervening reply. A later
        // underlay-only loss must retire the now-hidden border
        // from the retained copy instead of keeping it visible
        // for a restack to resurrect.
        renderer.result = { ...renderer.result, borderShown: true, borderRefusal: null, underlayShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
        }));
        renderer.host?.onBorderHidden?.("subject-hidden");
        adapter.handleFullscreenChanged();
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border", "underlay"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("appearance: theme token wins only when readable; malformed falls to configured", () => {
        const readers = (over: {
            bools?: Record<string, boolean | null>;
            strings?: Record<string, string | null>;
            token?: string | null;
        }) => ({
            bool: (k: string): boolean | null => over.bools?.[k] ?? null,
            string: (k: string): string | null => over.strings?.[k] ?? null,
            accentToken: (): string | null => over.token ?? null,
        });
        // Theme on + readable token: St accent token on both theme
        // surfaces, independent switches honoured.
        const themed = resolveGnomeAppearance(readers({ token: "blue" }));
        assert.equal(themed.colors.border, "-st-accent-color");
        assert.equal(themed.colors.pagerHighlight, "-st-accent-color");
        const borderOnly = resolveGnomeAppearance(readers({
            token: "teal",
            bools: { "pager-highlight-use-theme": false },
            strings: { "pager-highlight-color": "#123456" },
        }));
        assert.equal(borderOnly.colors.border, "-st-accent-color");
        assert.equal(borderOnly.colors.pagerHighlight, "#123456");
        // Unreadable/empty token: configured colours win, never a
        // guessed palette.
        const configured = resolveGnomeAppearance(readers({
            token: null,
            strings: { "border-color": "#aabbcc", "pager-highlight-color": "#112233" },
        }));
        assert.equal(configured.colors.border, "#aabbcc");
        assert.equal(configured.colors.pagerHighlight, "#112233");
        const empty = resolveGnomeAppearance(readers({
            token: "",
            strings: { "border-color": "#aabbcc" },
        }));
        assert.equal(empty.colors.border, "#aabbcc");
        // Same-mode token change (blue -> teal) resolves to the
        // same token colours: no adapter repaint is pushed; the
        // Shell re-resolves `-st-accent-color` itself (pinned
        // st-settings/st-theme-context invalidation).
        assert.deepEqual(
            resolveGnomeAppearance(readers({ token: "teal" })),
            resolveGnomeAppearance(readers({ token: "blue" })),
        );
        // Malformed stored values fall back to ratified defaults;
        // valid ARGB preserves the original alpha byte.
        const malformed = resolveGnomeAppearance(readers({
            token: null,
            strings: { "border-color": "red", "underlay-color": "#123", "drag-preview-color": "#402a82da" },
            bools: { "drag-preview-enabled": null },
        }));
        assert.equal(malformed.colors.border, "#2a82da");
        assert.equal(malformed.colors.underlay, "rgba(42, 130, 218, 0.4)");
        assert.equal(malformed.colors.preview, "rgba(42, 130, 218, 0.25098039215686274)");
        // Low alpha round-trips exactly: St floors component*256
        // back to a byte, so 0x0a must render as 10/255, not the
        // three-decimal 0.039 (which floors to 9).
        const lowAlpha = resolveGnomeAppearance(readers({
            token: null,
            strings: { "underlay-color": "#0a2a82da" },
        }));
        assert.equal(lowAlpha.colors.underlay, "rgba(42, 130, 218, 0.0392156862745098)");
        assert.equal(malformed.dragPreviewEnabled, true);
        const disabled = resolveGnomeAppearance(readers({
            token: null,
            bools: { "drag-preview-enabled": false },
        }));
        assert.equal(disabled.dragPreviewEnabled, false);
    });

    it("appearance: restyleAppearance pushes pager colour, hides disabled preview, restyles shapes", () => {
        const { adapter, renderer, state, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.appearance = {
            colors: { border: "#111111", underlay: "rgba(1, 2, 3, 0.4)", preview: "rgba(4, 5, 6, 0.25)", pagerHighlight: "#222222" },
            dragPreviewEnabled: true,
        };
        renderer.result = { ...renderer.result, borderShown: true, previewShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.equal(renderer.accepts.length, 1);
        // Colour-only change: pager repaints, renderer restyles the
        // retained shapes in place (no new accept).
        state.appearance = {
            colors: { border: "#333333", underlay: "rgba(1, 2, 3, 0.4)", preview: "rgba(4, 5, 6, 0.25)", pagerHighlight: "#444444" },
            dragPreviewEnabled: true,
        };
        adapter.restyleAppearance();
        assert.equal(renderer.accepts.length, 1);
        assert.equal(renderer.restyleCount, 1);
        assert.ok(pagerState.highlights.includes("#444444"));
        // Disabling the preview while shown retires only that
        // lane through the paint-only restyle: no full
        // invalidate (border/underlay keep their paint), and the
        // retained raw preview drops with it.
        state.appearance = { ...state.appearance, dragPreviewEnabled: false };
        const invalidBefore = renderer.invalidateCount;
        const restyleBefore = renderer.restyleCount;
        adapter.restyleAppearance();
        assert.equal(renderer.invalidateCount, invalidBefore);
        assert.equal(renderer.restyleCount, restyleBefore + 1);
    });

    it("appearance: unproven interface schema paints the configured border colour (observed)", async () => {
        const { scope, ext, widgetsBefore } = m3Setup();
        try {
            gjsFake.interfaceSchemaProbe = "absent";
            await bootParked(ext);
            const configCall = gjsFake.dbusCalls.find((c) => c.methodName === "GetCurrentState");
            assert.ok(configCall !== undefined && configCall.callback !== null, "display config call recorded");
            configCall.callback(null, {
                deep_unpack: (): unknown => [[], [[["HDMI-1", "ACME", "Mon", "ser"]]]],
            });
            const body = await m3WakeAndCapture(ext);
            const witness = m3ReportWitness(body);
            const base = replyShell([]).presentation;
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness },
                },
            });
            await flushMicrotasks();
            // No interface settings were constructed, so the theme
            // gate stays closed and the configured default colour
            // is what actually paints - never the accent token.
            assert.equal(gjsFake.mutterSchemaIds.includes("org.gnome.desktop.interface"), false);
            const border = m3BorderWidget(widgetsBefore, "#2a82da");
            assert.ok(border !== undefined, "border widget painted with configured colour");
            assert.equal(typeof border.style === "string" && border.style.includes("-st-accent-color"), false);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("M3: focus change before restack invalidates; delayed overview reply reveals nothing", () => {
        const { adapter, renderer, state, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        renderer.result = { ...renderer.result, borderShown: true, previewShown: true, underlayShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        assert.equal(pagerState.updates.length, 1);
        // Focus moved without any signal reaching the adapter:
        // restack re-reads live foreground and fences instead.
        state.focused = "99";
        const restacksBefore = renderer.restackCount;
        const invalidBefore = renderer.invalidateCount;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore);
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        // Delayed overview capture: derivation, then overview
        // structural fence + invalidate, then the late reply.
        state.focused = "71";
        const late = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(late !== null && late.witness !== null);
        state.structural = "1";
        adapter.invalidate();
        const updatesBefore = pagerState.updates.length;
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(late.witness) }));
        const last = renderer.accepts.at(-1);
        assert.equal(last?.presentation.border.visible, false);
        assert.equal(last?.presentation.underlay.status, "hidden");
        assert.equal(last?.preview, null);
        assert.equal(pagerState.updates.length, updatesBefore);
    });

    it("M3: structural change after derivation fences the border witness", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const presentation = visibleBorderPresentation(material.witness);
        // Ordinary geometry (structural watermark unchanged) still arms.
        adapter.acceptReply(replyShell([], { presentation }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        // Structural change between derivation and reply: no rearm.
        const again = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(again !== null && again.witness !== null);
        state.structural = "1";
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(again.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, false);
        assert.deepEqual(state.warns.filter((m) => m.includes("structurally-fenced")), []);
        assert.ok(state.debugs.includes("event=presentation-structurally-fenced-hidden"));
    });

    it("M3: fullscreen loss retires affected shapes; exit and restack never resurrect", () => {
        const { adapter, renderer, state } = makePreviewHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: row.out,
        });
        // Mover 71 at its o-SRC source home; neighbour 72 at the
        // destination home on row.out.
        state.homes.set("71", { out: "o-SRC", ws: row.nativeWs });
        state.homes.set("72", { out: row.out, ws: snap.native[0]?.current ?? "" });
        state.grab = grabFacts("move", "71");
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: "ws-dom",
            sourceOut: "o-SRC", sourceWs: "ws-src", rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: {
                domainOut: "o-SRC", domainWs: "ws-src", leaf: "71", win: "71",
                rev: "1", prior: null, priorOut: row.out, priorWs: "ws-dom",
            }, win: "72",
        };
        renderer.result = { ...renderer.result, borderShown: true, previewShown: true };
        adapter.acceptReply(replyShell([], {
            workspaces: [
                previewWorkspaceRow("ws-src", "o-SRC", row.nativeWs),
                previewWorkspaceRow("ws-dom", row.out, snap.native[0]?.current ?? "", 1),
            ],
            presentation: visibleBorderPresentation(material.witness),
            dragPreview: preview,
        }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        assert.deepEqual(renderer.accepts.at(-1)?.preview, preview);
        // Source-only fullscreen loss retires border + preview.
        const acceptsBeforeLoss = renderer.accepts.length;
        state.paintable = (out: string): boolean => out !== "o-SRC" && out !== row.out;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBeforeLoss);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border", "preview"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.preview, null);
        const acceptsAfterLoss = renderer.accepts.length;
        // Native exit: no rearm from the fullscreen path or restack.
        state.paintable = null;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterLoss);
        // Restack re-pins via renderer.restack (no accept); the
        // retired shapes stay hidden because lastPresentation was
        // rewritten - proven by the hidden descriptor passed last.
        const restacksBefore = renderer.restackCount;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore + 1);
        assert.equal(renderer.accepts.length, acceptsAfterLoss);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("M3: gesture terminal fences a pending drag reply even when nothing was shown", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.home = { out: row.out, ws: row.nativeWs };
        state.grab = grabFacts("move", "71");
        // Nothing shown yet (lastResult null): a drag capture is
        // derived, its reply is in flight, and the grab ends.
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: "ws-1",
            sourceOut: row.out, sourceWs: "ws-1", rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: {
                domainOut: row.out, domainWs: "ws-1", leaf: "71", win: "71",
                rev: "1", prior: null, priorOut: row.out, priorWs: "ws-1",
            }, win: "71",
        };
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: row.out, homeWs: row.nativeWs,
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        const invalidBefore = renderer.invalidateCount;
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        adapter.acceptReply(replyShell([], {
            workspaces: [previewWorkspaceRow("ws-1", row.out, row.nativeWs)],
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
            dragPreview: preview,
        }));
        const last = renderer.accepts.at(-1);
        assert.equal(last?.presentation.border.visible, false);
        assert.equal(last?.presentation.underlay.status, "hidden");
        assert.equal(last?.preview, null);
    });

    it("M3: fullscreen change fails closed when the border subject join is unprovable", () => {
        for (const throwing of [false, true]) {
            const { adapter, renderer, state } = makeAdapterHarness();
            const manager = new FakeManager(1);
            const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
            const snap = adapterSnapshot([win], win, manager);
            const material = adapter.deriveIngress(snap, [], adapter.beginFence());
            assert.ok(material !== null && material.witness !== null);
            state.joins.set("71", {
                window: win as unknown as LiveWindowJoin["window"],
                actor: {} as LiveWindowJoin["actor"],
                out: "o-HDMI-1",
            });
            renderer.result = { ...renderer.result, borderShown: true };
            adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
            const acceptsBefore = renderer.accepts.length;
            // The subject no longer joins (or the join throws):
            // coverage on its output cannot be proved, so the
            // border retires fail-closed, hide-only, never accept.
            if (throwing) {
                state.currentThrows = true;
            } else {
                state.joins.delete("71");
            }
            adapter.handleFullscreenChanged();
            assert.equal(renderer.accepts.length, acceptsBefore);
            assert.equal(renderer.hideRetiredCalls.length, 1);
            assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border"]);
            assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        }
    });

    it("M3: fullscreen loss hides only that surface, never re-accepting shapes on another output", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        // Border subject lives on o-B; the found underlay home is o-A.
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-B",
        });
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-A", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        renderer.result = { ...renderer.result, borderShown: true, underlayShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
        }));
        const acceptsBefore = renderer.accepts.length;
        state.paintable = (out: string): boolean => out !== "o-A";
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBefore);
        assert.equal(renderer.hideRetiredCalls.length, 1);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["underlay"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, true);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.underlay.status, "hidden");
    });

    it("M3: unrepresentable underlay diagnoses once per episode, transients stay quiet", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const base = replyShell([]).presentation;
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-HDMI-1", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        const acceptFound = (underlay: WorldReply["presentation"]["underlay"]): void => {
            adapter.deriveIngress(snap, [], adapter.beginFence());
            adapter.acceptReply(replyShell([], { presentation: { ...base, underlay } }));
        };
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "unrepresentable", baseRev: null }, underlayStackingFailed: true,
        };
        acceptFound(found);
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 1);
        // A shown found resets the episode; the next failure diagnoses again.
        renderer.result = { ...renderer.result, underlayShown: true };
        acceptFound(found);
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "unrepresentable", baseRev: null }, underlayStackingFailed: false,
        };
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 2);
        // Transient suspended descriptor: no diagnostic.
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "suspended", baseRev: null }, underlayStackingFailed: false,
        };
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 2);
    });

    it("M3: restack keeps the border and underlay after rejecting a bound preview", () => {
        const { adapter, renderer, state } = makePreviewHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const row = snap.windows[0];
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.homes.set("71", { out: row.out, ws: row.nativeWs });
        state.grab = grabFacts("move", "71");
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const underlay: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: row.out, homeWs: "ws-1",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        renderer.result = { ...renderer.result, borderShown: true, underlayShown: true, underlay };
        adapter.acceptReply(replyShell([], {
            workspaces: [previewWorkspaceRow("ws-1", row.out, row.nativeWs)],
            presentation: { ...visibleBorderPresentation(material.witness), underlay },
            dragPreview: {
                id: "g1", rev: "1", domainOut: row.out, domainWs: "ws-1",
                sourceOut: row.out, sourceWs: "ws-1", rect: [300, 300, 200, 200],
                hover: {
                    domainOut: row.out, domainWs: "ws-1", leaf: "71", win: "71",
                    rev: "1", prior: null, priorOut: row.out, priorWs: "ws-1",
                },
                win: "72", // The insertion neighbour has disappeared.
            },
        }));
        const accepted = renderer.accepts.at(-1);
        assert.equal(accepted?.preview, null);
        assert.equal(accepted?.presentation.border.visible, true);
        assert.equal(accepted?.presentation.underlay.status, "found");

        const result = adapter.restack();
        assert.equal(result?.borderShown, true);
        assert.equal(result?.underlayShown, true);
        assert.equal(renderer.restackCount, 1);
        assert.equal(renderer.invalidateCount, 0);
    });

    it("M3: restack re-pins via renderer; gesture terminal and generation fences fire", () => {
        const { adapter, renderer, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        // Restack re-pins through the renderer; it does not re-accept.
        const acceptsBeforeRestack = renderer.accepts.length;
        adapter.restack();
        assert.equal(renderer.restackCount, 1);
        assert.equal(renderer.accepts.length, acceptsBeforeRestack);
        // Gesture terminal invalidates retained shapes regardless of
        // which surface was shown (move end hides underlay+preview).
        const invalidBefore = renderer.invalidateCount;
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        renderer.result = { ...renderer.result, previewShown: true };
        adapter.acceptReply(replyShell([]));
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 2);
        // Retained shapes are gone after invalidation.
        const restacksBefore = renderer.restackCount;
        const acceptsBefore = renderer.accepts.length;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore);
        assert.equal(renderer.accepts.length, acceptsBefore);
        adapter.dropGeneration();
        assert.equal(pagerState.clears, 1);
        assert.equal(renderer.invalidateCount, invalidBefore + 3);
    });

    it("M3: actor-unit border values convert to CSS px by stage scale, capability defaults off", () => {
        assert.equal(cssPxFromActorUnits(2, 2), "1px");
        assert.equal(cssPxFromActorUnits(3, 1.5), "2px");
        assert.equal(cssPxFromActorUnits(0, 4), "0px");
        assert.equal(cssPxFromActorUnits(1, 1), "1px");
        // The offline St fake has no ThemeContext surface: factor 1.
        assert.equal(themeScaleFactor(null), 1);
        assert.equal(gnomeCapabilities(false, false, true).nonOverlayPager, true);
        assert.equal(gnomeCapabilities(false, false).nonOverlayPager, false);
    });

    it("M3 F16.1: border style host renders with the one sampled scale, not a resample", () => {
        const context = installThemeContext(2);
        const { adapter, capturedHost } = makeStagefulAdapter();
        try {
            const host = capturedHost();
            assert.equal(host.borderStyleScale?.(), 2);
            const border = visibleBorderPresentation({ win: "71", obs: "1", frame: [10, 20, 200, 150], foreground: "71" }).border;
            const actor = new Widget();
            // width 2 / radius 6 actor units at sampled factor 2.
            host.applyBorderStyle?.(actor as unknown as NativeOverlayActorLike, border, 2);
            assert.equal(
                actor.style,
                `border: 1px solid ${FALLBACK_APPEARANCE.colors.border}; border-radius: 3px; background-color: rgba(0, 0, 0, 0);`,
            );
            // The live factor moves on: rendering still honours the
            // sampled factor passed in, while a fresh sample reads 4.
            context.scale_factor = 4;
            host.applyBorderStyle?.(actor as unknown as NativeOverlayActorLike, border, 2);
            assert.equal(
                actor.style,
                `border: 1px solid ${FALLBACK_APPEARANCE.colors.border}; border-radius: 3px; background-color: rgba(0, 0, 0, 0);`,
            );
            assert.equal(host.borderStyleScale?.(), 4);
        } finally {
            adapter.dispose();
            gjsFake.themeContext = null;
        }
    });

    it("M3 F16.1: a stage theme scale change restyles the retained border without a focus change or a new accept", () => {
        const context = installThemeContext(1);
        const { adapter, renderer } = makeStagefulAdapter();
        try {
            const manager = new FakeManager(1);
            const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
            const snap = adapterSnapshot([win], win, manager);
            const material = adapter.deriveIngress(snap, [], adapter.beginFence());
            assert.ok(material !== null && material.witness !== null);
            adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
            assert.equal(renderer.accepts.length, 1);
            assert.equal(renderer.restyleCount, 0);
            assert.equal(context.handlerCount(), 1);

            // Same subject, no focus change, no new reply: the
            // theme-context "changed" lane enters the existing
            // paint-only restyle, never a covering accept.
            context.scale_factor = 2;
            context.fireChanged();
            assert.equal(renderer.restyleCount, 1);
            assert.equal(renderer.accepts.length, 1);

            adapter.dispose();
            assert.equal(context.handlerCount(), 0);
            context.fireChanged();
            assert.equal(renderer.restyleCount, 1);
        } finally {
            adapter.dispose();
            gjsFake.themeContext = null;
        }
    });

    it("M3 lifecycle: border paints on matching witness, hides on overview/fullscreen/restack, dies on disable", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        let disabled = false;
        try {
            await bootParked(ext);
            assert.ok(display.handlers.has("restacked"));
            assert.ok(display.handlers.has("in-fullscreen-changed"));
            // Complete the recorded GetCurrentState call so captures
            // are complete and the witness can mint.
            const configCall = gjsFake.dbusCalls.find((c) => c.methodName === "GetCurrentState");
            assert.ok(configCall !== undefined && configCall.callback !== null, "display config call recorded");
            configCall.callback(null, {
                deep_unpack: (): unknown => [[], [[["HDMI-1", "ACME", "Mon", "ser"]]]],
            });
            const body = await m3WakeAndCapture(ext);
            const witness = m3ReportWitness(body);
            const base = replyShell([]).presentation;
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness },
                },
            });
            await flushMicrotasks();
            const border = m3BorderWidget(widgetsBefore);
            assert.ok(border !== undefined, "border widget created");
            assert.equal(border.visible, true);
            assert.equal(border.positionX, 10);
            assert.equal(border.positionY, 20);
            assert.equal(border.widthValue, 200);
            assert.equal(border.heightValue, 150);
            // Overview showing hides strictly; hidden re-captures fresh.
            __fireOverview("showing");
            assert.equal(border.visible, false);
            __fireOverview("hidden");
            const body2 = await m3WakeAndCapture(ext);
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: m3ReportWitness(body2) },
                },
            });
            await flushMicrotasks();
            assert.equal(border.visible, true);
            // A fullscreen window elsewhere on the output does not
            // hide the ordinary focused window's border.
            display.monitorFullscreen = true;
            display.fire("in-fullscreen-changed", display as never);
            assert.equal(border.visible, true);
            // The loss-side signal also schedules a capture here;
            // settle it with a fresh covering reply (which paints:
            // the focused window itself is ordinary) so no stale
            // reply intervenes later.
            const bodyElsewhere = await m3WakeAndCapture(ext);
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: m3ReportWitness(bodyElsewhere) },
                },
            });
            await flushMicrotasks();
            assert.equal(border.visible, true);
            // The focused window itself going fullscreen hides via
            // the live gate; exit never rearms without a fresh
            // covering reply.
            win.make_fullscreen();
            display.fire("in-fullscreen-changed", display as never);
            assert.equal(border.visible, false);
            // The loss signal also schedules a capture; settle it
            // before the exit signal so no stale reply intervenes.
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(border.visible, false);
            win.unmake_fullscreen();
            display.monitorFullscreen = false;
            display.fire("in-fullscreen-changed", display as never);
            assert.equal(border.visible, false);
            const bodyFs = await m3WakeAndCapture(ext);
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: m3ReportWitness(bodyFs) },
                },
            });
            await flushMicrotasks();
            assert.equal(border.visible, true);
            // Restacked re-pins the retained border through the renderer.
            display.fire("restacked");
            assert.equal(border.visible, true);
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(border.visible, false);
            // Structural focus change hides synchronously; the fresh
            // covering capture re-arms with a fresh witness.
            const focusBody = (): Promise<Record<string, unknown>> => m3WakeAndCapture(ext);
            const wakeBorder = async (): Promise<{ win: string; obs: string; frame: [number, number, number, number]; foreground: string }> => {
                const w = m3ReportWitness(await focusBody());
                await acceptCapture({
                    presentation: {
                        ...base, foreground: "71",
                        border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: w },
                    },
                });
                await flushMicrotasks();
                return w;
            };
            display.fire("notify::focus-window");
            assert.equal(border.visible, false);
            await wakeBorder();
            assert.equal(border.visible, true);
            // Minimize toggle is structural too.
            win.fire("notify::minimized", win as never);
            assert.equal(border.visible, false);
            await wakeBorder();
            assert.equal(border.visible, true);
            // Unmanaging fences the join: even a fresh witness cannot paint.
            win.fire("unmanaging", win as never);
            assert.equal(border.visible, false);
            // Unmanaging schedules no capture of its own; the
            // focus wake drives the covering capture whose fresh
            // witness still cannot paint the marked join.
            display.fire("notify::focus-window");
            await wakeBorder();
            assert.equal(border.visible, false);
            ext.disable();
            disabled = true;
            assert.equal(border.destroyed, true);
            assert.equal(win.destroyed, false);
        } finally {
            if (!disabled) {
                ext.disable();
            }
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: unreadable Overview fails the M3 paint gate closed", async () => {
        const { display, scope, ext, widgetsBefore } = m3Setup();
        let disabled = false;
        const restoreOverview = (): void => {
            Object.defineProperty(overview, "visible", {
                value: false, writable: true, configurable: true, enumerable: true,
            });
        };
        try {
            await bootParked(ext);
            const configCall = gjsFake.dbusCalls.find((c) => c.methodName === "GetCurrentState");
            assert.ok(configCall !== undefined && configCall.callback !== null, "display config call recorded");
            configCall.callback(null, {
                deep_unpack: (): unknown => [[], [[["HDMI-1", "ACME", "Mon", "ser"]]]],
            });
            const base = replyShell([]).presentation;
            const acceptBorder = async (): Promise<void> => {
                const body = await m3WakeAndCapture(ext);
                const witness = m3ReportWitness(body);
                await acceptCapture({
                    presentation: {
                        ...base, foreground: "71",
                        border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness },
                    },
                });
                await flushMicrotasks();
            };
            await acceptBorder();
            const border = m3BorderWidget(widgetsBefore);
            assert.ok(border !== undefined, "border widget created");
            assert.equal(border.visible, true);

            // Capture can still report facts, but presentation cannot
            // prove `visible === false` and must hide the border.
            Object.defineProperty(overview, "visible", {
                configurable: true,
                enumerable: true,
                get(): boolean {
                    throw new Error("fake overview unreadable");
                },
            });
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, false);

            // Unknown (non-boolean) value fails closed the same way.
            Object.defineProperty(overview, "visible", {
                value: undefined, writable: true, configurable: true, enumerable: true,
            });
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, false);

            // A readable false repaints on the next covering reply.
            restoreOverview();
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, true);
            ext.disable();
            disabled = true;
            assert.equal(border.destroyed, true);
        } finally {
            restoreOverview();
            if (!disabled) {
                ext.disable();
            }
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: grab preview paints joined and hides at the terminal signal", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        const grabEventLocal = (typeValue: number, button: number, keySymbol: number): Record<string, unknown> => ({
            type: (): number => typeValue,
            get_button: (): number => button,
            get_key_symbol: (): number => keySymbol,
            get_flags: (): number => 0,
        });
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const started = pendingPlannerBody("DescribeWorld");
            const sReport = started.report as {
                gestureIngress?: { id?: string; win?: string };
                native?: Array<{ out: string; current: string }>;
            };
            const native0 = sReport.native?.[0];
            assert.ok(native0 !== undefined, "native lane present");
            const grabId = typeof sReport.gestureIngress?.id === "string" ? sReport.gestureIngress.id : "1";
            await acceptCapture({
                workspaces: [previewWorkspaceRow("ws-1", native0.out, native0.current)],
                dragPreview: {
                    id: grabId, rev: "1", domainOut: native0.out, domainWs: "ws-1",
                    sourceOut: native0.out, sourceWs: "ws-1",
                    rect: [300, 300, 200, 200],
                    hover: {
                        domainOut: native0.out, domainWs: "ws-1", leaf: "71", win: "71",
                        rev: "1", prior: null, priorOut: native0.out, priorWs: "ws-1",
                    }, win: "71",
                },
            });
            await flushMicrotasks();
            const preview = m3PreviewWidget(widgetsBefore);
            assert.ok(preview !== undefined, "preview widget created");
            assert.equal("style" in preview.params, false);
            assert.equal(preview.visible, true);
            assert.equal(preview.positionX, 300);
            assert.equal(preview.positionY, 300);
            assert.equal(preview.widthValue, 200);
            assert.equal(preview.heightValue, 200);
            // Terminal grab signal hides the preview before any capture settles.
            gjsFake.currentEvent = grabEventLocal(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            assert.equal(preview.visible, false);
            __flushGlue();
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(preview.visible, false);
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: grab-op-end without a window arg still terminates the grab fail-closed", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        const grabEventLocal = (typeValue: number, button: number, keySymbol: number): Record<string, unknown> => ({
            type: (): number => typeValue,
            get_button: (): number => button,
            get_key_symbol: (): number => keySymbol,
            get_flags: (): number => 0,
        });
        const wakePreview = async (): Promise<{ id: string; out: string; ws: string }> => {
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const started = pendingPlannerBody("DescribeWorld");
            const sReport = started.report as {
                gestureIngress?: { id?: string };
                native?: Array<{ out: string; current: string }>;
            };
            const native0 = sReport.native?.[0];
            assert.ok(native0 !== undefined, "native lane present");
            const grabId = typeof sReport.gestureIngress?.id === "string" ? sReport.gestureIngress.id : "1";
            await acceptCapture({
                workspaces: [previewWorkspaceRow("ws-1", native0.out, native0.current)],
                dragPreview: {
                    id: grabId, rev: "1", domainOut: native0.out, domainWs: "ws-1",
                    sourceOut: native0.out, sourceWs: "ws-1",
                    rect: [300, 300, 200, 200],
                    hover: {
                        domainOut: native0.out, domainWs: "ws-1", leaf: "71", win: "71",
                        rev: "1", prior: null, priorOut: native0.out, priorWs: "ws-1",
                    }, win: "71",
                },
            });
            await flushMicrotasks();
            return { id: grabId, out: native0.out, ws: native0.current };
        };
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await wakePreview();
            const preview = m3PreviewWidget(widgetsBefore);
            assert.ok(preview !== undefined, "preview widget created");
            assert.equal(preview.visible, true);
            // Terminal signal with no window arg while the grab is
            // active: fail-closed cancel, barrier cleared, preview
            // hidden synchronously - never left armed.
            gjsFake.currentEvent = grabEventLocal(7, 1, 0);
            display.fire("grab-op-end", display as never);
            gjsFake.currentEvent = null;
            assert.equal(preview.visible, false);
            // Settle the cancelled-terminal capture and any followup
            // captures it queued, so the next wake is the fresh grab.
            for (let round = 0; round < 4; round += 1) {
                await flushMicrotasks();
                __flushGlue();
                await flushMicrotasks();
                if (!gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                    break;
                }
                await acceptCapture();
            }
            assert.equal(preview.visible, false);
            // The barrier cleared: a fresh grab begins and paints.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await wakePreview();
            assert.equal(preview.visible, true);
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: pager surface declares capability, projects rows, clears on session loss", async () => {
        const { display, scope, ext } = m3Setup();
        void display;
        try {
            __setPagerSurfacePresent(true);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            const caps = hs.capabilities as { nonOverlayPager?: boolean };
            assert.equal(caps.nonOverlayPager, true);
            await acceptPlannerBind();
            const pagerRows: WorldReply["presentation"]["pager"] = [{
                out: "o0",
                workspaces: [{
                    id: "ws-a", ordinal: 0, label: "1", current: true, occupied: true,
                    containsFocused: true, trailing: false,
                    windows: [{ win: "71", frame: [10, 20, 200, 150] }],
                }],
            }];
            // Wire format omits trailing when false (parser rejects
            // an explicit false); drop it before the fake reply.
            delete (pagerRows[0]?.workspaces[0] as unknown as Record<string, unknown>)["trailing"];
            await acceptCapture({
                workspaces: replyShell([]).workspaces,
                outputs: replyShell([]).outputs,
                windows: [{
                    win: "71", out: "o0", ws: "ws-a", alloc: null, frame: [10, 20, 200, 150],
                    frame_auth: "untouched", frame_hold: "", member_auth: "untouched", member_hold: "",
                    frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                    visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
                }],
                presentation: {
                    ...replyShell([]).presentation,
                    foreground: "71",
                    pager: pagerRows,
                },
            });
            await flushMicrotasks();
            // Two independent surfaces: the menu icon keeps its
            // historical role, the strip mounts left at position 0.
            assert.equal(gjsFake.pagerButtonsCreated, 2);
            assert.deepEqual(gjsFake.pagerPanelAdds.map((add) => add.role), ["omnitiler-pager", "omnitiler-pager-strip"]);
            assert.deepEqual(gjsFake.pagerPanelAdds[1], { role: "omnitiler-pager-strip", position: 0, box: "left" });
            assert.ok(panel.statusArea["omnitiler-pager-strip"] !== undefined, "pager strip panel entry present");
            const entry = panel.statusArea["omnitiler-pager"] as { menu: { items: Array<{ label?: { text: string }; text?: string }>; open(): void } } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            assert.ok(entry.menu.items.length > 0, "pager menu projected");
            __vanishPlanner();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            // Session loss clears projected rows; the settings entry
            // legitimately remains.
            const labels = entry.menu.items.map((i) => i.label?.text ?? i.text ?? "");
            assert.ok(!labels.includes("o0"), `pager header cleared: ${JSON.stringify(labels)}`);
            assert.ok(!labels.includes("1"), `pager workspace cleared: ${JSON.stringify(labels)}`);
            assert.ok(labels.some((l) => l.includes("Settings")), `settings entry remains: ${JSON.stringify(labels)}`);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    for (const fails of ["app menu", "strip"] as const) {
        it(`M3 lifecycle: ${fails} attach failure leaves the other panel item working`, async () => {
            const { scope, ext } = m3Setup();
            const menuRole = "omnitiler-pager";
            const stripRole = "omnitiler-pager-strip";
            const occupied = {};
            const survivor = fails === "app menu" ? stripRole : menuRole;
            try {
                __setPagerSurfacePresent(true);
                if (fails === "app menu") {
                    panel.statusArea[menuRole] = occupied;
                } else {
                    gjsFake.drawingAreaThrows = true;
                }
                __appearPlanner(":1.42");
                ext.enable();
                await flushMicrotasks();
                const hs = pendingPlannerBody("DiscoverWorld");
                const caps = hs.capabilities as { nonOverlayPager: boolean };
                // Either successfully mounted OS-chrome surface
                // declares the capability on its own: the menu
                // icon and the strip are both non-overlay pager
                // surfaces, so the survivor alone suffices.
                assert.equal(caps.nonOverlayPager, true);
                assert.deepEqual(gjsFake.pagerPanelAdds.map((add) => add.role), [survivor]);
                const mounted = panel.statusArea[survivor] as { destroyed: boolean };
                assert.equal(mounted.destroyed, false);

                ext.disable();
                assert.equal(mounted.destroyed, true);
                assert.equal(panel.statusArea[survivor], undefined);
                if (fails === "app menu") {
                    assert.equal(panel.statusArea[menuRole], occupied);
                }
            } finally {
                ext.disable();
                __setPagerSurfacePresent(false);
                delete scope.window_group;
                cleanGlobal(scope);
            }
        });
    }

    it("M3 lifecycle: with neither pager surface mounted the capability stays false", async () => {
        const { scope, ext } = m3Setup();
        try {
            __setPagerSurfacePresent(false);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            const caps = hs.capabilities as { nonOverlayPager: boolean };
            assert.equal(caps.nonOverlayPager, false);
            assert.deepEqual(gjsFake.pagerPanelAdds, []);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: disable/re-enable redeclares from the mount verdict of the new enable", async () => {
        const { scope, ext } = m3Setup();
        // The handshake of the latest enable is the last recorded
        // DiscoverWorld call (earlier enables' calls stay in the
        // fake log, uncompleted).
        const latestCapabilities = (): { nonOverlayPager: boolean } => {
            const call = [...gjsFake.plannerCalls].reverse().find((entry) => entry.method === "DiscoverWorld");
            assert.ok(call !== undefined, "handshake recorded");
            return (JSON.parse(call.body) as { capabilities: { nonOverlayPager: boolean } }).capabilities;
        };
        try {
            // First life: no panel surface, nothing mounts, the
            // declaration stays false for the whole enable.
            __setPagerSurfacePresent(false);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            assert.equal(latestCapabilities().nonOverlayPager, false);
            assert.equal(gjsFake.pagerPanelAdds.length, 0);
            ext.disable();
            // Second life: the surface became available between
            // enables, so both surfaces mount and the new fixed
            // declaration flips true.
            __setPagerSurfacePresent(true);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            assert.equal(latestCapabilities().nonOverlayPager, true);
            assert.deepEqual(
                gjsFake.pagerPanelAdds.map((add) => add.role),
                ["omnitiler-pager", "omnitiler-pager-strip"],
            );
            ext.disable();
            assert.equal(panel.statusArea["omnitiler-pager"], undefined);
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined);
            // Third life: the surface went away again; the new
            // enable mounts nothing and redeclares false. No
            // attach retry or polling bridges the lives - the
            // verdict is simply re-probed at each enable.
            __setPagerSurfacePresent(false);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            assert.equal(latestCapabilities().nonOverlayPager, false);
            assert.equal(gjsFake.pagerPanelAdds.length, 2, "absent surface mounts nothing new");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: menu-only surface declares the pager and projects a suspended fullscreen ring", async () => {
        const { scope, ext } = m3Setup();
        try {
            __setPagerSurfacePresent(true);
            // The strip cannot mount its drawing surface; the
            // menu button can. The menu alone must still declare
            // the capability core needs to keep a fullscreen-
            // covered output's ring addressable.
            gjsFake.drawingAreaThrows = true;
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            const caps = hs.capabilities as { nonOverlayPager?: boolean };
            assert.equal(caps.nonOverlayPager, true);
            assert.deepEqual(gjsFake.pagerPanelAdds.map((add) => add.role), ["omnitiler-pager"]);
            await acceptPlannerBind();
            // Suspended shape: the covered output keeps its
            // logical ring row with no window content.
            const pagerRows: WorldReply["presentation"]["pager"] = [{
                out: "o0",
                workspaces: [{
                    id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                    containsFocused: false, trailing: false,
                    windows: [],
                }],
            }];
            delete (pagerRows[0]?.workspaces[0] as unknown as Record<string, unknown>)["trailing"];
            await acceptCapture({
                workspaces: replyShell([]).workspaces,
                outputs: replyShell([]).outputs,
                windows: [{
                    win: "71", out: "o0", ws: "ws-a", alloc: null, frame: [10, 20, 200, 150],
                    frame_auth: "untouched", frame_hold: "", member_auth: "untouched", member_hold: "",
                    frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                    visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
                }],
                presentation: {
                    ...replyShell([]).presentation,
                    foreground: "71",
                    suspendedOutput: "o0",
                    pager: pagerRows,
                },
            });
            await flushMicrotasks();
            const entry = panel.statusArea["omnitiler-pager"] as { menu: { items: Array<{ label?: { text: string }; text?: string }>; open(): void } } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            const labels = entry.menu.items.map((i) => i.label?.text ?? i.text ?? "");
            assert.ok(labels.includes("Workspace 1"), `suspended ring projected in menu-only: ${JSON.stringify(labels)}`);
            assert.ok(!labels.includes("o0"), "wire output id never shown");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });
});
