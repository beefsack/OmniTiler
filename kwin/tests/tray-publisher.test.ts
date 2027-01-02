import { readFileSync } from "node:fs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { dirname, resolve } from "node:path";
import { MAX_SIGNED_REVISION, TrayPublisher, trayMenuFromReply, type TrayMenuReplyLike, type TrayMenuSnapshot } from "../src/tray-publisher";

interface TrayFixture {
    readonly contract: {
        readonly service: string;
        readonly object: string;
        readonly interface: string;
        readonly method: string;
        readonly schema: number;
        readonly generationPattern: string;
    };
}

interface Snapshot {
    readonly schema: number;
    readonly generation: string;
    readonly revision: number;
    readonly enabled: boolean;
    readonly currentOutput: string;
    readonly currentScope: string;
    readonly tiled: boolean;
    readonly defaultTiled: boolean;
    readonly menu: string;
}

function fixture(): TrayFixture {
    const path = process.env.TRAY_BRIDGE_FIXTURE;
    assert.ok(path, "TRAY_BRIDGE_FIXTURE is required");
    return JSON.parse(readFileSync(path, "utf8")) as TrayFixture;
}

function entrySource(): string {
    const path = process.env.TRAY_BRIDGE_FIXTURE;
    assert.ok(path, "TRAY_BRIDGE_FIXTURE is required");
    return readFileSync(resolve(dirname(path), "../kwin/src/entry.ts"), "utf8");
}

function setup(initialEnabled = true, generations = ["first", "second"]): {
    readonly publisher: TrayPublisher;
    readonly snapshots: Snapshot[];
    readonly setEnabled: (value: boolean) => void;
    readonly setOutput: (value: string) => void;
    readonly setScope: (value: string) => void;
    readonly setTiled: (value: boolean) => void;
    readonly setDefaultTiled: (value: boolean) => void;
    readonly setMenu: (value: TrayMenuSnapshot | null) => void;
} {
    let enabled = initialEnabled;
    let out = "";
    let scope = "";
    let tiled = true;
    let defaultTiled = true;
    let menu: TrayMenuSnapshot | null = null;
    const snapshots: Snapshot[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => enabled,
        getWorkspaceState: () => ({ currentOutput: out, currentScope: scope, tiled, defaultTiled }),
        getMenuSnapshot: () => menu,
        publishSnapshot: (schema, generation, revision, currentEnabled, currentOutput, currentScope, currentTiled, currentDefault, menuJson) => {
            snapshots.push({ schema, generation, revision, enabled: currentEnabled, currentOutput, currentScope, tiled: currentTiled, defaultTiled: currentDefault, menu: menuJson });
        },
        createGeneration: () => {
            const generation = generations.shift();
            assert.ok(generation);
            return generation;
        },
    });
    publisher.start();
    return {
        publisher,
        snapshots,
        setEnabled: (value) => {
            enabled = value;
        },
        setOutput: (value) => {
            out = value;
        },
        setScope: (value) => {
            scope = value;
        },
        setTiled: (value) => {
            tiled = value;
        },
        setDefaultTiled: (value) => {
            defaultTiled = value;
        },
        setMenu: (value) => {
            menu = value;
        },
    };
}

test("output-only workspace change republishes with the exact current output", () => {
    let state = { currentOutput: "out-a", currentScope: "wl-1", tiled: true, defaultTiled: true };
    const seen: Array<Record<string, unknown>> = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        getWorkspaceState: () => state,
        publishSnapshot: (schema, generation, revision, enabled, currentOut, currentScope, tiled, defaultTiled, menuJson) => {
            seen.push({ schema, generation, revision, enabled, currentOut, currentScope, tiled, defaultTiled, menuJson });
        },
        createGeneration: () => "out-gen-1",
    });
    publisher.start();
    assert.equal(seen.length, 1);
    assert.equal(seen[0]?.schema, 4, "schema v4 carries the current output");
    assert.equal(seen[0]?.currentOut, "out-a");
    assert.equal(seen[0]?.currentScope, "wl-1");
    // Same scope/tiled, different current output: must republish once
    // (output-only change), at the next revision.
    state = { ...state, currentOutput: "out-b" };
    publisher.notifyWorkspaceChanged();
    assert.equal(seen.length, 2, "output-only change republishes");
    assert.equal(seen[1]?.revision, 1);
    assert.equal(seen[1]?.currentOut, "out-b");
    assert.equal(seen[1]?.currentScope, "wl-1");
    // Steady state again: no further publication without a change.
    publisher.notifyWorkspaceChanged();
    assert.equal(seen.length, 2);
    publisher.dispose();
});

test("fed workspace tuple drives the change without re-reading the getter", () => {
    let getterCalls = 0;
    const seen: Array<Record<string, unknown>> = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        getWorkspaceState: () => {
            getterCalls += 1;
            return { currentOutput: "out-a", currentScope: "wl-1", tiled: true, defaultTiled: true };
        },
        publishSnapshot: (schema, generation, revision, enabled, currentOut, currentScope, tiled, defaultTiled, menuJson) => {
            seen.push({ schema, generation, revision, enabled, currentOut, currentScope, tiled, defaultTiled, menuJson });
        },
        createGeneration: () => "fed-gen-1",
    });
    publisher.start();
    assert.equal(seen.length, 1);
    assert.equal(seen[0]?.currentOut, "out-a");
    const callsAtStart = getterCalls;
    // The applied-reply path feeds the tuple world-entry already built;
    // the getter (a second active-screen read) must not run again.
    publisher.notifyWorkspaceChanged({ currentOutput: "out-b", currentScope: "wl-1", tiled: true, defaultTiled: true });
    assert.equal(getterCalls, callsAtStart, "fed notify does not re-read workspace state");
    assert.equal(seen.length, 2, "fed output-only change republishes");
    assert.equal(seen[1]?.currentOut, "out-b");
    assert.equal(seen[1]?.revision, 1);
    publisher.dispose();
});

test("publishes the startup snapshot once and only republishes on resync", () => {
    const contract = fixture().contract;
    const state = setup();

    assert.deepEqual(state.snapshots, [{ schema: 4, generation: "first", revision: 0, enabled: true, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" }]);
    assert.match("first", new RegExp(contract.generationPattern));

    // No recurring publication: an environment-only change publishes
    // nothing until an explicit event (notify or resync) occurs.
    state.setEnabled(false);
    assert.equal(state.snapshots.length, 1);

    // Resync republishes the identical snapshot at the same revision so a
    // replacement tray seeds without waiting for a state change.
    state.publisher.resync();
    assert.deepEqual(state.snapshots[state.snapshots.length - 1], {
        schema: 4,
        generation: "first",
        revision: 0,
        enabled: true,
        currentOutput: "",
        currentScope: "",
        tiled: true,
        defaultTiled: true,
        menu: "null",
    });
    assert.equal(state.snapshots.length, 2);
});

test("increments revision only when enabled changes", () => {
    const state = setup();

    state.publisher.notifyEnabledChanged(false);
    assert.deepEqual(state.snapshots[state.snapshots.length - 1], {
        schema: 4,
        generation: "first",
        revision: 1,
        enabled: false,
        currentOutput: "",
        currentScope: "",
        tiled: true,
        defaultTiled: true,
        menu: "null",
    });

    state.publisher.notifyEnabledChanged(false);
    assert.deepEqual(state.snapshots[state.snapshots.length - 1], {
        schema: 4,
        generation: "first",
        revision: 1,
        enabled: false,
        currentOutput: "",
        currentScope: "",
        tiled: true,
        defaultTiled: true,
        menu: "null",
    });
});

test("publishes both immediate enabled transitions without duplicate same-state revisions", () => {
    const state = setup(false);

    state.publisher.notifyEnabledChanged(true);
    state.publisher.notifyEnabledChanged(true);
    state.publisher.notifyEnabledChanged(false);

    assert.deepEqual(state.snapshots, [
        { schema: 4, generation: "first", revision: 0, enabled: false, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" },
        { schema: 4, generation: "first", revision: 1, enabled: true, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" },
        { schema: 4, generation: "first", revision: 2, enabled: false, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" },
    ]);
});

test("rolls generation when an enabled transition reaches the signed revision limit", () => {
    const state = setup();
    const internals = state.publisher as unknown as { revision: number };
    internals.revision = MAX_SIGNED_REVISION;
    state.setEnabled(false);

    state.publisher.notifyEnabledChanged(false);

    assert.deepEqual(state.snapshots[state.snapshots.length - 1], {
        schema: 4,
        generation: "second",
        revision: 0,
        enabled: false,
        currentOutput: "",
        currentScope: "",
        tiled: true,
        defaultTiled: true,
        menu: "null",
    });
});

test("retries after a one-way transport failure on the next event", () => {
    let enabled = true;
    let attempts = 0;
    const publisher = new TrayPublisher({
        isEnabled: () => enabled,
        publishSnapshot: () => {
            attempts += 1;
            if (attempts === 1) {
                throw new Error("transport unavailable");
            }
        },
        createGeneration: () => "first",
    });

    publisher.start();
    assert.equal(attempts, 1);
    publisher.resync();
    assert.equal(attempts, 2);
    enabled = false;
    publisher.notifyEnabledChanged(false);
    assert.equal(attempts, 3);
});

test("retries a failed immediate transition on resync without another revision", () => {
    let enabled = true;
    let attempts = 0;
    const publisher = new TrayPublisher({
        isEnabled: () => enabled,
        publishSnapshot: () => {
            attempts += 1;
            if (attempts === 2) {
                throw new Error("transition transport unavailable");
            }
        },
        createGeneration: () => "first",
    });

    publisher.start();
    enabled = false;
    publisher.notifyEnabledChanged(false);
    assert.equal(attempts, 2);

    publisher.resync();
    assert.equal(attempts, 3);
    const internals = publisher as unknown as { revision: number; enabled: boolean };
    assert.equal(internals.revision, 1);
    assert.equal(internals.enabled, false);
});

test("entry tray hookup uses no timer and wires resync only to tray seeding events", () => {
    const source = entrySource();
    const traySlice = source.slice(source.indexOf("new TrayPublisher"), source.indexOf("trayPublisher.start()"));

    assert.ok(!source.includes("trayTimers"), "entry must not retain a tray timer set");
    assert.ok(!source.includes("TRAY_HEARTBEAT"), "entry must not reference a heartbeat");
    assert.ok(!traySlice.includes("scheduleOnce"), "tray publisher construction must not schedule");
    assert.match(source, /onTraySnapshotResync: \(\) => \{[\s\S]*trayHolder\.current\?\.resync\(\);/);
    assert.match(source, /onWorkspaceTilingChanged: \(snapshot\) => \{[\s\S]*trayHolder\.current\?\.notifyWorkspaceChanged\(\{\s*currentOutput: snapshot\.out,\s*currentScope: snapshot\.scope,\s*tiled: snapshot\.tiled,\s*defaultTiled: snapshot\.defaultTiled,\s*\}\);/, "entry feeds the already-built tiling tuple into notify without a second read");
    assert.ok(!/onWorkspaceTilingChanged: \(snapshot\) => \{[^}]*resync\(\)/.test(source), "ordinary replies must not resync");
    assert.match(source, /getMenuSnapshot: \(\) => planHandle\?\.getTrayMenuSnapshot\(\)/);
    assert.match(source, /"PublishSnapshot",[\s\S]*menuJson,/);
    assert.match(source, /currentOutput,\s*currentScope,/, "entry carries current output before scope in the publish call");
    assert.ok(source.includes("getWorkspaceState:"), "entry reads workspace state through the one-read seam");
});

function setupWithLog(initialEnabled = true, generations = ["first", "second"]): {
    readonly publisher: TrayPublisher;
    readonly snapshots: Snapshot[];
    readonly lines: string[];
    readonly setEnabled: (value: boolean) => void;
} {
    let enabled = initialEnabled;
    const snapshots: Snapshot[] = [];
    const lines: string[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => enabled,
        publishSnapshot: (schema, generation, revision, currentEnabled, currentOutput, currentScope, currentTiled, currentDefault, menuJson) => {
            snapshots.push({ schema, generation, revision, enabled: currentEnabled, currentOutput, currentScope, tiled: currentTiled, defaultTiled: currentDefault, menu: menuJson });
        },
        createGeneration: () => {
            const generation = generations.shift();
            assert.ok(generation);
            return generation;
        },
        log: (message) => {
            lines.push(message);
        },
    });
    publisher.start();
    return {
        publisher,
        snapshots,
        lines,
        setEnabled: (value) => {
            enabled = value;
        },
    };
}

test("emits bounded lifecycle and send-initiation lines only for state changes", () => {
    const state = setupWithLog();

    assert.deepEqual(state.lines, [
        "omnitiler:route-diag component=tray stage=tray event=started outcome=ok",
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);

    state.publisher.resync();
    assert.equal(state.lines.length, 2);
    assert.equal(state.snapshots.length, 2);

    state.setEnabled(false);
    state.publisher.notifyEnabledChanged(false);
    assert.deepEqual(state.lines.slice(2), [
        "omnitiler:route-diag component=tray stage=tray event=enabled-changed outcome=ok",
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=1 enabled=false tiled=true defaultTiled=true",
    ]);

    state.publisher.notifyEnabledChanged(false);
    assert.equal(state.lines.length, 4);

    state.publisher.dispose();
    assert.deepEqual(state.lines.slice(4), [
        "omnitiler:route-diag component=tray stage=tray event=stopped outcome=ok",
    ]);

    state.publisher.dispose();
    assert.equal(state.lines.length, 5);

    for (const line of state.lines) {
        assert.match(
            line,
            /^omnitiler:route-diag component=tray stage=(tray|bridge) event=[a-z-]+ outcome=(ok|failed)( generation=[a-z0-9-]{1,32} revision=-?[0-9]+ enabled=(true|false) tiled=(true|false) defaultTiled=(true|false))?$/,
        );
    }
    // Join identity lives only on bridge send lines: the lifecycle records
    // carry no snapshot payload, and the bridge identity matches exactly the
    // snapshot handed to publishSnapshot (join by equality, never ancestry).
    const bridge = state.lines.filter((line) => line.includes("stage=bridge"));
    assert.deepEqual(bridge, [
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=0 enabled=true tiled=true defaultTiled=true",
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=1 enabled=false tiled=true defaultTiled=true",
    ]);
    assert.deepEqual(
        bridge.map((line) => {
            const generation = / generation=([a-z0-9-]+)/.exec(line)?.[1];
            const revision = Number(/ revision=(-?[0-9]+)/.exec(line)?.[1]);
            const enabled = / enabled=(true|false)/.exec(line)?.[1] === "true";
            return { generation, revision, enabled };
        }),
        [
            { generation: "first", revision: 0, enabled: true },
            { generation: "first", revision: 1, enabled: false },
        ],
    );
    assert.deepEqual(
        state.snapshots.slice(0, 3).map((snapshot) => [snapshot.generation, snapshot.revision, snapshot.enabled]),
        [
            ["first", 0, true],
            ["first", 0, true],
            ["first", 1, false],
        ],
    );
});

test("send failure emits a bounded refusal without error text", () => {
    const lines: string[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: () => {
            throw new Error("transport unavailable: secret-payload");
        },
        createGeneration: () => "first",
        log: (message) => {
            lines.push(message);
        },
    });

    publisher.start();
    assert.deepEqual(lines, [
        "omnitiler:route-diag component=tray stage=tray event=started outcome=ok",
        "omnitiler:route-diag component=tray stage=bridge event=send-failed outcome=failed generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);
    for (const line of lines) {
        assert.ok(!line.includes("transport") && !line.includes("secret"));
    }

    // Identical resync retry of the same failing snapshot stays silent.
    publisher.resync();
    assert.equal(lines.length, 2);
});

function setupFlakyTransport(): {
    readonly publisher: TrayPublisher;
    readonly lines: string[];
    failNext: (value: boolean) => void;
    readonly attempts: () => number;
} {
    const lines: string[] = [];
    let failing = false;
    let attempts = 0;
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: () => {
            attempts += 1;
            if (failing) {
                throw new Error("transport unavailable");
            }
        },
        createGeneration: () => "first",
        log: (message) => {
            lines.push(message);
        },
    });
    publisher.start();
    return {
        publisher,
        lines,
        failNext: (value) => {
            failing = value;
        },
        attempts: () => attempts,
    };
}

test("a resync failure after an initial success becomes visible once", () => {
    const state = setupFlakyTransport();
    assert.deepEqual(state.lines, [
        "omnitiler:route-diag component=tray stage=tray event=started outcome=ok",
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);

    state.failNext(true);
    state.publisher.resync();
    assert.deepEqual(state.lines.slice(2), [
        "omnitiler:route-diag component=tray stage=bridge event=send-failed outcome=failed generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);
    assert.equal(state.attempts(), 2);
});

test("repeated identical resync failures stay silent", () => {
    const state = setupFlakyTransport();
    state.failNext(true);
    state.publisher.resync();
    assert.equal(state.lines.length, 3);

    state.publisher.resync();
    state.publisher.resync();
    assert.equal(state.lines.length, 3);
    assert.equal(state.attempts(), 4);
});

test("resync recovery to success is visible, then steady state is silent", () => {
    const state = setupFlakyTransport();
    state.failNext(true);
    state.publisher.resync();
    assert.equal(state.lines.length, 3);

    state.failNext(false);
    state.publisher.resync();
    assert.deepEqual(state.lines.slice(3), [
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);

    state.publisher.resync();
    assert.equal(state.lines.length, 4);
});

test("a later distinct resync failure is visible again", () => {
    const state = setupFlakyTransport();
    state.failNext(true);
    state.publisher.resync();
    assert.equal(state.lines.length, 3);

    // Same snapshot keeps failing silently.
    state.publisher.resync();
    assert.equal(state.lines.length, 3);

    // Recovery clears the memory; the next failure for any snapshot emits.
    state.failNext(false);
    state.publisher.resync();
    assert.equal(state.lines.length, 4);

    state.failNext(true);
    state.publisher.resync();
    assert.deepEqual(state.lines.slice(4), [
        "omnitiler:route-diag component=tray stage=bridge event=send-failed outcome=failed generation=first revision=0 enabled=true tiled=true defaultTiled=true",
    ]);
    // Identical repeats after the second report stay silent again.
    state.publisher.resync();
    assert.equal(state.lines.length, 5);
});

test("an unvalidated generation token is omitted from diagnostics, never echoed", () => {
    const lines: string[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: () => {},
        createGeneration: () => "BAD\ninjected generation=true",
        log: (message) => {
            lines.push(message);
        },
    });

    publisher.start();
    assert.deepEqual(lines, [
        "omnitiler:route-diag component=tray stage=tray event=started outcome=ok",
        "omnitiler:route-diag component=tray stage=bridge event=send-initiated outcome=ok revision=0 enabled=true tiled=true defaultTiled=true",
    ]);
    assert.ok(!lines.join("\n").includes("BAD"));
    assert.ok(!lines.join("\n").includes("injected"));
});

test("a throwing log sink never interferes with publication", () => {
    const snapshots: Snapshot[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: (schema, generation, revision, enabled, currentOutput, currentScope, tiled, defaultTiled, menuJson) => {
            snapshots.push({ schema, generation, revision, enabled, currentOutput, currentScope, tiled, defaultTiled, menu: menuJson });
        },
        createGeneration: () => "first",
        log: () => {
            throw new Error("sink down");
        },
    });

    publisher.start();
    publisher.notifyEnabledChanged(false);
    publisher.dispose();
    assert.deepEqual(snapshots, [
        { schema: 4, generation: "first", revision: 0, enabled: true, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" },
        { schema: 4, generation: "first", revision: 1, enabled: false, currentOutput: "", currentScope: "", tiled: true, defaultTiled: true, menu: "null" },
    ]);
});
test("does not publish after disposal", () => {
    const state = setup();
    state.publisher.dispose();

    state.publisher.resync();
    state.publisher.notifyWorkspaceChanged();
    state.publisher.notifyEnabledChanged(false);

    assert.equal(state.snapshots.length, 1);
});

test("publishes schema v4 with output, scope, tiled, default, and null menu; empty scope when none", () => {
    const state = setup();
    const first = state.snapshots[0];
    assert.ok(first !== undefined);
    assert.equal(first.schema, 4);
    assert.equal(first.currentScope, "");
    assert.equal(first.tiled, true);
    assert.equal(first.defaultTiled, true);
    assert.equal(first.menu, "null", "no current rendered world yet");

    state.setScope("ws-1");
    state.setTiled(false);
    state.publisher.notifyWorkspaceChanged();
    const changed = state.snapshots[state.snapshots.length - 1];
    assert.ok(changed !== undefined);
    assert.deepEqual(
        [changed.schema, changed.generation, changed.revision, changed.enabled, changed.currentOutput, changed.currentScope, changed.tiled, changed.defaultTiled, changed.menu],
        [4, "first", 1, true, "", "ws-1", false, true, "null"],
    );

    // No duplicate revision for identical workspace state.
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots[state.snapshots.length - 1]?.revision, 1);
});

test("resync converges scope drift with a revision bump, then republishes identically", () => {
    const state = setup();
    state.setScope("ws-2");
    const before = state.snapshots.length;
    state.publisher.resync();
    assert.equal(state.snapshots.length, before + 1);
    assert.deepEqual(
        [state.snapshots[state.snapshots.length - 1]?.currentScope, state.snapshots[state.snapshots.length - 1]?.revision],
        ["ws-2", 1],
    );
    // Identical resync republishes at the same revision (endpoint
    // identical replay); it does not bump again.
    state.publisher.resync();
    assert.equal(state.snapshots[state.snapshots.length - 1]?.revision, 1);
});

test("default change bumps revision without touching scope", () => {
    const state = setup();
    state.setScope("ws-1");
    state.publisher.notifyWorkspaceChanged();
    const revision = state.snapshots[state.snapshots.length - 1]?.revision;
    state.setDefaultTiled(false);
    state.publisher.notifyWorkspaceChanged();
    const changed = state.snapshots[state.snapshots.length - 1];
    assert.ok(changed !== undefined && revision !== undefined);
    assert.equal(changed.revision, revision + 1);
    assert.equal(changed.currentScope, "ws-1");
    assert.equal(changed.defaultTiled, false);
});

function pagerWs(id: string, ordinal: number, current: boolean, trailing = false) {
    return { id, ordinal, current, occupied: current, trailing };
}

test("menu builder maps pager facts, exact-row selectability, and never leaks the native bind", () => {
    const reply: TrayMenuReplyLike = {
        gen: "gen-1",
        workspaces: [
            { id: "wl-1", out: "out-a", bind: "native-secret-1", exist: true },
            { id: "wl-2", out: "out-a", bind: "", exist: true },
            { id: "wl-9", out: "out-b", bind: "native-secret-9", exist: true },
        ],
        presentation: {
            rev: "7",
            pager: [
                {
                    out: "out-a",
                    workspaces: [pagerWs("wl-1", 1, true), pagerWs("wl-2", 2, false, true), pagerWs("wl-3", 3, false)],
                },
                { out: "out-b", workspaces: [pagerWs("wl-9", 1, true)] },
            ],
        },
    };
    const origins = new Map<string, readonly [number, number] | null>([["out-a", [0, 0]]]);
    const menu = trayMenuFromReply(reply, "gen-1", origins);
    assert.deepEqual(menu, {
        generation: "gen-1",
        revision: "7",
        outputs: [
            {
                key: "out-a",
                origin: [0, 0],
                primary: false,
                workspaces: [
                    { id: "wl-1", ordinal: 1, active: true, spare: false, selectable: true, occupancyUnknown: false },
                    { id: "wl-2", ordinal: 2, active: false, spare: true, selectable: false, occupancyUnknown: false },
                    { id: "wl-3", ordinal: 3, active: false, spare: false, selectable: false, occupancyUnknown: true },
                ],
            },
            {
                key: "out-b",
                origin: null,
                primary: false,
                workspaces: [
                    { id: "wl-9", ordinal: 1, active: true, spare: false, selectable: true, occupancyUnknown: false },
                ],
            },
        ],
    });
    const wire = JSON.stringify(menu);
    assert.ok(!wire.includes("native-secret"), "native bind ids never cross the tray wire");
});

test("menu builder fences stale generations, malformed revisions, and roster-cap violations", () => {
    const base: TrayMenuReplyLike = {
        gen: "gen-1",
        workspaces: [],
        presentation: { rev: "7", pager: [{ out: "out-a", workspaces: [pagerWs("wl-1", 1, true)] }] },
    };
    assert.equal(trayMenuFromReply(base, "gen-2"), null, "stale generation");
    assert.equal(trayMenuFromReply(base, null), null, "unbound generation");
    assert.equal(trayMenuFromReply(null, "gen-1"), null, "no accepted reply");
    assert.equal(
        trayMenuFromReply({ ...base, presentation: { rev: "07", pager: base.presentation.pager } }, "gen-1"),
        null,
        "non-canonical presentation revision",
    );
    assert.equal(
        trayMenuFromReply({
            ...base,
            presentation: { rev: "7", pager: [{ out: "out-a", workspaces: [pagerWs("wl-1", 1, true), pagerWs("wl-2", 1, false)] }] },
        }, "gen-1"),
        null,
        "duplicate ordinal per output refuses like the endpoint roster fence",
    );
    assert.equal(
        trayMenuFromReply({
            ...base,
            presentation: { rev: "7", pager: [{ out: "out-a", workspaces: [pagerWs("wl-1", 1, true), pagerWs("wl-2", 2, true)] }] },
        }, "gen-1"),
        null,
        "two active rows per output refuses",
    );
    assert.equal(
        trayMenuFromReply({
            ...base,
            presentation: {
                rev: "7",
                pager: [{
                    out: "out-a",
                    workspaces: Array.from({ length: 257 }, (_, i) => pagerWs(`wl-${i + 1}`, i + 1, i === 0)),
                }],
            },
        }, "gen-1"),
        null,
        "past the 256-per-output consumer cap reads as no menu",
    );
});

test("menu changes publish once, revision-only advances stay silent, and the retained revision replays", () => {
    const state = setup();
    const menuA: TrayMenuSnapshot = {
        generation: "gen-1",
        revision: "7",
        outputs: [{
            key: "out-a",
            origin: [0, 0],
            primary: false,
            workspaces: [{ id: "wl-1", ordinal: 1, active: true, spare: false, selectable: true, occupancyUnknown: false }],
        }],
    };
    const menuA2: TrayMenuSnapshot = { ...menuA, revision: "9" };
    const menuB: TrayMenuSnapshot = {
        generation: "gen-2",
        revision: "3",
        outputs: [{
            key: "out-a",
            origin: [0, 0],
            primary: false,
            workspaces: [{ id: "wl-2", ordinal: 1, active: true, spare: false, selectable: true, occupancyUnknown: false }],
        }],
    };

    state.setMenu(menuA);
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 2);
    assert.equal(state.snapshots[1]?.revision, 1);
    assert.deepEqual(JSON.parse(state.snapshots[1]?.menu ?? "null"), menuA);

    // Same facts under a newer presentation revision: nothing publishes.
    state.setMenu(menuA2);
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 2, "revision-only menu advance is suppressed");

    // Resync replays the retained first-sent menu revision, not the newer one.
    state.publisher.resync();
    assert.equal(state.snapshots.length, 3);
    assert.equal(state.snapshots[2]?.revision, 1);
    assert.deepEqual(JSON.parse(state.snapshots[2]?.menu ?? "null"), menuA);

    // A scope change carries the retained menu facts and revision along.
    state.setScope("ws-9");
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 4);
    assert.equal(state.snapshots[3]?.revision, 2);
    assert.deepEqual(JSON.parse(state.snapshots[3]?.menu ?? "null"), menuA);

    // Rebind fence: null menu publishes at a bumped revision, then the new
    // generation's facts adopt.
    state.setMenu(null);
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 5);
    assert.equal(state.snapshots[4]?.revision, 3);
    assert.equal(state.snapshots[4]?.menu, "null");
    state.setMenu(menuA2);
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 6);
    assert.deepEqual(JSON.parse(state.snapshots[5]?.menu ?? "null"), menuA2);
    state.setMenu(menuB);
    state.publisher.notifyWorkspaceChanged();
    assert.equal(state.snapshots.length, 7);
    assert.deepEqual(JSON.parse(state.snapshots[6]?.menu ?? "null"), menuB);
});

test("debug gate off publishes without diagnostic formatting; send failures stay visible", () => {
    let toStringCalls = 0;
    class CountingGeneration extends String {
        public override toString(): string {
            toStringCalls += 1;
            return super.toString();
        }
        public override valueOf(): string {
            toStringCalls += 1;
            return super.valueOf();
        }
    }
    const generation = new CountingGeneration("counting-gen-1") as unknown as string;
    let debugOn = false;
    let failSends = false;
    const logs: string[] = [];
    const published: string[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: (_schema, gen) => {
            published.push(gen);
            if (failSends) {
                throw new Error("bridge-down");
            }
        },
        createGeneration: () => generation,
        log: (message) => {
            logs.push(message);
        },
        isDebugEnabled: () => debugOn,
    });
    publisher.start();
    assert.equal(published.length, 1, "startup snapshot still publishes with debug off");
    assert.equal(toStringCalls, 0, "no diagnostic formatting coerced the generation");
    // The lifecycle started line stays visible with debug off (INFO);
    // it carries no generation, so nothing was coerced to build it.
    assert.equal(logs.length, 1);
    assert.ok(logs[0]?.includes("event=started"), logs.join("\n"));
    debugOn = true;
    publisher.notifyEnabledChanged(false);
    assert.ok(toStringCalls > 0, "diagnostic formatting resumes when debug is on");
    assert.ok(logs.some((l) => l.includes("event=enabled-changed")), logs.join("\n"));
    assert.ok(logs.some((l) => l.includes("event=send-initiated")), logs.join("\n"));
    // Failures stay visible with debug off.
    debugOn = false;
    logs.length = 0;
    failSends = true;
    publisher.notifyEnabledChanged(true);
    assert.ok(logs.some((l) => l.includes("event=send-failed")), logs.join("\n"));
    publisher.dispose();
});

test("debug off: tray send failure and its recovery stay visible, routine success silent", () => {
    let failSends = false;
    const logs: string[] = [];
    const publisher = new TrayPublisher({
        isEnabled: () => true,
        publishSnapshot: () => {
            if (failSends) {
                throw new Error("bridge-down");
            }
        },
        createGeneration: () => "recovery-gen-1",
        log: (message) => {
            logs.push(message);
        },
        isDebugEnabled: () => false,
    });
    publisher.start();
    assert.equal(logs.length, 1, "only the always-visible started line logs with debug off");
    assert.ok(logs[0]?.includes("event=started"), logs.join("\n"));
    failSends = true;
    publisher.notifyEnabledChanged(false);
    assert.ok(logs.some((l) => l.includes("event=send-failed")), logs.join("\n"));
    failSends = false;
    logs.length = 0;
    publisher.resync();
    assert.ok(logs.some((l) => l.includes("event=send-initiated")), logs.join("\n"));
    logs.length = 0;
    publisher.notifyEnabledChanged(true);
    assert.equal(logs.length, 0, "routine success after recovery silent again");
    publisher.dispose();
    assert.equal(logs.length, 1, "stopped stays visible with debug off (INFO)");
    assert.ok(logs[0]?.includes("event=stopped"), logs.join("\n"));
});
