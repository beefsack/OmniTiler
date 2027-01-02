import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

type MenuWorkspace = {
  id: string;
  ordinal: number;
  active: boolean;
  spare: boolean;
  selectable: boolean;
  occupancyUnknown: boolean;
};

type MenuOutput = {
  key: string;
  origin: [number, number] | null;
  primary: boolean;
  workspaces: MenuWorkspace[];
};

type Menu = {
  generation: string;
  revision: string;
  outputs: MenuOutput[];
};

type Snapshot = {
  generation: string;
  revision: number;
  enabled: boolean;
  currentOutput: string;
  currentScope: string;
  tiled: boolean;
  defaultTiled: boolean;
  menu: Menu | null;
};

type Route = {
  service: string;
  object: string;
  interface: string;
  method: string;
};

type ExpectedState = {
  owner: boolean;
  snapshot: Snapshot | null;
  refreshedAt: number | null;
  current: boolean;
};

type Event = {
  op: "publish" | "owner-acquired" | "owner-lost" | "restart" | "advance" | "transport-failure";
  args?: unknown[];
  ms?: number;
  expected: ExpectedState;
};

type Fixture = {
  contract: {
    service: string;
    object: string;
    interface: string;
    method: string;
    signature: string;
    schema: number;
    generationPattern: string;
  };
  routes: { accepted: Route; rejected: Route[] };
  scenarios: { name: string; events: Event[] }[];
};

type State = {
  owner: boolean;
  generation: string | null;
  revision: number | null;
  orderingConflicted: boolean;
  snapshot: Snapshot | null;
  refreshedAt: number | null;
  retiredGenerations: string[];
  quarantinedGenerations: string[];
};

const MAX_GENERATION_HISTORY = 256;
const MAX_SCOPE_LEN = 256;
const MAX_MENU_OUTPUTS = 16;
const MAX_MENU_WORKSPACES = 256;
const MAX_MENU_ID_LEN = 128;
const MENU_COORDINATE_BOUND = 32768;
const MENU_GENERATION_PATTERN = /^[a-z0-9-]{1,64}$/;

function isOpaqueMenuId(value: unknown): value is string {
  return typeof value === "string" && value.length >= 1 && value.length <= MAX_MENU_ID_LEN &&
    /^[A-Za-z0-9._-]+$/.test(value);
}

function isCanonicalU64(value: unknown): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > 20) {
    return false;
  }
  if (value === "0") {
    return true;
  }
  if (!/^[1-9][0-9]*$/.test(value)) {
    return false;
  }
  return !(value.length === 20 && value > "18446744073709551615");
}

function hasExactKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  const actual = Object.keys(value);
  return actual.length === keys.length && keys.every((key) => key in value);
}

// Strict v3 menu payload: the 8th argument is one string holding strict
// JSON `null` (no current rendered world) or one menu object with exact
// keys at every level. Generation is the broker generation token,
// revision the canonical-u64 presentation revision as a string.
function decodeMenu(raw: unknown): Menu | null | undefined {
  if (typeof raw !== "string") {
    return undefined;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return undefined;
  }
  if (parsed === null) {
    return null;
  }
  if (typeof parsed !== "object" || Array.isArray(parsed)) {
    return undefined;
  }
  const menu = parsed as Record<string, unknown>;
  if (!hasExactKeys(menu, ["generation", "revision", "outputs"]) ||
      typeof menu["generation"] !== "string" || !MENU_GENERATION_PATTERN.test(menu["generation"]) ||
      !isCanonicalU64(menu["revision"]) ||
      !Array.isArray(menu["outputs"]) || menu["outputs"].length > MAX_MENU_OUTPUTS) {
    return undefined;
  }
  const outputs: MenuOutput[] = [];
  const seenKeys = new Set<string>();
  for (const rawOut of menu["outputs"] as unknown[]) {
    if (typeof rawOut !== "object" || rawOut === null || Array.isArray(rawOut)) {
      return undefined;
    }
    const out = rawOut as Record<string, unknown>;
    if (!hasExactKeys(out, ["key", "origin", "primary", "workspaces"]) ||
        !isOpaqueMenuId(out["key"]) || seenKeys.has(out["key"] as string) || typeof out["primary"] !== "boolean" ||
        !Array.isArray(out["workspaces"]) || out["workspaces"].length > MAX_MENU_WORKSPACES) {
      return undefined;
    }
    seenKeys.add(out["key"] as string);
    const rawOrigin = out["origin"];
    let origin: [number, number] | null;
    if (rawOrigin === null) {
      origin = null;
    } else if (
      Array.isArray(rawOrigin) && rawOrigin.length === 2 &&
      rawOrigin.every((n) => typeof n === "number" && Number.isInteger(n) && Math.abs(n) <= MENU_COORDINATE_BOUND)
    ) {
      origin = [rawOrigin[0] as number, rawOrigin[1] as number];
    } else {
      return undefined;
    }
    const workspaces: MenuWorkspace[] = [];
    const seenIds = new Set<string>();
    const seenOrdinals = new Set<number>();
    let activeCount = 0;
    for (const rawWs of out["workspaces"] as unknown[]) {
      if (typeof rawWs !== "object" || rawWs === null || Array.isArray(rawWs)) {
        return undefined;
      }
      const ws = rawWs as Record<string, unknown>;
      if (!hasExactKeys(ws, ["id", "ordinal", "active", "spare", "selectable", "occupancyUnknown"]) ||
          !isOpaqueMenuId(ws["id"]) || seenIds.has(ws["id"] as string) ||
          typeof ws["ordinal"] !== "number" || !Number.isInteger(ws["ordinal"]) ||
          ws["ordinal"] < 1 || ws["ordinal"] > 4294967295 || seenOrdinals.has(ws["ordinal"] as number) ||
          typeof ws["active"] !== "boolean" || typeof ws["spare"] !== "boolean" ||
          typeof ws["selectable"] !== "boolean" || typeof ws["occupancyUnknown"] !== "boolean") {
        return undefined;
      }
      seenIds.add(ws["id"] as string);
      seenOrdinals.add(ws["ordinal"] as number);
      if (ws["active"] === true) {
        activeCount += 1;
        if (activeCount > 1) {
          return undefined;
        }
      }
      workspaces.push({
        id: ws["id"] as string,
        ordinal: ws["ordinal"] as number,
        active: ws["active"] as boolean,
        spare: ws["spare"] as boolean,
        selectable: ws["selectable"] as boolean,
        occupancyUnknown: ws["occupancyUnknown"] as boolean,
      });
    }
    outputs.push({ key: out["key"] as string, origin, primary: out["primary"] as boolean, workspaces });
  }
  return { generation: menu["generation"] as string, revision: menu["revision"] as string, outputs };
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) {
    return `[${value.map(canonical).join(",")}]`;
  }
  if (typeof value === "object" && value !== null) {
    const entries = Object.entries(value as Record<string, unknown>).sort(([a], [b]) => a < b ? -1 : 1);
    return `{${entries.map(([key, entry]) => `${JSON.stringify(key)}:${canonical(entry)}`).join(",")}}`;
  }
  return JSON.stringify(value) ?? "null";
}

const fixturePath = process.env.TRAY_BRIDGE_FIXTURE;
assert.ok(fixturePath, "TRAY_BRIDGE_FIXTURE must point to the tray bridge fixture");
const fixture = JSON.parse(readFileSync(fixturePath, "utf8")) as Fixture;

function routeMatches(actual: Route, expected: Route): boolean {
  return actual.service === expected.service &&
    actual.object === expected.object &&
    actual.interface === expected.interface &&
    actual.method === expected.method;
}

function decodeCall(route: Route, args: unknown[], contract: Fixture["contract"]): Snapshot | null {
  if (!routeMatches(route, {
    service: contract.service,
    object: contract.object,
    interface: contract.interface,
    method: contract.method,
  }) || args.length !== 9) {
    return null;
  }

  const [schema, generation, revision, enabled, currentOutput, currentScope, tiled, defaultTiled, menuRaw] = args;
  const menu = decodeMenu(menuRaw);
  if (schema !== contract.schema ||
      typeof generation !== "string" ||
      !new RegExp(contract.generationPattern).test(generation) ||
      typeof revision !== "number" ||
      !Number.isInteger(revision) ||
      revision < -2147483648 ||
      revision > 2147483647 ||
      typeof enabled !== "boolean" ||
      typeof currentOutput !== "string" ||
      currentOutput.length > MAX_SCOPE_LEN ||
      typeof currentScope !== "string" ||
      currentScope.length > MAX_SCOPE_LEN ||
      typeof tiled !== "boolean" ||
      typeof defaultTiled !== "boolean" ||
      menu === undefined) {
    return null;
  }

  return { generation, revision, enabled, currentOutput, currentScope, tiled, defaultTiled, menu };
}

function snapshotsEqual(left: Snapshot, right: Snapshot): boolean {
  return left.generation === right.generation &&
    left.revision === right.revision &&
    left.enabled === right.enabled &&
    left.currentOutput === right.currentOutput &&
    left.currentScope === right.currentScope &&
    left.tiled === right.tiled &&
    left.defaultTiled === right.defaultTiled &&
    canonical(left.menu) === canonical(right.menu);
}

function emptyState(): State {
  return { owner: false, generation: null, revision: null, orderingConflicted: false, snapshot: null, refreshedAt: null, retiredGenerations: [], quarantinedGenerations: [] };
}

function rememberGeneration(history: string[], generation: string): void {
  if (history.includes(generation)) {
    return;
  }
  history.push(generation);
  while (history.length > MAX_GENERATION_HISTORY) {
    history.shift();
  }
}

function isCurrent(state: State): boolean {
  // Lifetime freshness: current while the owner epoch and snapshot stand;
  // elapsed time alone never expires a healthy idle snapshot.
  return state.owner && state.snapshot !== null && state.refreshedAt !== null;
}

function applyPublish(state: State, route: Route, args: unknown[], now: number, contract: Fixture["contract"]): void {
  const snapshot = decodeCall(route, args, contract);
  if (!state.owner || snapshot === null) {
    return;
  }

  const accepted = state.generation === null ||
    snapshot.generation === state.generation && state.revision !== null &&
      (state.orderingConflicted ? snapshot.revision > state.revision :
        snapshot.revision > state.revision ||
        snapshot.revision === state.revision && state.snapshot !== null &&
          snapshotsEqual(state.snapshot, snapshot)) ||
    state.generation !== null && snapshot.generation !== state.generation && snapshot.revision === 0 &&
      !state.retiredGenerations.includes(snapshot.generation) &&
      !state.quarantinedGenerations.includes(snapshot.generation);
  if (accepted) {
    if (state.generation !== null && state.generation !== snapshot.generation) {
      rememberGeneration(state.retiredGenerations, state.generation);
    }
    state.generation = snapshot.generation;
    state.revision = snapshot.revision;
    state.orderingConflicted = false;
    state.snapshot = snapshot;
    state.refreshedAt = now;
    return;
  }

  // A stale publication must not revoke a newer trusted snapshot.
  if (state.generation === snapshot.generation &&
      state.revision !== null && snapshot.revision < state.revision) {
    return;
  }
  if (!state.retiredGenerations.includes(snapshot.generation) &&
      !state.quarantinedGenerations.includes(snapshot.generation)) {
    state.snapshot = null;
    state.refreshedAt = null;
    if (state.generation === snapshot.generation) {
      state.revision = state.revision === null ? snapshot.revision : Math.max(state.revision, snapshot.revision);
    } else {
      rememberGeneration(state.quarantinedGenerations, snapshot.generation);
    }
    state.orderingConflicted = true;
  }
}

function assertState(state: State, expected: ExpectedState): void {
  assert.equal(state.owner, expected.owner);
  assert.deepEqual(state.snapshot, expected.snapshot);
  assert.equal(state.refreshedAt, expected.refreshedAt);
  assert.equal(isCurrent(state), expected.current);
}

const MENU_JSON = "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":[0,0],\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":1,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false}]}]}";

test("tray bridge fixture defines one method and rejects other routes", () => {
  assert.deepEqual(fixture.contract, {
    service: "com.omnitiler.Tray",
    object: "/com/omnitiler/Tray",
    interface: "com.omnitiler.Tray1",
    method: "PublishSnapshot",
    signature: "isibssbbs",
    schema: 4,
     generationPattern: "^[a-z0-9-]{1,32}$(?![\\s\\S])",
  });
  assert.equal(fixture.routes.rejected.length, 4);

  const validArgs: unknown[] = [4, "alpha", 1, true, "", "", true, true, "null"];
  for (const route of fixture.routes.rejected) {
    assert.equal(decodeCall(route, validArgs, fixture.contract), null);
  }
  assert.deepEqual(decodeCall(fixture.routes.accepted, validArgs, fixture.contract), {
    generation: "alpha",
    revision: 1,
    enabled: true,
    currentOutput: "",
    currentScope: "",
    tiled: true,
    defaultTiled: true,
    menu: null,
  });

  // Schema4 wire shape: 9 args (isibssbbs). Old schema1/schema2/schema3
  // payloads are refused with no compatibility path.
  assert.equal(decodeCall(fixture.routes.accepted, [1, "alpha", 1, true], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [2, "alpha", 1, true, "", true, true], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [2, "alpha", 1, true, "", true, true, "null"], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [3, "alpha", 1, true, "", true, true, "null"], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", true, true], fixture.contract), null);

  // Workspace payload: scope is a bounded string, tiled/default are booleans.
  assert.deepEqual(decodeCall(fixture.routes.accepted, [4, "alpha", 0, true, "", "ws-1", false, true, MENU_JSON], fixture.contract), {
    generation: "alpha",
    revision: 0,
    enabled: true,
    currentOutput: "",
    currentScope: "ws-1",
    tiled: false,
    defaultTiled: true,
    menu: {
      generation: "gen-1",
      revision: "7",
      outputs: [{
        key: "out-a",
        origin: [0, 0],
        primary: false,
        workspaces: [{ id: "wl-1", ordinal: 1, active: true, spare: false, selectable: true, occupancyUnknown: false }],
      }],
    },
  });
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "x".repeat(257), true, true, "null"], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", "true", true, "null"], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", true, "true", "null"], fixture.contract), null);
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 2147483648, true, "", "", true, true, "null"], fixture.contract), null);

  // Menu payload: one strict JSON string, exact keys, typed fields.
  for (const menuRaw of [
    42,
    "",
    "{}",
    "[]",
    "{\"generation\":\"gen-1\",\"revision\":7,\"outputs\":[]}",
    "{\"generation\":\"GEN 1\",\"revision\":\"7\",\"outputs\":[]}",
    "{\"generation\":\"gen-1\",\"revision\":\"07\",\"outputs\":[]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[],\"extra\":true}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":[0],\"primary\":false,\"workspaces\":[]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":\"false\",\"workspaces\":[]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":0,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false}]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":1,\"active\":true,\"spare\":false,\"selectable\":true}]}]}",
    // Rust roster fence: per-output ids and ordinals are unique, at most
    // one active row per output, output keys are unique.
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":1,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false},{\"id\":\"wl-1\",\"ordinal\":2,\"active\":false,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false}]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":1,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false},{\"id\":\"wl-2\",\"ordinal\":1,\"active\":false,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false}]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[{\"id\":\"wl-1\",\"ordinal\":1,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false},{\"id\":\"wl-2\",\"ordinal\":2,\"active\":true,\"spare\":false,\"selectable\":true,\"occupancyUnknown\":false}]}]}",
    "{\"generation\":\"gen-1\",\"revision\":\"7\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[]},{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[]}]}",
  ]) {
    assert.equal(
      decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", true, true, menuRaw], fixture.contract),
      null,
      `malformed menu refused: ${String(menuRaw).slice(0, 60)}`,
    );
  }
  // The endpoint roster cap is 256 workspaces per output (the reply seam
  // allows 1024; the producer must never emit past the consumer cap).
  const overCap = JSON.stringify({
    generation: "gen-1",
    revision: "7",
    outputs: [{
      key: "out-a",
      origin: null,
      primary: false,
      workspaces: Array.from({ length: 257 }, (_, i) => ({
        id: `wl-${i + 1}`, ordinal: i + 1, active: i === 0, spare: false, selectable: true, occupancyUnknown: false,
      })),
    }],
  });
  assert.equal(decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", true, true, overCap], fixture.contract), null);
  // Unknown origin and empty workspaces are valid menu facts.
  assert.deepEqual(
    decodeCall(fixture.routes.accepted, [4, "alpha", 1, true, "", "", true, true, "{\"generation\":\"gen-1\",\"revision\":\"0\",\"outputs\":[{\"key\":\"out-a\",\"origin\":null,\"primary\":false,\"workspaces\":[]}]}"], fixture.contract)?.menu,
    { generation: "gen-1", revision: "0", outputs: [{ key: "out-a", origin: null, primary: false, workspaces: [] }] },
  );
});

test("same revision requires equality over all schema4 fields", () => {
  const state = emptyState();
  state.owner = true;
  const now = 0;

  applyPublish(state, fixture.routes.accepted, [4, "alpha", 1, true, "", "ws-1", true, true, MENU_JSON], now, fixture.contract);
  assert.equal(state.snapshot?.menu?.revision, "7");

  // Identical repeat refreshes; a flip in any one field contradicts.
  applyPublish(state, fixture.routes.accepted, [4, "alpha", 1, true, "", "ws-1", true, true, MENU_JSON], 1, fixture.contract);
  assert.equal(state.snapshot?.menu?.revision, "7");
  assert.equal(state.refreshedAt, 1);

  const menuRevisionFlip = MENU_JSON.replace("\"revision\":\"7\"", "\"revision\":\"8\"");
  for (const args of [
    [4, "alpha", 1, false, "", "ws-1", true, true, MENU_JSON],
    [4, "alpha", 1, true, "", "ws-2", true, true, MENU_JSON],
    [4, "alpha", 1, true, "out-b", "ws-1", true, true, MENU_JSON],
    [4, "alpha", 1, true, "", "ws-1", false, true, MENU_JSON],
    [4, "alpha", 1, true, "", "ws-1", true, false, MENU_JSON],
    [4, "alpha", 1, true, "", "ws-1", true, true, "null"],
    [4, "alpha", 1, true, "", "ws-1", true, true, menuRevisionFlip],
  ]) {
    const contradicting = emptyState();
    contradicting.owner = true;
    applyPublish(contradicting, fixture.routes.accepted, [4, "alpha", 1, true, "", "ws-1", true, true, MENU_JSON], now, fixture.contract);
    applyPublish(contradicting, fixture.routes.accepted, args, 1, fixture.contract);
    assert.equal(contradicting.snapshot, null);
    assert.equal(contradicting.refreshedAt, null);
  }
});

test("tray bridge fixture proves the local codec and state machine", () => {
  for (const scenario of fixture.scenarios) {
    let state = emptyState();
    let now = 0;

    for (const event of scenario.events) {
      switch (event.op) {
        case "publish":
          applyPublish(state, fixture.routes.accepted, event.args ?? [], now, fixture.contract);
          break;
        case "owner-acquired":
          state.generation = null;
          state.revision = null;
          state.orderingConflicted = false;
          state.retiredGenerations = [];
          state.quarantinedGenerations = [];
          state.owner = true;
          break;
        case "owner-lost":
          state.owner = false;
          state.snapshot = null;
          state.refreshedAt = null;
          state.generation = null;
          state.revision = null;
          state.orderingConflicted = false;
          state.retiredGenerations = [];
          state.quarantinedGenerations = [];
          break;
        case "restart":
          state = emptyState();
          break;
        case "advance":
          now += event.ms ?? 0;
          break;
        case "transport-failure":
          break;
      }
      assertState(state, event.expected);
    }
  }
});
