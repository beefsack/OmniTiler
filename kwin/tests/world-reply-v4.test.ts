// Focused v4 reply-parser coverage (strict exact-shape decode): the parser
// accepts the actual Rust-shaped v4 fixtures (bound with the broker
// transport bindings) and refuses single-mutation violations exactly.
// Fixtures are READ ONLY: every mutation works on an in-memory clone.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { isCoreWorldReply, parseDiscoveryReply, parseWorldReply } from "../../ts/world-client/src/index";

const DIR = join("..", "test-fixtures", "world-wire", "v4-active", "messages");
const FROZEN_DIR = join("..", "test-fixtures", "world-wire", "v4", "messages");
const raw = (name: string): string => readFileSync(join(DIR, name), "utf8");
const frozenRaw = (name: string): string => readFileSync(join(FROZEN_DIR, name), "utf8");
const doc = (name: string): Record<string, unknown> => JSON.parse(raw(name));
// Broker bind_response semantics: quoted-decimal watermark/clock plus null
// gestureAssoc / gestureSettledAssoc defaults on the bound capture lane.
const boundText = (body: Record<string, unknown>): string =>
    JSON.stringify({ ...body, source: "src-a", nativeInvalid: "1", clock: "2", gestureAssoc: null, gestureSettledAssoc: null });
const clone = (name: string): Record<string, unknown> => JSON.parse(raw(name));

describe("world-reply-v4", () => {
    it("observe binds, anchored border, visibility lane, rev", () => {
        const parsed = parseWorldReply(boundText(doc("reply-observe.json")));
        assert.ok(isCoreWorldReply(parsed));
        const border = parsed.presentation.border;
        assert.equal(border.visible, true);
        assert.equal(border.reason, "");
        assert.deepEqual(border.subject, "win-a");
        assert.deepEqual(border.outsets, [3, 3, 3, 3]);
        assert.equal(border.width, 3);
        assert.equal(border.radius, 6);
        assert.equal(border.witness?.win, "win-a");
        assert.equal(border.witness?.foreground, "win-a");
        assert.equal(typeof parsed.presentation.rev, "string");
        const win = parsed.windows[0];
        assert.ok(win);
        assert.deepEqual(win.visibility, { shown: true, rev: "1", fallback: false });
        assert.equal(win.visibility_auth, "controlled");
        // Bootstrap discovery stays unbound with ready false.
        const boot = parseDiscoveryReply(raw("reply-bootstrap.json"));
        assert.ok(isCoreWorldReply(boot));
        assert.equal(boot.ready, false);
    });

    it("state authority: four targets including above", () => {
        const parsed = parseWorldReply(boundText(doc("reply-state-authority.json")));
        assert.ok(isCoreWorldReply(parsed));
        const state = parsed.windows[0]?.state ?? [];
        assert.deepEqual(state.map((s) => s.property), ["fullscreen", "maximized", "sticky", "above"]);
        assert.equal(state[3]?.value, true);
        assert.equal(state[0]?.cmdSeq, "1");
        assert.equal(state[1]?.auth, "hold");
        assert.equal(state[1]?.reason, "refused-target");
        assert.deepEqual(parsed.windows[0]?.visibility, { shown: true, rev: "1", fallback: false });
    });

    it("switch and diagnostic lanes", () => {
        const sw = parseWorldReply(boundText(doc("reply-switch-proven.json")));
        assert.ok(isCoreWorldReply(sw));
        assert.deepEqual(sw.switchSettled, [
            { out: "out-a", op: "view-a", outcome: "complete", failed: [], focus: "proven", fallback: false },
        ]);
        const dg = parseWorldReply(boundText(doc("reply-row-diagnostics.json")));
        assert.ok(isCoreWorldReply(dg));
        assert.equal(dg.diagnostics.length, 5);
        assert.deepEqual(dg.diagnostics.map((d) => d.row), ["screen", "window", "native", "attempt", "presentation"]);
        assert.deepEqual(dg.diagnostics.map((d) => d.kind),
            ["unreadable", "invalid-fact", "conflicting-fact", "unreadable", "invalid-fact"]);
        assert.equal(dg.diagnostics[4]?.id, null);
    });

    it("retired effects lane refuses; transfer command correlation", () => {
        // The retired one-shot effect wire refuses now: the effects lane
        // is required empty, and the retired closeFocus key refuses.
        // Frozen old-shape replies stay pinned as strict rejects.
        assert.equal(parseWorldReply(boundText(JSON.parse(frozenRaw("reply-effect-focus.json")))), null);
        assert.equal(parseWorldReply(boundText(JSON.parse(frozenRaw("reply-observe.json")))), null);
        const tr = parseWorldReply(boundText(doc("reply-transfer-window.json")));
        assert.ok(isCoreWorldReply(tr));
        assert.deepEqual(tr.transfers, [
            {
                op: "transfer-a", kind: "window", win: "win-a",
                out: "out-a", ws: "ws-a", follow: true, held: false, cmdSeq: "1", parent: null,
            },
        ]);
        const transferRow = (reply: Record<string, unknown>) => {
            const rows = reply["transfers"];
            assert.ok(Array.isArray(rows));
            const row: unknown = rows[0];
            assert.ok(typeof row === "object" && row !== null && "parent" in row);
            return row;
        };
        const withParent = clone("reply-transfer-view.json");
        transferRow(withParent).parent = "opaque-parent-9";
        const parsedParent = parseWorldReply(boundText(withParent));
        assert.ok(isCoreWorldReply(parsedParent));
        assert.equal(parsedParent.transfers[0]?.parent, "opaque-parent-9");
        const missingParent = clone("reply-transfer-view.json");
        Reflect.deleteProperty(transferRow(missingParent), "parent");
        assert.equal(parseWorldReply(boundText(missingParent)), null);
        const badParent = clone("reply-transfer-view.json");
        transferRow(badParent).parent = "";
        assert.equal(parseWorldReply(boundText(badParent)), null);
        const longParent = clone("reply-transfer-view.json");
        transferRow(longParent).parent = "p".repeat(129);
        assert.equal(parseWorldReply(boundText(longParent)), null);
    });

    it("requires explicit null detachedDestination and keys View duplicates by (op,out)", () => {
        const rowsOf = (reply: Record<string, unknown>): Array<Record<string, unknown>> => {
            const rows = reply["transfers"];
            assert.ok(Array.isArray(rows));
            return rows as Array<Record<string, unknown>>;
        };
        // The amended fixture carries the required explicit null and parses.
        assert.ok(isCoreWorldReply(parseWorldReply(boundText(clone("reply-transfer-view.json")))));
        const missing = clone("reply-transfer-view.json");
        Reflect.deleteProperty(rowsOf(missing)[0] as Record<string, unknown>, "detachedDestination");
        assert.equal(parseWorldReply(boundText(missing)), null, "missing detachedDestination refuses");
        // Non-null refuses regardless of shape: exact grant or arbitrary text.
        for (const value of [
            { surface: { kind: "detached", out: "out-a", surface: "native-a" }, member: "win-a" },
            "null",
            0,
            false,
        ]) {
            const bad = clone("reply-transfer-view.json");
            rowsOf(bad)[0]!["detachedDestination"] = value;
            assert.equal(parseWorldReply(boundText(bad)), null, `non-null ${JSON.stringify(value)} refuses`);
        }
        // Same (op,out) view pair and repeated non-view ops refuse.
        const samePair = clone("reply-transfer-view.json");
        rowsOf(samePair).push({ ...rowsOf(samePair)[0]! });
        assert.equal(parseWorldReply(boundText(samePair)), null);
        const sameWindow = clone("reply-transfer-window.json");
        rowsOf(sameWindow).push({ ...rowsOf(sameWindow)[0]! });
        assert.equal(parseWorldReply(boundText(sameWindow)), null);
        // A View shares one op only with another View on a distinct output.
        const distinctOut = clone("reply-transfer-view.json");
        rowsOf(distinctOut).push({ ...rowsOf(distinctOut)[0]!, out: "out-b" });
        const parsedDistinct = parseWorldReply(boundText(distinctOut));
        assert.ok(isCoreWorldReply(parsedDistinct), "distinct-out view pair accepts");
        assert.equal(parsedDistinct.transfers.length, 2);
        // Mixed view/window rows sharing one op refuse in either order.
        const windowFirst = clone("reply-transfer-window.json");
        rowsOf(windowFirst).push({
            ...rowsOf(clone("reply-transfer-view.json"))[0]!,
            op: rowsOf(windowFirst)[0]!.op,
        });
        assert.equal(parseWorldReply(boundText(windowFirst)), null);
        const viewFirst = clone("reply-transfer-view.json");
        rowsOf(viewFirst).push({
            ...rowsOf(clone("reply-transfer-window.json"))[0]!,
            op: rowsOf(viewFirst)[0]!.op,
        });
        assert.equal(parseWorldReply(boundText(viewFirst)), null);
    });

    it("pager detached lane refuses: KDE declares detachedFullscreenView false", () => {
        // The unsupported lane never parses silently on this adapter: any
        // screen-level `detached` key (nonempty, empty, or null) refuses
        // the whole reply through the exact screen-keys gate.
        const withDetached = (value: unknown) => {
            const bad = clone("reply-observe.json");
            const presentation = bad["presentation"] as Record<string, unknown>;
            const pager = presentation["pager"] as Array<Record<string, unknown>>;
            pager[0]!["detached"] = value;
            return bad;
        };
        const slot = { surface: { kind: "detached", out: "out-a", surface: "native-a" }, current: true };
        for (const value of [[slot], [], null, "detached"]) {
            assert.equal(parseWorldReply(boundText(withDetached(value))), null, `detached ${JSON.stringify(value)} refuses`);
        }
        // The untouched witness (no detached key) still parses.
        assert.ok(isCoreWorldReply(parseWorldReply(boundText(clone("reply-observe.json")))));
    });

    it("dragPreview and core reply lanes decode truthfully", () => {
        const drag = parseWorldReply(boundText(doc("reply-result-drag-left.json")));
        assert.ok(isCoreWorldReply(drag));
        assert.ok(drag.dragPreview !== null);
        assert.equal(drag.dragPreview.win, "win-a");
        assert.equal(drag.dragPreview.hover?.prior?.edge, "left");
        const float = parseWorldReply(boundText(doc("reply-result-float-placed.json")));
        assert.ok(isCoreWorldReply(float));
        assert.equal(float.dragPreview, null);
        const max = parseWorldReply(boundText(doc("reply-result-maximize.json")));
        assert.ok(isCoreWorldReply(max));
        assert.equal(max.dragPreview, null);
        const settled = parseWorldReply(boundText(doc("reply-gesture-committed.json")));
        assert.ok(isCoreWorldReply(settled));
        assert.deepEqual(settled.gestureSettled, { id: "1", committed: true });
        const hide = parseWorldReply(boundText(doc("reply-visibility-hide-staged.json")));
        assert.ok(isCoreWorldReply(hide));
        assert.equal(hide.windows[0]?.visibility?.shown, false);
    });

    it("refuses single-mutation violations", () => {
        const bind = (body: Record<string, unknown>): string => boundText(body);
        // Wrong contract version.
        assert.equal(parseWorldReply(bind({ ...clone("reply-observe.json"), v: 3 })), null);
        // Missing v4 lanes.
        const noSwitch = clone("reply-observe.json");
        delete noSwitch["switchSettled"];
        assert.equal(parseWorldReply(bind(noSwitch)), null);
        const noDiag = clone("reply-observe.json");
        delete noDiag["diagnostics"];
        assert.equal(parseWorldReply(bind(noDiag)), null);
        // Transfer row without retained command correlation.
        const noCmd = clone("reply-transfer-window.json");
        for (const t of noCmd["transfers"] as Array<Record<string, unknown>>) {
            delete t["cmdSeq"];
        }
        assert.equal(parseWorldReply(bind(noCmd)), null);
        // Retired 13-key window shape.
        const oldWin = clone("reply-observe.json");
        const keep = ["win", "out", "ws", "alloc", "frame", "frame_auth", "frame_hold",
            "member_auth", "member_hold", "frame_op", "clear_op", "floating", "float_origin"];
        oldWin["windows"] = (oldWin["windows"] as Array<Record<string, unknown>>).map((w) =>
            Object.fromEntries(keep.map((k) => [k, w[k]])));
        assert.equal(parseWorldReply(bind(oldWin)), null);
        // Retired absolute border shape.
        const oldBorder = clone("reply-observe.json");
        (oldBorder["presentation"] as Record<string, unknown>)["border"] =
            { visible: true, reason: "", inner: null, outer: null };
        // Presentation rev is required: drop it too for the pre-migration shape.
        delete (oldBorder["presentation"] as Record<string, unknown>)["rev"];
        assert.equal(parseWorldReply(bind(oldBorder)), null);
        // Unknown effect kind refuses through the empty-lane rule.
        const badCause = clone("reply-effect-focus.json");
        badCause["effects"] = [{ id: "fx-1", kind: "focus", target: "win-a" }];
        assert.equal(parseWorldReply(bind(badCause)), null);
        // Show never carries hide-fallback permission.
        const badVis = clone("reply-observe.json");
        const visWins = badVis["windows"] as Array<Record<string, unknown>>;
        const visWin = visWins[0];
        assert.ok(visWin);
        visWin["visibility"] = { shown: true, rev: "1", fallback: true };
        assert.equal(parseWorldReply(bind(badVis)), null);
        // Present-but-false trailing marker refuses.
        const badTrail = clone("reply-observe.json");
        const trailWs = badTrail["workspaces"] as Array<Record<string, unknown>>;
        const trailRow = trailWs[0];
        assert.ok(trailRow);
        trailRow["trailing"] = false;
        assert.equal(parseWorldReply(bind(badTrail)), null);
        // Duplicate window identity refuses.
        const dupWin = clone("reply-observe.json");
        (dupWin["windows"] as Array<unknown>).push((dupWin["windows"] as Array<unknown>)[0]);
        assert.equal(parseWorldReply(bind(dupWin)), null);
        // 17 outputs exceed the 16-output section cap.
        const manyOut = clone("reply-observe.json");
        manyOut["outputs"] = Array.from({ length: 17 }, (_, i) => ({
            out: `out-${i}`, view: "", mode: "tiled", hold: "",
        }));
        assert.equal(parseWorldReply(bind(manyOut)), null);
        // Non-canonical counter refuses.
        assert.equal(parseWorldReply(bind({ ...clone("reply-observe.json"), obs: "01" })), null);
        // Legacy core result lane refuses; missing dragPreview refuses.
        assert.equal(parseWorldReply(bind({ ...clone("reply-observe.json"), result: null })), null);
        const noDrag = clone("reply-observe.json");
        delete noDrag["dragPreview"];
        assert.equal(parseWorldReply(bind(noDrag)), null);
        const noDragBoot = JSON.parse(raw("reply-bootstrap.json")) as Record<string, unknown>;
        delete noDragBoot["dragPreview"];
        assert.equal(parseDiscoveryReply(JSON.stringify(noDragBoot)), null);
        // Malformed or counter-overflow dragPreview shapes refuse.
        const badDragOp = clone("reply-result-drag-left.json");
        (badDragOp["dragPreview"] as Record<string, unknown>)["op"] = "drag-preview";
        assert.equal(parseWorldReply(bind(badDragOp)), null);
        const badDragId = clone("reply-result-drag-left.json");
        (badDragId["dragPreview"] as Record<string, unknown>)["id"] = "18446744073709551616";
        assert.equal(parseWorldReply(bind(badDragId)), null);
        const badDragRev = clone("reply-result-drag-left.json");
        (badDragRev["dragPreview"] as Record<string, unknown>)["rev"] = "07";
        assert.equal(parseWorldReply(bind(badDragRev)), null);
        // Oversize wire (trailing-space padding past 4MiB) refuses.
        const oversizeBound = boundText(doc("reply-observe.json")) + " ".repeat(4 * 1024 * 1024);
        assert.equal(parseWorldReply(oversizeBound), null);
        assert.equal(parseDiscoveryReply(raw("reply-bootstrap.json") + " ".repeat(4 * 1024 * 1024)), null);
        // Missing required nullable focusRequest refuses; the retired
        // closeFocus shape stays pinned above as a strict reject.
        const noFocus = clone("reply-observe.json");
        delete noFocus["focusRequest"];
        assert.equal(parseWorldReply(bind(noFocus)), null);
        const noFocusBoot = JSON.parse(raw("reply-bootstrap.json")) as Record<string, unknown>;
        delete noFocusBoot["focusRequest"];
        assert.equal(parseDiscoveryReply(JSON.stringify(noFocusBoot)), null);
        // Amended active violation fixtures refuse exactly.
        assert.equal(parseWorldReply(boundText(doc("invalid-close-focus-unknown-cause.json"))), null);
        assert.equal(parseWorldReply(boundText(doc("invalid-close-focus-missing-lane.json"))), null);
        // Malformed focusRequest rows refuse: unknown cause, bad rev,
        // extra key, and cross-field cmdSeq/afterShown violations, on the
        // amended positive-close pending reply.
        const mutatedPending = (): Record<string, unknown> => clone("reply-close-focus-pending.json");
        const badFocusCause = mutatedPending();
        (badFocusCause["focusRequest"] as Record<string, unknown>)["cause"] = "explicit-command";
        assert.equal(parseWorldReply(bind(badFocusCause)), null);
        const badFocusRev = mutatedPending();
        (badFocusRev["focusRequest"] as Record<string, unknown>)["rev"] = "07";
        assert.equal(parseWorldReply(bind(badFocusRev)), null);
        const badFocusKeys = mutatedPending();
        (badFocusKeys["focusRequest"] as Record<string, unknown>)["extra"] = 1;
        assert.equal(parseWorldReply(bind(badFocusKeys)), null);
        const badFocusSeq = mutatedPending();
        (badFocusSeq["focusRequest"] as Record<string, unknown>)["cmdSeq"] = "5";
        assert.equal(parseWorldReply(bind(badFocusSeq)), null);
        // Tagged shape: window requires target, clear forbids it, other kinds refuse.
        const windowNoTarget = mutatedPending();
        delete (windowNoTarget["focusRequest"] as Record<string, unknown>)["target"];
        assert.equal(parseWorldReply(bind(windowNoTarget)), null, "window without target refuses");
        const clearWithTarget = mutatedPending();
        (clearWithTarget["focusRequest"] as Record<string, unknown>)["kind"] = "clear";
        assert.equal(parseWorldReply(bind(clearWithTarget)), null, "clear with target refuses");
        const clearOk = mutatedPending();
        const clearRow = clearOk["focusRequest"] as Record<string, unknown>;
        clearRow["kind"] = "clear";
        delete clearRow["target"];
        assert.ok(parseWorldReply(bind(clearOk)) !== null, "well-formed clear parses");
        const unknownKind = mutatedPending();
        (unknownKind["focusRequest"] as Record<string, unknown>)["kind"] = "slot-machine";
        assert.equal(parseWorldReply(bind(unknownKind)), null, "unknown kind refuses");
    });

    it("decodes the required nullable focusRequest lane", () => {
        // Amended active replies carry the current wire: the pending
        // positive-close reply plus the focused explicit selection reply.
        const pending = parseWorldReply(boundText(doc("reply-close-focus-pending.json")));
        assert.ok(isCoreWorldReply(pending));
        assert.deepEqual(pending.focusRequest, {
            kind: "window", id: "close-focus-42", target: "C", rev: "42",
            cause: "positive-close", out: "L", ws: "W1",
            cmdSeq: null, afterShown: null,
        });
        const explicit = parseWorldReply(boundText(doc("reply-effect-focus.json")));
        assert.ok(isCoreWorldReply(explicit));
        assert.equal(explicit.focusRequest?.cause, "explicit-command");
        assert.ok(explicit.focusRequest?.afterShown !== null, "explicit selection carries frozen afterShown");
        assert.deepEqual(explicit.focusRequest?.afterShown?.members, [
            { win: "win-a", out: "out-a", ws: "ws-a" },
        ]);
        // The retired member `frame` key refuses on the closed decoder.
        const retiredFrame = doc("reply-effect-focus.json");
        const retiredMembers = (retiredFrame["focusRequest"] as Record<string, unknown>)["afterShown"] as Record<string, unknown>;
        ((retiredMembers["members"] as Array<Record<string, unknown>>)[0] as Record<string, unknown>)["frame"] = [8, 8, 800, 600];
        assert.equal(parseWorldReply(boundText(retiredFrame)), null, "member frame key refuses");
        const idle = parseWorldReply(boundText(doc("reply-observe.json")));
        assert.ok(isCoreWorldReply(idle));
        assert.equal(idle.focusRequest, null);
        const boot = parseDiscoveryReply(raw("reply-bootstrap.json"));
        assert.ok(isCoreWorldReply(boot));
        assert.equal(boot.focusRequest, null);
    });

    it("broker correlation: dragPreview and gestureAssoc", () => {
        // Core dragPreview rides through bound replies untouched.
        const parsed = parseWorldReply(boundText(doc("reply-result-drag-left.json")));
        assert.ok(isCoreWorldReply(parsed));
        assert.ok(parsed.dragPreview !== null);
        // Broker-owned actuator association round-trips verbatim.
        const assoc = { instance: "inst-a", serial: "1", coreId: "1" };
        const withAssoc = JSON.stringify({ ...clone("reply-observe.json"), source: "src-a", nativeInvalid: "1", clock: "2", gestureAssoc: assoc, gestureSettledAssoc: null });
        const assocParsed = parseWorldReply(withAssoc);
        assert.ok(isCoreWorldReply(assocParsed));
        assert.deepEqual(assocParsed.gestureAssoc, assoc);
    });

    it("accepts closed half-open endpoint bounds and rejects off-edge rectangles", () => {
        const warpRequest = (point: [number, number]): Record<string, unknown> => ({
            id: "warp-a", target: "win-a", rev: "7", out: "out-a", ws: "ws-a",
            point, pointerBaseline: "3",
        });
        const withFrame = (
            frame: [number, number, number, number],
            request: Record<string, unknown> | null = null,
        ): string => {
            const docObj = clone("reply-observe.json");
            const wins = docObj["windows"] as Array<Record<string, unknown>>;
            const first = wins[0];
            assert.ok(first !== undefined);
            first["frame"] = frame;
            first["alloc"] = frame;
            docObj["warpRequest"] = request;
            return boundText(docObj);
        };
        const maxPoint: [number, number] = [32768, -32768];
        const positive = parseWorldReply(withFrame([16392, 8, 784, 584], warpRequest(maxPoint)));
        assert.ok(isCoreWorldReply(positive));
        assert.deepEqual(positive.windows[0]?.frame, [16392, 8, 784, 584]);
        assert.deepEqual(positive.warpRequest, {
            id: "warp-a", target: "win-a", rev: "7", out: "out-a", ws: "ws-a",
            point: maxPoint, pointerBaseline: "3",
        });

        const minEdge = parseWorldReply(withFrame([-32768, -32768, 16384, 16384], warpRequest([-32768, 32768])));
        assert.ok(isCoreWorldReply(minEdge));
        const maxEdge = parseWorldReply(withFrame([16384, 16384, 16384, 16384]));
        assert.ok(isCoreWorldReply(maxEdge));

        assert.equal(parseWorldReply(withFrame([32768, 0, 1, 1])), null);
        assert.equal(parseWorldReply(withFrame([-32769, 0, 1, 1])), null);
        assert.equal(parseWorldReply(withFrame([16385, 0, 16384, 1])), null);
        assert.equal(parseWorldReply(withFrame([0, 0, 16385, 1])), null);
        assert.equal(parseWorldReply(withFrame([0, 0, 100, 100], warpRequest([32769, 0]))), null);
    });

    it("PW-OUT-03: retired effects key refuses on core/bootstrap, bound, and roster replies", () => {
        const bootClean = clone("reply-bootstrap.json");
        Reflect.deleteProperty(bootClean, "effects");
        assert.ok(isCoreWorldReply(parseDiscoveryReply(JSON.stringify(bootClean))));
        assert.equal(parseDiscoveryReply(JSON.stringify({ ...bootClean, effects: [] })), null);

        const boundClean = clone("reply-observe.json");
        Reflect.deleteProperty(boundClean, "effects");
        assert.ok(isCoreWorldReply(parseWorldReply(boundText(boundClean))));
        assert.equal(parseWorldReply(boundText({ ...boundClean, effects: [] })), null);

        const rosterClean = {
            ...boundClean,
            rosterPlan: {
                op: "rp-1",
                gen: boundClean["gen"],
                rev: boundClean["rev"],
                obs: boundClean["obs"],
                baseline: { epoch: "1", order: [], projections: [] },
                currents: [],
                occupants: [],
                projections: [],
                slots: [],
                members: [],
                views: [],
                removals: [],
                focus: null,
            },
        };
        assert.ok(isCoreWorldReply(parseWorldReply(boundText(rosterClean))));
        assert.equal(parseWorldReply(boundText({ ...rosterClean, effects: [] })), null);
    });
});
