import { isCanonicalU64, isCorrelationId, isGenerationId } from "./seq";
import {
    MAX_REPLY_OUTPUTS, MAX_REPLY_WINDOWS, MAX_ROSTER_NATIVE, MAX_ROSTER_STEPS, hasExactKeys, reqOpaqueId,
} from "./parse-util";
import { parseFocusRequestRow } from "./parse-presentation";
import { encodeV4String } from "./encode";
import type {
    WorldRosterFeedback, WorldRosterHome, WorldRosterPlan, WorldRosterProjection,
    WorldRosterReadback, WorldRosterSlot, WorldRosterStepFeedback,
} from "./types";

function rosterObject(value: unknown, keys: readonly string[]): Record<string, unknown> {
    if (value === null || typeof value !== "object" || Array.isArray(value) ||
        !hasExactKeys(value as Record<string, unknown>, keys)) {
        throw new Error("roster-keys");
    }
    return value as Record<string, unknown>;
}

function rosterArray<T>(value: unknown, max: number, parse: (row: unknown) => T, key: (row: T) => string): T[] {
    if (!Array.isArray(value) || value.length > max) {
        throw new Error("roster-count");
    }
    const seen = new Set<string>();
    const rows: T[] = [];
    for (const row of value as unknown[]) {
        const parsed = parse(row);
        const id = key(parsed);
        if (seen.has(id)) throw new Error("roster-duplicate");
        seen.add(id);
        rows.push(parsed);
    }
    return rows;
}

function rosterIds(value: unknown, max: number): string[] {
    return rosterArray(value, max, reqOpaqueId, (id) => id);
}

function rosterU64(value: unknown): string {
    if (!isCanonicalU64(value)) throw new Error("roster-counter");
    return value;
}

function rosterCorrelation(value: unknown): string {
    if (!isCorrelationId(value)) throw new Error("roster-correlation");
    return value;
}

function rosterGeneration(value: unknown): string {
    if (!isGenerationId(value)) throw new Error("roster-generation");
    return value;
}

function parseRosterSlot(value: unknown): WorldRosterSlot {
    if ((value as { kind?: unknown } | null)?.kind === "existing") {
        const r = rosterObject(value, ["kind", "native"]);
        return { kind: "existing", native: reqOpaqueId(r["native"]) };
    }
    const r = rosterObject(value, ["kind", "step"]);
    if (r["kind"] !== "append") throw new Error("roster-slot");
    return { kind: "append", step: rosterCorrelation(r["step"]) };
}

function parseRosterHome(value: unknown): WorldRosterHome {
    const r = rosterObject(value, ["out", "native"]);
    return { out: reqOpaqueId(r["out"]), native: reqOpaqueId(r["native"]) };
}

function parseRosterProjections(value: unknown, maxRows: number): WorldRosterProjection[] {
    return rosterArray(value, MAX_REPLY_OUTPUTS, (row) => {
        const r = rosterObject(row, ["out", "rows"]);
        return { out: reqOpaqueId(r["out"]), rows: rosterIds(r["rows"], maxRows) };
    }, (row) => row.out);
}

function parseRosterPlan(value: unknown): WorldRosterPlan {
    const r = rosterObject(value, ["op", "gen", "rev", "obs", "baseline", "currents", "occupants",
        "projections", "slots", "members", "views", "removals", "focus"]);
    const b = rosterObject(r["baseline"], ["epoch", "order", "projections"]);
    const order = rosterIds(b["order"], MAX_ROSTER_NATIVE);
    const baseline = { epoch: rosterU64(b["epoch"]), order, projections: parseRosterProjections(b["projections"], order.length) };
    const currents = rosterArray(r["currents"], MAX_REPLY_OUTPUTS, parseRosterHome, (row) => row.out);
    const occupied = new Set<string>();
    const occupants = rosterArray(r["occupants"], MAX_ROSTER_NATIVE, (row) => {
        const o = rosterObject(row, ["native", "windows"]);
        const native = reqOpaqueId(o["native"]);
        if (!order.includes(native)) throw new Error("roster-occupant-slot");
        const entries = rosterArray(o["windows"], MAX_REPLY_WINDOWS - occupied.size, (entry) => {
            const w = rosterObject(entry, ["win", "out"]);
            const win = reqOpaqueId(w["win"]);
            if (occupied.has(win)) throw new Error("roster-duplicate-occupant");
            occupied.add(win);
            return { win, out: reqOpaqueId(w["out"]) };
        }, (entry) => entry.win);
        return { native, windows: entries };
    }, (row) => row.native);
    const slots = rosterArray(r["slots"], MAX_ROSTER_NATIVE, parseRosterSlot,
        (slot) => slot.kind === "existing" ? `n:${slot.native}` : `s:${slot.step}`);
    const projections = parseRosterProjections(r["projections"], slots.length);
    const members = rosterArray(r["members"], MAX_REPLY_WINDOWS, (row) => {
        const m = rosterObject(row, ["step", "win", "before", "out", "target", "deps"]);
        return {
            step: rosterCorrelation(m["step"]), win: reqOpaqueId(m["win"]), before: parseRosterHome(m["before"]),
            out: reqOpaqueId(m["out"]), target: parseRosterSlot(m["target"]), deps: rosterIds(m["deps"], MAX_ROSTER_STEPS),
        };
    }, (row) => row.win);
    const views = rosterArray(r["views"], MAX_REPLY_OUTPUTS, (row) => {
        const v = rosterObject(row, ["step", "out", "before", "target", "deps"]);
        return {
            step: rosterCorrelation(v["step"]), out: reqOpaqueId(v["out"]), before: reqOpaqueId(v["before"]),
            target: parseRosterSlot(v["target"]), deps: rosterIds(v["deps"], MAX_ROSTER_STEPS),
        };
    }, (row) => row.out);
    const removals = rosterArray(r["removals"], MAX_ROSTER_NATIVE, (row) => {
        const d = rosterObject(row, ["step", "native", "deps"]);
        return { step: rosterCorrelation(d["step"]), native: reqOpaqueId(d["native"]), deps: rosterIds(d["deps"], MAX_ROSTER_STEPS) };
    }, (row) => row.native);
    const steps = new Set<string>();
    const addStep = (step: string, deps: readonly string[]): void => {
        if (steps.has(step) || !deps.every((dep) => steps.has(dep))) throw new Error("roster-step-order");
        steps.add(step);
    };
    const retained = new Set<string>();
    const append = new Set<string>();
    let previous = -1;
    for (const slot of slots) {
        if (slot.kind === "append") {
            addStep(slot.step, []);
            append.add(slot.step);
        } else {
            const index = order.indexOf(slot.native);
            if (append.size > 0 || index <= previous) throw new Error("roster-slot-order");
            previous = index;
            retained.add(slot.native);
        }
    }
    const currentByOutput = new Map(currents.map((row) => [row.out, row.native]));
    if (currents.some((row) => !order.includes(row.native))) throw new Error("roster-current");
    const addTarget = (step: string, deps: readonly string[], target: WorldRosterSlot): void => {
        const allowed = target.kind === "existing" ? retained.has(target.native) :
            append.has(target.step) && deps.includes(target.step);
        if (!allowed) throw new Error("roster-target");
        addStep(step, deps);
    };
    for (const row of members) {
        if (!order.includes(row.before.native) ||
            (row.out === row.before.out && row.target.kind === "existing" && row.target.native === row.before.native)) {
            throw new Error("roster-member-preimage");
        }
        addTarget(row.step, row.deps, row.target);
    }
    for (const row of views) {
        if (currentByOutput.get(row.out) !== row.before || (row.target.kind === "existing" && row.target.native === row.before)) {
            throw new Error("roster-view-preimage");
        }
        addTarget(row.step, row.deps, row.target);
    }
    for (const row of removals) {
        if (!order.includes(row.native) || retained.has(row.native)) throw new Error("roster-removal");
        addStep(row.step, row.deps);
    }
    if (retained.size + removals.length !== order.length) throw new Error("roster-partition");
    return {
        op: rosterCorrelation(r["op"]), gen: rosterGeneration(r["gen"]), rev: rosterU64(r["rev"]), obs: rosterU64(r["obs"]),
        baseline, currents, occupants, projections, slots, members, views, removals, focus: parseFocusRequestRow(r["focus"]),
    };
}

function encodeRosterReadback(value: WorldRosterReadback | null): string {
    if (value === null) return "null";
    const esc = encodeV4String;
    switch (value.kind) {
        case "order": {
            const r = rosterObject(value, ["kind", "order"]);
            return `{"kind":"order","order":[${rosterIds(r["order"], MAX_ROSTER_NATIVE).map(esc).join(",")}]}`;
        }
        case "home": {
            const r = rosterObject(value, ["kind", "out", "native"]);
            return `{"kind":"home","out":${esc(reqOpaqueId(r["out"]))},"native":${esc(reqOpaqueId(r["native"]))}}`;
        }
        case "current": {
            const r = rosterObject(value, ["kind", "native"]);
            return `{"kind":"current","native":${esc(reqOpaqueId(r["native"]))}}`;
        }
        default: throw new Error("roster-readback");
    }
}

export function worldRosterAppendedNative(before: readonly string[], after: readonly string[]): string | null {
    const native = after[before.length];
    return native !== undefined && after.length === before.length + 1 && !before.includes(native) &&
        before.every((id, index) => after[index] === id) ? native : null;
}

function isWorldRosterRemoval(before: readonly string[], after: readonly string[]): boolean {
    if (after.length === 0 || before.length !== after.length + 1) return false;
    let i = 0;
    for (const native of before) if (after[i] === native) i++;
    return i === after.length;
}

export function encodeV4RosterFeedback(value: WorldRosterFeedback): string | null {
    try {
        const esc = encodeV4String;
        const f = rosterObject(value, ["op", "gen", "rev", "steps"]);
        const steps = rosterArray(f["steps"], MAX_ROSTER_STEPS, (row) => {
            const r = rosterObject(row, ["step", "status", "before", "after"]);
            const { before, after, status } = r as unknown as WorldRosterStepFeedback;
            const pre = encodeRosterReadback(before);
            const post = encodeRosterReadback(after);
            if (status === "appended") {
                if (before?.kind !== "order" || after?.kind !== "order" ||
                    worldRosterAppendedNative(before.order, after.order) === null) throw new Error("roster-append");
            } else if (status === "applied") {
                const changed = (before?.kind === "order" && after?.kind === "order" &&
                    isWorldRosterRemoval(before.order, after.order)) ||
                    (before?.kind === "home" && after?.kind === "home" &&
                        (before.out !== after.out || before.native !== after.native)) ||
                    (before?.kind === "current" && after?.kind === "current" && before.native !== after.native);
                if (!changed) throw new Error("roster-transition");
            } else if (status !== "refused" || (before !== null && after !== null && before.kind !== after.kind)) {
                throw new Error("roster-status");
            }
            const step = rosterCorrelation(r["step"]);
            return { step, bytes: `{"step":${esc(step)},"status":${esc(status)},"before":${pre},"after":${post}}` };
        }, (row) => row.step);
        return `{"op":${esc(rosterCorrelation(f["op"]))},"gen":${esc(rosterGeneration(f["gen"]))},` +
            `"rev":${esc(rosterU64(f["rev"]))},"steps":[${steps.map((row) => row.bytes).join(",")}]}`;
    } catch (_error) {
        return null;
    }
}


export { parseRosterPlan };
