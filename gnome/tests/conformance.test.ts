// GNOME v4 conformance against the real broker (broker_world_eval):
// handshake + settings + capture (+ exact replay, watermark floors,
// inline commands, parked-wait absence on this seam) through the thin
// gnome world client over an in-process line transport. The transport
// here is the eval stdin/stdout seam only; D-Bus owner auth is covered
// broker-side and by the Gio transport tests. No KWin fact is sent:
// identity declares ProcessId unavailable, window rows carry
// processId null, and reports carry no raw lanes.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { dirname, join, resolve } from "node:path";

import {
    buildWorldReportV4InnerJson,
    cmdSelectNumbered,
    cmdSendDirectional,
    cmdSendNumbered,
    cmdToggleMaximize,
    cmdToggleSticky,
    implicitSource,
    compareU64,
    isOpaqueId,
    type ApplicationIdentity,
    type HostCapabilities,
    type WorldCommand,
    type WorldFrameAttempt,
    type WorldReply,
    type WorldViewAttempt,
    type WorldReportV4Input,
} from "../../ts/world-client/src/index";
import {
    GnomeWorldClient,
    checkGnomeProcessIdDeclarations,
} from "../src/world-client";
import type { GnomeDbusTransport } from "../src/dbus-client";
import { FALLBACK_APPEARANCE } from "../src/appearance";
import type { ActiveGrabFacts } from "../src/input";
import {
    GnomePresentationAdapter,
    type PresentationAdapterPort,
} from "../src/presentation";
import { FakeOverlayRenderer } from "./support/shell-harness";
import { applyWorldReply } from "../src/apply";
import { compatUnsetInputFocus } from "../src/compat";
import { FakeDisplay, FakeManager, FakeWindow, applyHost, observedFact, replyShell } from "./support/shell-fakes";
import type { WindowLike, WorkspaceLike } from "gi://Meta";

function repoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 5; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("repo root not found");
}

class BrokerEvalTransport implements GnomeDbusTransport {
    private readonly proc: ChildProcess;
    private readonly waiters: Array<{ resolve: (reply: string) => void; reject: (error: Error) => void }> = [];
    private dead: string | null = null;
    readonly sent: Array<{ method: string; payload: string }> = [];

    private constructor(proc: ChildProcess) {
        this.proc = proc;
        const stdout = proc.stdout;
        assert.ok(stdout !== null && stdout !== undefined);
        createInterface({ input: stdout }).on("line", (line: string) => {
            this.waiters.shift()?.resolve(line);
        });
        proc.on("error", (error) => this.failAll(error instanceof Error ? error : new Error(String(error))));
        proc.on("close", (code, signal) => {
            this.failAll(new Error(`broker_world_eval exited code=${String(code)} signal=${String(signal)}`));
        });
    }

    static start(host: "kde" | "gnome" = "kde"): BrokerEvalTransport {
        return new BrokerEvalTransport(
            spawn("cargo", ["run", "--offline", "-q", "-p", "tiler-broker", "--example", "broker_world_eval", "--", "--host", host], {
                cwd: repoRoot(),
                stdio: ["pipe", "pipe", "pipe"],
            }),
        );
    }

    private failAll(error: Error): void {
        if (this.dead === null) {
            this.dead = error.message;
        }
        while (this.waiters.length > 0) {
            this.waiters.shift()?.reject(error);
        }
    }

    get ready(): boolean {
        return this.dead === null;
    }

    // The eval seam is a single fixed stdin/stdout pipe: its owner
    // is constant while the process lives, and there are no Gio
    // cancellables to cancel (timeouts are process-kill bounded).
    get currentOwner(): string | null {
        return this.dead === null ? ":1.eval" : null;
    }

    watchCapturePause(): () => void {
        return () => undefined;
    }

    restoreShortcutPreimage(): Promise<void> {
        return Promise.reject(new Error("conformance stub: restore unsupported"));
    }

    // The GN5 hint rides DiscoverWorld like every discovery arm;
    // forward it verbatim so an armed evaluator can answer it.
    sendLifecycleHint(payload: string): Promise<string> {
        return this.call("DiscoverWorld", payload);
    }

    cancelInFlight(): void {
        // No in-flight Gio calls exist on this seam.
    }

    dispose(): void {
        void this.close();
    }

    call(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        // The eval seam has no WaitWorldWake route by design; the client
        // wait path is covered against the fake transport instead.
        this.sent.push({ method, payload });
        const line = JSON.stringify({ method, body: payload });
        let resolveFn: (reply: string) => void = () => undefined;
        let rejectFn: (error: Error) => void = () => undefined;
        const promise = new Promise<string>((resolve, reject) => {
            resolveFn = resolve;
            rejectFn = reject;
        });
        const resolve = resolveFn;
        const reject = rejectFn;
        this.waiters.push({ resolve, reject });
        this.proc.stdin?.write(`${line}\n`, (error) => {
            if (error) {
                reject(error instanceof Error ? error : new Error(String(error)));
            }
        });
        return promise;
    }

    watchName(): () => void {
        return () => undefined;
    }

    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (error) {
            void error;
        }
        await new Promise<void>((resolve) => {
            const timer = setTimeout(() => {
                try {
                    this.proc.kill("SIGKILL");
                } catch (error) {
                    void error;
                }
                resolve();
            }, 3000);
            this.proc.on("exit", () => {
                clearTimeout(timer);
                resolve();
            });
        });
    }
}

const IDENTITY: ApplicationIdentity = { appId: null, executable: null, processId: null };

// Mirrors the shell entry's gnomeCapabilities(false, false): the
// actual supported GNOME surface — above unsupported, no pager,
// no shared roster, no float-transfer — never a superset.
function capabilities(overrides: Partial<HostCapabilities> = {}): HostCapabilities {
    return {
        hostOwned: true,
        equalCount: false,
        sharedNativeRoster: true,
        birthClear: true,
        nativeSelectorScope: "all-outputs",
        windowSuppression: false,
        stateNeutralSuppression: false,
        levelTriggeredVisibility: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager: false,
        nativeDynamicRoster: true,
        clearFocus: true,
        attachedModalDialogs: true,
        // Every fact the shared encoder emits null for must be
        // declared unavailable here: the broker holds a workspace
        // unreadable when a null window fact is neither produced
        // nor declared (proven against broker_world_eval: dropping
        // activationInhibited/toolWindow/owned holds ws scopes).
        // Catalogue order, per the shared handshake grammar.
        unavailableFacts: ["privileged", "activationInhibited", "toolWindow", "owned", "executable", "processId", "activationPolicy", "layer", "shellSurface"],
        ...overrides,
    };
}

function reportInput(): WorldReportV4Input {
    return {
        screens: [
            {
                out: "out-a",
                full: { x: 0, y: 0, w: 1920, h: 1080 },
                work: { x: 0, y: 0, w: 1920, h: 1040 },
                complete: true,
                scale: 1,
                manufacturer: null,
                model: null,
                serial: null,
                connector: null,
            },
        ],
        windows: [
            {
                win: "win-a",
                out: "out-a",
                rectV4: { x: 0, y: 0, w: 800, h: 600 },
                hintsV4: { minW: null, minH: null, maxW: null, maxH: null },
                nativeWsV4: "native-a",
                resizable: true,
                above: null,
                below: null,
                fullScreenable: true,
                minimized: false,
                hidden: false,
                fullScreen: false,
                maximizeMode: 0,
                onAllDesktops: false,
                managed: true,
                wantsInput: true,
                transient: false,
                modal: false,
                transientFor: null,
                role: null,
                appId: "org.example.App",
                // GNOME truth: ProcessId is unavailable. Never a pid,
                // never the absent token on a live GNOME window row.
                processId: null,
                class: "org.example.App",
                title: "Example",
                windowType: "normal",
            },
        ],
        closed: [],
        native: [
            {
                out: "out-a",
                order: ["native-a"],
                current: "native-a",
                occupancy: [{ native: "native-a", count: 1 }],
            },
        ],
        hostOwned: true,
        focusedGlobal: "win-a",
        foregroundKnown: true,
        complete: true,
        gesture: false,
        cursor: null,
        cursorHit: null,
        actionForeground: "win-a",
        actionCached: null,
        actionOutputs: ["out-a"],
        presentation: {
            foreground: "win-a",
            moveWindow: "",
            hiddenWorkspace: false,
            chordHeld: false,
            pagerOrder: ["native-a"],
            pagerFrames: [{ win: "win-a", live: { x: 0, y: 0, w: 800, h: 600 } }],
        },
        witness: null,
        creationAttempts: [],
        frameAttempts: [],
        memberAttempts: [],
        viewAttempts: [],
        stateAttempts: [],
        focusFeedbacks: [],
        intentRecords: [],
        focusChanges: null,
    };
}

let adapterCounter = 0;
function clientFor(transport: BrokerEvalTransport, caps: HostCapabilities = capabilities()): GnomeWorldClient {
    return new GnomeWorldClient({
        transport,
        identity: IDENTITY,
        capabilities: caps,
        // Fresh opaque lifetime per mint: construction, reset, and
        // rebind each consume a new id (the shell injects a UUID;
        // the counter spells the same freshness deterministically).
        adapterIdProvider: () => {
            adapterCounter += 1;
            return `gnome-conformance-${adapterCounter}`;
        },
    });
}

async function boundClient(transport: BrokerEvalTransport): Promise<GnomeWorldClient> {
    const client = clientFor(transport);
    const hs = await client.handshake();
    assert.equal(hs.status, "ok", JSON.stringify(hs));
    const st = await client.settings([["gap", 8], ["outer", 8]]);
    assert.equal(st.status, "ok", JSON.stringify(st));
    if (st.status === "ok") {
        assert.equal(st.value.status, "accepted");
    }
    assert.equal(client.bound, true);
    return client;
}

interface FixtureRectRow {
    readonly out: string;
    readonly full: readonly [number, number, number, number];
    readonly work: readonly [number, number, number, number];
    readonly complete: boolean;
    readonly scale: number;
    readonly identity: {
        readonly manufacturer: string;
        readonly model: string;
        readonly serial: string;
        readonly connector: string;
    };
}

interface FixtureNativeRow {
    readonly out: string;
    readonly order: readonly string[];
    readonly current: string;
}

// Shared-fixture report through the GNOME producer path: screens and
// native rows come from the frozen primary-only witness (shape
// witness only, never an ordered engine oracle), windows are
// rewritten by the shared encoder with GNOME truth (ProcessId null).
// Both fixture windows sit on the primary output's current native
// workspace so the evaluator must tile them.
function fixtureReportInput(closedWinB: boolean): WorldReportV4Input {
    const fixture = JSON.parse(
        readFileSync(join(repoRoot(), "test-fixtures/world-wire/v4-active/messages/report-primary-only.json"), "utf8"),
    ) as {
        readonly screens: ReadonlyArray<FixtureRectRow>;
        readonly native: ReadonlyArray<FixtureNativeRow>;
    };
    const primaryRoster = fixture.native.find((row) => row.out === "out-a");
    assert.ok(primaryRoster);
    const windowFact = (win: string, title: string, x: number) => ({
        win,
        out: "out-a",
        rectV4: { x, y: 8, w: 800, h: 600 },
        hintsV4: { minW: 1, minH: 1, maxW: null, maxH: null },
        nativeWsV4: primaryRoster.current,
        resizable: true,
        above: null,
        below: null,
        fullScreenable: true,
        minimized: false,
        hidden: false,
        fullScreen: false,
        maximizeMode: 0,
        onAllDesktops: false,
        managed: true,
        wantsInput: true,
        transient: false,
        modal: false,
        transientFor: null,
        role: null,
        appId: "example.app",
        // GNOME truth: ProcessId unavailable, rewritten null here
        // (the fixture witness carries a foreign pid on purpose).
        processId: null,
        class: "Example",
        title,
        windowType: "normal",
    });
    return {
        screens: fixture.screens.map((screen) => ({
            out: screen.out,
            full: { x: screen.full[0], y: screen.full[1], w: screen.full[2], h: screen.full[3] },
            work: { x: screen.work[0], y: screen.work[1], w: screen.work[2], h: screen.work[3] },
            complete: screen.complete,
            scale: screen.scale,
            manufacturer: screen.identity.manufacturer,
            model: screen.identity.model,
            serial: screen.identity.serial,
            connector: screen.identity.connector,
        })),
        windows: closedWinB
            ? [windowFact("win-a", "Primary window", 8)]
            : [windowFact("win-a", "Primary window", 8), windowFact("win-b", "Second window", 820)],
        closed: closedWinB ? ["win-b"] : [],
        native: fixture.native.map((row) => ({
            out: row.out,
            order: primaryRoster.order,
            current: primaryRoster.current,
            occupancy: primaryRoster.order.map((native) => ({ native, count: null })),
        })),
        hostOwned: true,
        focusedGlobal: "win-a",
        foregroundKnown: true,
        complete: true,
        gesture: false,
        cursor: null,
        cursorHit: null,
        primary: "out-a",
        actionForeground: "win-a",
        actionCached: null,
        actionOutputs: ["out-a"],
        presentation: {
            foreground: "win-a",
            moveWindow: "",
            hiddenWorkspace: false,
            chordHeld: false,
            pagerOrder: ["native-a2"],
            pagerFrames: [{ win: "win-a", live: { x: 0, y: 0, w: 800, h: 600 } }],
        },
        witness: null,
        creationAttempts: [],
        frameAttempts: [],
        memberAttempts: [],
        viewAttempts: [],
        stateAttempts: [],
        focusFeedbacks: [],
        intentRecords: [],
        focusChanges: null,
    };
}

// Under primary-only, the secondary row carries the primary's
// active-workspace proxy and sticky null, not a reported false pin.
function ambiguousStickyReportInput(): WorldReportV4Input {
    const base = reportInput();
    const primaryWin = base.windows[0] as WorldReportV4Input["windows"][number];
    return {
        ...base,
        screens: [
            ...base.screens,
            {
                out: "out-b",
                full: { x: 1920, y: 0, w: 1920, h: 1080 },
                work: { x: 1920, y: 0, w: 1920, h: 1040 },
                complete: true,
                scale: 1,
                manufacturer: null,
                model: null,
                serial: null,
                connector: null,
            },
        ],
        windows: [
            primaryWin,
            {
                ...primaryWin,
                win: "win-b",
                out: "out-b",
                rectV4: { ...primaryWin.rectV4, x: 1920 },
                onAllDesktops: null,
                title: "Secondary",
            },
        ],
        native: [
            ...base.native,
            {
                out: "out-b",
                order: ["native-a"],
                current: "native-a",
                occupancy: [{ native: "native-a", count: 1 }],
            },
        ],
        primary: "out-a",
        actionOutputs: ["out-a", "out-b"],
        presentation: {
            ...base.presentation,
            pagerOrder: ["win-a", "win-b"],
            pagerFrames: [
                { win: "win-a", live: { x: 0, y: 0, w: 800, h: 600 } },
                { win: "win-b", live: { x: 1920, y: 0, w: 800, h: 600 } },
            ],
        },
        complete: true,
    };
}

// Empty-secondary producer shape: no native desktops, no current,
// no occupancy on the secondary output. The broker adopts one
// logical workspace for it, born unbound.
const EMPTY_SECONDARY_NATIVE: WorldReportV4Input["native"][number] = {
    out: "out-b",
    order: [],
    current: "",
    occupancy: [],
};
const SECONDARY_FULL = { x: 2048, y: 72, w: 1920, h: 1080 };

// Two-output report with win-a homed and focused on the primary;
// the secondary native row is caller-shaped (empty at adoption,
// the landed primary proxy after a send). Arrival overrides ride
// the same shape so queued and inline sends share one fixture.
function twoOutputReport(
    secondaryNative: WorldReportV4Input["native"][number],
    extra: Partial<Pick<WorldReportV4Input, "windows" | "memberAttempts" | "focusFeedbacks" | "focusedGlobal" | "foregroundKnown" | "focusChanges">> = {},
): WorldReportV4Input {
    const base = reportInput();
    const winA = base.windows[0] as WorldReportV4Input["windows"][number];
    return {
        ...base,
        screens: [
            ...base.screens.map((screen) => ({
                ...screen,
                full: { x: 0, y: 0, w: 2048, h: 1152 },
                work: { x: 0, y: 0, w: 2048, h: 1112 },
                scale: 1.25,
            })),
            {
                out: "out-b",
                full: SECONDARY_FULL,
                work: { ...SECONDARY_FULL, h: 1040 },
                complete: true,
                scale: 1,
                manufacturer: null,
                model: null,
                serial: null,
                connector: null,
            },
        ],
        windows: extra.windows ?? [winA],
        native: [base.native[0] as WorldReportV4Input["native"][number], secondaryNative],
        primary: "out-a",
        actionOutputs: ["out-a", "out-b"],
        memberAttempts: extra.memberAttempts ?? base.memberAttempts,
        ...(extra.focusFeedbacks !== undefined ? { focusFeedbacks: extra.focusFeedbacks } : {}),
        ...(extra.focusedGlobal !== undefined ? { focusedGlobal: extra.focusedGlobal } : {}),
        ...(extra.foregroundKnown !== undefined ? { foregroundKnown: extra.foregroundKnown } : {}),
        ...(extra.focusChanges !== undefined ? { focusChanges: extra.focusChanges } : {}),
    };
}

// Complete unscoped primary-only source-retirement variant over
// the three-native primary roster. The secondary singleton is the
// current primary native: meta_window_get_workspace() returns the
// active workspace for an on-all-workspaces window, and the
// secondary window is on all workspaces (sticky null on the static
// secondary). Occupancy counts ordinary windows by their reported
// native home on each output.
function sourceRetireReport(
    phase: "source" | "destination",
    memberAttempts: WorldReportV4Input["memberAttempts"] = [],
    focusFeedbacks: WorldReportV4Input["focusFeedbacks"] = [],
    focusChanges: WorldReportV4Input["focusChanges"] = null,
): WorldReportV4Input {
    const base = reportInput();
    const winA = base.windows[0] as WorldReportV4Input["windows"][number];
    const moverNative = phase === "source" ? "native-a2" : "native-a3";
    const secondaryNative = {
        out: "out-b",
        order: [moverNative],
        current: moverNative,
        occupancy: [{ native: moverNative, count: 1 }],
    };
    const windows = [
        { ...winA, nativeWsV4: moverNative, rectV4: { x: 8, y: 8, w: 800, h: 600 } },
        { ...winA, win: "win-dest", nativeWsV4: "native-a3", rectV4: { x: 820, y: 8, w: 800, h: 600 }, title: "Destination occupant", hidden: phase === "source" },
        {
            ...winA, win: "win-b", out: "out-b", nativeWsV4: moverNative,
            rectV4: { x: SECONDARY_FULL.x + 8, y: SECONDARY_FULL.y + 8, w: 800, h: 600 },
            onAllDesktops: null, title: "Secondary sticky window",
        },
    ];
    const counts = new Map<string, number>();
    for (const row of windows) {
        if (row.out === "out-a" && row.nativeWsV4 !== null) {
            counts.set(row.nativeWsV4, (counts.get(row.nativeWsV4) ?? 0) + 1);
        }
    }
    const primaryNative = {
        out: "out-a",
        order: ["native-a1", "native-a2", "native-a3"],
        current: moverNative,
        occupancy: ["native-a1", "native-a2", "native-a3"].map((native) => ({ native, count: counts.get(native) ?? 0 })),
    };
    const foreground = phase === "destination" ? "" : "win-a";
    return {
        ...twoOutputReport(secondaryNative, {
            windows,
            memberAttempts,
            focusFeedbacks,
            focusedGlobal: foreground,
            foregroundKnown: phase === "destination" ? false : true,
            focusChanges,
        }),
        native: [primaryNative, secondaryNative],
        focusedGlobal: foreground,
        actionForeground: phase === "destination" ? null : "win-a",
        presentation: {
            foreground,
            moveWindow: "",
            hiddenWorkspace: false,
            chordHeld: false,
            pagerOrder: ["win-a", "win-dest", "win-b"],
            pagerFrames: [
                { win: "win-a", live: { x: 8, y: 8, w: 800, h: 600 } },
                { win: "win-dest", live: { x: 820, y: 8, w: 800, h: 600 } },
                { win: "win-b", live: { x: SECONDARY_FULL.x + 8, y: SECONDARY_FULL.y + 8, w: 800, h: 600 } },
            ],
        },
    };
}

describe("gnome v4 conformance (broker_world_eval)", () => {
    it("pins the ProcessId declaration fence locally without sending", () => {
        assert.equal(checkGnomeProcessIdDeclarations(IDENTITY, capabilities()), true);
        assert.equal(
            checkGnomeProcessIdDeclarations({ appId: null, executable: null, processId: "1234" }, capabilities()),
            false,
        );
        assert.equal(
            checkGnomeProcessIdDeclarations(IDENTITY, capabilities({ unavailableFacts: [] })),
            false,
        );
        assert.equal(
            checkGnomeProcessIdDeclarations(IDENTITY, capabilities({ unavailableFacts: ["processId"] })),
            false,
            "null executable without declared unavailability refuses",
        );
    });

    it("encodes output-arm arrival brackets and keeps legacy native spelling", () => {
        const sample = {
            obs: "2",
            lifetimeMatched: true,
            visible: true,
            suppressionOwned: false,
            minimized: false,
            hostHidden: false,
        };
        const feedback = (
            arrival: NonNullable<WorldReportV4Input["focusFeedbacks"]>,
        ): WorldReportV4Input => ({
            ...reportInput(),
            hostOwned: false,
            focusFeedbacks: arrival,
        });
        const row = (bracket: Record<string, unknown>) => [{
            id: "fb-out-arm",
            target: "win-a",
            rev: "1",
            disposition: { kind: "called", setter: "accepted" },
            reason: "",
            pre: null,
            post: "win-a",
            foregroundProven: true,
            arrival: [bracket],
            attemptMs: "7",
        }];
        const base = {
            win: "win-a",
            obs: "2",
            before: sample,
            frame: [8, 8, 800, 600],
            after: sample,
        };
        // Output arm (hostOwned:false hosts): rides out, never home.
        const outputInner = buildWorldReportV4InnerJson(feedback(
            row({ ...base, kind: "output", out: "out-a", home: null }) as never,
        ));
        assert.ok(outputInner !== null, "output-arm bracket encodes");
        assert.ok(outputInner.includes('"kind":"output","out":"out-a"'));
        assert.ok(!outputInner.includes('"home":{'), "output arm rides no home payload");
        const unreadableInner = buildWorldReportV4InnerJson(feedback(
            row({ ...base, kind: "output", out: null, home: null }) as never,
        ));
        assert.ok(unreadableInner !== null);
        assert.ok(unreadableInner.includes('"kind":"output","out":null'));
        // Legacy native spelling is byte-identical: kind native + home.
        const nativeInner = buildWorldReportV4InnerJson(feedback(
            row({ ...base, home: { out: "out-a", ws: "native-a" } }) as never,
        ));
        assert.ok(nativeInner !== null);
        assert.ok(nativeInner.includes(
            '"kind":"native","home":{"kind":"native","out":"out-a","ws":"native-a"}',
        ));
        // Arm/payload contradictions fail closed.
        assert.equal(buildWorldReportV4InnerJson(feedback(
            row({ ...base, kind: "output", out: "out-a", home: { out: "out-a", ws: "native-a" } }) as never,
        )), null, "output arm with a home payload fails closed");
        assert.equal(buildWorldReportV4InnerJson(feedback(
            row({ ...base, kind: "native", out: "out-a", home: null }) as never,
        )), null, "native arm with an out payload fails closed");
        assert.equal(buildWorldReportV4InnerJson(feedback(
            row({ ...base, out: "out-a", home: null }) as never,
        )), null, "out payload without kind output fails closed");
    });

    it("handshakes, applies settings, and captures a complete report", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            assert.ok(!inner.includes("nativeGesture"), "GNOME reports never carry KWin raw lanes");
            assert.ok(!inner.includes("cursorWindow"));
            assert.ok(!inner.includes("nativeInvalidWitness"));
            assert.ok(inner.includes('"processId":null'));
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
                assert.ok(isOpaqueId(cap.value.reply.gen));
                assert.equal(cap.value.reply.source !== "", true);
                assert.equal(cap.value.staleReply, false);
                assert.equal(client.brokerClock, cap.value.clock);
                assert.ok(cap.value.reply.windows.length >= 1);
            }
        } finally {
            await transport.close();
        }
    });

    it("captures a just-spawned window whose frame is not yet carried-valid", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const input = reportInput();
            const win = input.windows[0]!;
            const zeroRect = { x: 0, y: 0, w: 0, h: 0 };
            const zeroInput: WorldReportV4Input = {
                ...input,
                windows: [{ ...win, rectV4: zeroRect }],
                presentation: {
                    ...input.presentation,
                    pagerFrames: [{ win: "win-a", live: zeroRect }],
                },
                witness: { win: "win-a", obs: "1", frame: [40000, 0, 10, 10], foreground: "win-a" },
            };
            const inner = buildWorldReportV4InnerJson(zeroInput);
            assert.ok(inner !== null, "zero-frame input still encodes (fact row holds, presentation nulls)");
            assert.ok(inner.includes('"frame":null'), `foreground frame nulls: ${inner.slice(0, 400)}`);
            assert.ok(inner.includes('"live":null'), "pager live nulls for an uncarried frame");
            assert.ok(inner.includes('"witness":null'), "out-of-bounds witness suppressed, not emitted");
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
            }
            // Non-integer components keep failing closed (whole report
            // refused), never spelling null: only integer-but-uncarried
            // rects take the null lanes above.
            const nonIntLive: WorldReportV4Input = {
                ...input,
                presentation: {
                    ...input.presentation,
                    pagerFrames: [{ win: "win-a", live: { x: 0, y: 0, w: -1.5, h: 600 } }],
                },
            };
            assert.equal(buildWorldReportV4InnerJson(nonIntLive), null, "non-integer out-of-bounds pager live fails closed");
            const nanWitness: WorldReportV4Input = {
                ...input,
                witness: { win: "win-a", obs: "1", frame: [10, 40, Number.NaN, 600], foreground: "win-a" },
            };
            assert.equal(buildWorldReportV4InnerJson(nanWitness), null, "NaN witness frame fails closed");
            const nanForeground: WorldReportV4Input = {
                ...input,
                windows: [{ ...win, rectV4: { x: 0, y: 0, w: 800, h: Number.NaN } }],
            };
            assert.equal(buildWorldReportV4InnerJson(nanForeground), null, "NaN foreground rect fails closed");
        } finally {
            await transport.close();
        }
    });

    // F6: a frame attempt whose immediate readback is a zero native
    // rect must ride readback:null through the real broker decoder,
    // never the uncarried tuple the strict decode refuses whole.
    it("captures an uncarried frame readback through the real broker decoder", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const manager = new FakeManager(1);
            const win = new FakeWindow(
                1,
                "org.example.App",
                { x: 0, y: 0, width: 100, height: 100 },
                manager.workspaces[0] as WorkspaceLike,
            );
            const windows = new Map<string, WindowLike>([["win-a", win]]);
            const origFrame = win.get_frame_rect.bind(win);
            win.get_frame_rect = (): { x: number; y: number; width: number; height: number } => ({ x: 0, y: 0, width: 0, height: 0 });
            let frames: WorldFrameAttempt[];
            try {
                const outcome = applyWorldReply(
                    applyHost({ windows, focused: null, scope: [] }),
                    replyShell([{
                        win: "win-a", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
                        frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                        visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
                    }]),
                    new Map([["win-a", observedFact("win-a", { x: 0, y: 0, w: 100, h: 100 })]]),
                    false,
                );
                frames = outcome.frames;
            } finally {
                win.get_frame_rect = origFrame;
            }
            assert.equal(frames.length, 1);
            assert.equal(frames[0]?.readback, null, "zero readback nulls at the producer");
            const inner = buildWorldReportV4InnerJson({ ...reportInput(), frameAttempts: frames });
            assert.ok(inner !== null);
            assert.ok(inner.includes('"readback":null'), "unreadable readback rides null on the wire");
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
            }
        } finally {
            await transport.close();
        }
    });

    it("writes the retained sticky float placement on the fresh post-stick reply", async () => {
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const client = await boundClient(transport);
            // Nonzero-offset work area: the placement centre below is
            // checked against this area, never a zero-origin fallback.
            const work = { x: 100, y: 50, w: 1920, h: 1040 };
            const homeRect = { x: 108, y: 58, w: 800, h: 600 };
            const reportFor = (
                sticky: boolean,
                rect: { x: number; y: number; w: number; h: number },
                extra: {
                    readonly frameAttempts?: WorldReportV4Input["frameAttempts"];
                    readonly stateAttempts?: WorldReportV4Input["stateAttempts"];
                } = {},
            ): WorldReportV4Input => {
                const base = reportInput();
                const win0 = base.windows[0] as WorldReportV4Input["windows"][number];
                return {
                    ...base,
                    screens: base.screens.map((screen) => ({
                        ...screen,
                        full: { x: work.x, y: work.y, w: 1920, h: 1080 },
                        work,
                    })),
                    windows: [{ ...win0, rectV4: rect, onAllDesktops: sticky }],
                    primary: "out-a",
                    presentation: {
                        ...base.presentation,
                        pagerOrder: ["win-a"],
                        pagerFrames: [{ win: "win-a", live: rect }],
                    },
                    ...(extra.frameAttempts !== undefined ? { frameAttempts: extra.frameAttempts } : {}),
                    ...(extra.stateAttempts !== undefined ? { stateAttempts: extra.stateAttempts } : {}),
                };
            };

            // Fake shell window homed on the sole native workspace.
            // Modelling Mutter truthfully: stick() records the
            // on-all-workspaces pin the effective-sticky read sees,
            // and that pin keeps the home read on the active (only)
            // workspace, so the raw native home stays "native-a".
            const manager = new FakeManager(1);
            const win = new FakeWindow(
                1,
                "org.example.App",
                { x: homeRect.x, y: homeRect.y, width: homeRect.w, height: homeRect.h },
                manager.workspaces[0] as WorkspaceLike,
            );
            win.stick = () => {
                win.stickCalls += 1;
                win.onAllWorkspaces = true;
            };
            const windows = new Map<string, WindowLike>([["win-a", win]]);
            const host = applyHost({
                windows,
                focused: "win-a",
                scope: [],
                liveSticky: (w) => w.is_on_all_workspaces() === true || w.is_always_on_all_workspaces() === true,
                liveMembership: () => ({ out: "out-a", ws: "native-a" }),
            });
            const observedFor = (
                sticky: boolean,
                rect: { x: number; y: number; w: number; h: number },
            ) => new Map([["win-a", {
                ...observedFact("win-a", rect),
                out: "out-a",
                nativeWs: "native-a",
                alwaysOnAllWorkspaces: sticky, fullScreenable: true,
            }]]);

            const bootInner = buildWorldReportV4InnerJson(reportFor(false, homeRect));
            assert.ok(bootInner !== null);
            const bootCap = await client.capture(bootInner);
            assert.equal(bootCap.status, "ok", JSON.stringify(bootCap));
            if (bootCap.status !== "ok") {
                return;
            }

            // ToggleSticky on the tiled window: real broker reply
            // carries the sticky state target plus the retained
            // float-placement frame (untouched authority, one-shot op).
            const dispatchInner = buildWorldReportV4InnerJson(reportFor(false, homeRect));
            assert.ok(dispatchInner !== null);
            const cap1 = await client.capture(dispatchInner, { inlineCommands: [cmdToggleSticky("win-a")] });
            assert.equal(cap1.status, "ok", JSON.stringify(cap1));
            if (cap1.status !== "ok") {
                return;
            }
            const reply1 = cap1.value.reply;
            assert.equal(reply1.inlineResults?.[0]?.outcome, "ready", JSON.stringify(reply1.inlineResults));
            const row1 = reply1.windows.find((w) => w.win === "win-a");
            assert.ok(row1 !== undefined, JSON.stringify(reply1.windows));
            assert.equal(row1.frame_auth, "untouched", JSON.stringify(row1));
            assert.notEqual(row1.frame_op, "", JSON.stringify(row1));
            assert.ok(row1.frame !== null, JSON.stringify(row1));
            assert.equal(row1.floating, true, JSON.stringify(row1));
            assert.ok(
                row1.state.some((s) => s.property === "sticky" && s.value === true && s.auth === "controlled"),
                JSON.stringify(row1.state),
            );
            assert.ok(
                Math.abs(2 * row1.frame[0] + row1.frame[2] - (2 * work.x + work.w)) <= 1,
                `placement centred on the offset work area: ${JSON.stringify(row1.frame)}`,
            );
            assert.ok(
                Math.abs(2 * row1.frame[1] + row1.frame[3] - (2 * work.y + work.h)) <= 1,
                `placement centred on the offset work area: ${JSON.stringify(row1.frame)}`,
            );

            // Same reply: the known sticky setter spends this reply's
            // frame permission deliberately, so nothing moves yet.
            const outcome1 = applyWorldReply(host, reply1, observedFor(false, homeRect), false);
            assert.equal(win.stickCalls, 1);
            assert.equal(outcome1.states.length, 1, JSON.stringify(outcome1.states));
            assert.equal(outcome1.states[0]?.property, "sticky");
            assert.equal(outcome1.states[0]?.target, true);
            assert.equal(outcome1.states[0]?.post, true, JSON.stringify(outcome1.states));
            assert.equal(outcome1.frames.length, 0, "stateSpent voids the same-reply frame");
            assert.equal(win.moveCalls.length, 0);

            // Fresh post-stick capture (window now reports sticky,
            // frame still at home, state attempt ridden along): the
            // broker retains frame/op under untouched authority.
            const postInner = buildWorldReportV4InnerJson(reportFor(true, homeRect, { stateAttempts: outcome1.states }));
            assert.ok(postInner !== null);
            const cap2 = await client.capture(postInner);
            assert.equal(cap2.status, "ok", JSON.stringify(cap2));
            if (cap2.status !== "ok") {
                return;
            }
            const reply2 = cap2.value.reply;
            const row2 = reply2.windows.find((w) => w.win === "win-a");
            assert.ok(row2 !== undefined, JSON.stringify(reply2.windows));
            assert.equal(row2.frame_auth, "untouched", JSON.stringify(row2));
            assert.equal(row2.frame_op, row1.frame_op, JSON.stringify(row2));
            assert.deepEqual(row2.frame, row1.frame, JSON.stringify(row2));
            assert.equal(row2.frame_hold, "", JSON.stringify(row2));

            // The explicit untouched operation must now write the
            // exact retained frame once and report the correlated
            // float-placement attempt.
            const outcome2 = applyWorldReply(host, reply2, observedFor(true, homeRect), false);
            assert.equal(
                win.moveCalls.length,
                1,
                `untouched float-placement must move_resize_frame: frames=${JSON.stringify(outcome2.frames)} vetoes=${JSON.stringify(outcome2.states)} row=${JSON.stringify(row2)}`,
            );
            assert.deepEqual(win.moveCalls[0], [false, ...(row2.frame as readonly number[])]);
            assert.equal(outcome2.frames.length, 1, JSON.stringify(outcome2.frames));
            assert.deepEqual(outcome2.frames[0]?.target, row2.frame);
            assert.deepEqual(outcome2.frames[0]?.purpose, {
                kind: "float-placement",
                op: row2.frame_op,
                pre: [homeRect.x, homeRect.y, homeRect.w, homeRect.h],
            });
            assert.equal(outcome2.frames[0]?.disposition.setter, "accepted");

            // Follow-up at the landed frame with the correlated
            // attempt: the token settles and nothing writes again.
            const target = row2.frame as readonly [number, number, number, number];
            const targetRect = { x: target[0], y: target[1], w: target[2], h: target[3] };
            const settledInner = buildWorldReportV4InnerJson(reportFor(true, targetRect, { frameAttempts: outcome2.frames }));
            assert.ok(settledInner !== null);
            const cap3 = await client.capture(settledInner);
            assert.equal(cap3.status, "ok", JSON.stringify(cap3));
            if (cap3.status !== "ok") {
                return;
            }
            const row3 = cap3.value.reply.windows.find((w) => w.win === "win-a");
            assert.ok(row3 !== undefined, JSON.stringify(cap3.value.reply.windows));
            assert.equal(row3.frame_op, "", `settled token never re-drives: ${JSON.stringify(row3)}`);
            const outcome3 = applyWorldReply(host, cap3.value.reply, observedFor(true, targetRect), false);
            assert.equal(outcome3.frames.length, 0, JSON.stringify(outcome3.frames));
            assert.equal(win.moveCalls.length, 1, "settled follow-up writes nothing more");
            assert.equal(win.stickCalls, 1);
        } finally {
            await transport.close();
        }
    });
    it("retires a silently dropped or throwing sole-close clear against the real broker, then an implicit shortcut acts on the live window", async () => {
        // Real-broker sole-close clear lane: closing the focused
        // win-a leaves ordinary host fallback win-b focused, so the
        // broker mints a positive-close clear. The production
        // setter path (compat bracket over a fake display, shell-host
        // wrapper semantics) either silently drops the unset - the
        // same window still reads focused, so compat refuses - or
        // throws, which the wrapper turns into the same refusal.
        // The actual refused feedback must retire the clear in the
        // broker (no re-emission on the next capture), and the next
        // implicit (currentFocus) shortcut must target win-b, the
        // window actually focused.
        for (const variant of ["noop", "throw"] as const) {
            const transport = BrokerEvalTransport.start("gnome");
            try {
                const client = await boundClient(transport);
                const base = reportInput();
                const winA = base.windows[0] as WorldReportV4Input["windows"][number];
                const screenB = {
                    out: "out-b",
                    full: { x: 1920, y: 0, w: 1920, h: 1080 },
                    work: { x: 1920, y: 0, w: 1920, h: 1040 },
                    complete: true, scale: 1,
                    manufacturer: null, model: null, serial: null, connector: null,
                };
                const twoOutputReport = (over: {
                    readonly windows: WorldReportV4Input["windows"];
                    readonly closed: string[];
                    readonly focused: string;
                    readonly focusFeedbacks?: WorldReportV4Input["focusFeedbacks"];
                }): WorldReportV4Input => ({
                    ...base,
                    screens: [(base.screens[0] as WorldReportV4Input["screens"][number]), screenB],
                    windows: over.windows,
                    closed: over.closed,
                    native: [
                        { out: "out-a", order: ["native-a"], current: "native-a", occupancy: [{ native: "native-a", count: 1 }] },
                        { out: "out-b", order: ["native-b"], current: "native-b", occupancy: [{ native: "native-b", count: 1 }] },
                    ],
                    focusedGlobal: over.focused,
                    actionForeground: over.focused,
                    actionOutputs: ["out-a", "out-b"],
                    presentation: {
                        ...base.presentation,
                        foreground: over.focused,
                        pagerOrder: ["native-a", "native-b"],
                        pagerFrames: over.windows.map((w) => ({ win: w.win, live: { x: w.rectV4.x, y: w.rectV4.y, w: w.rectV4.w, h: w.rectV4.h } })),
                    },
                    focusFeedbacks: over.focusFeedbacks ?? [],
                });
                const winBRow = { ...winA, win: "win-b", out: "out-b", nativeWsV4: "native-b", rectV4: { x: 1928, y: 8, w: 800, h: 600 } };
                const capture = async (label: string, input: WorldReportV4Input, commands?: Parameters<typeof client.capture>[1]) => {
                    const inner = buildWorldReportV4InnerJson(input);
                    assert.ok(inner !== null, `${variant}/${label} report encodes`);
                    const cap = commands === undefined ? await client.capture(inner) : await client.capture(inner, commands);
                    assert.equal(cap.status, "ok", `${variant}/${label}: ${JSON.stringify(cap)}`);
                    if (cap.status !== "ok") {
                        throw new Error(`${variant}/${label}`);
                    }
                    return cap.value.reply;
                };

                const boot = await capture("boot", twoOutputReport({
                    windows: [
                        { ...winA, out: "out-a", nativeWsV4: "native-a" },
                        winBRow,
                    ],
                    closed: [], focused: "win-a",
                }));
                assert.equal(boot.focusRequest, null, `${variant}: boot mints no clear`);

                const closedReply = await capture("close", twoOutputReport({
                    windows: [winBRow],
                    closed: ["win-a"], focused: "win-b",
                }));
                const request = closedReply.focusRequest;
                assert.ok(request !== null && request.kind === "clear", `${variant}: sole close mints the real core clear: ${JSON.stringify(request)}`);
                assert.equal(request.cause, "positive-close");
                assert.equal(request.out, "out-a");

                // Production setter path over the fake display: the
                // native unset is a silent no-op (or throws), so the
                // live fallback window stays focused.
                const manager = new FakeManager(1);
                const winB = new FakeWindow(2, "org.example.App", { x: 1928, y: 8, width: 800, height: 600 }, manager.workspaces[0] as WorkspaceLike);
                const display = new FakeDisplay(manager, [winB], winB);
                let unsetCalls = 0;
                display.unset_input_focus = (): void => {
                    unsetCalls += 1;
                    if (variant === "throw") {
                        throw new Error("unset refused");
                    }
                };
                const windows = new Map<string, WindowLike>([["win-b", winB]]);
                const host = {
                    ...applyHost({
                        windows, focused: "win-b", scope: [],
                        liveView: { out: "out-a", ws: "native-a" }, primaryOut: "out-a",
                    }),
                    unsetInputFocus: (): boolean => {
                        try {
                            return compatUnsetInputFocus(display, 42);
                        } catch (error) {
                            void error;
                            return false;
                        }
                    },
                };
                const outcome = applyWorldReply(
                    host, closedReply,
                    new Map([["win-b", observedFact("win-b", { x: 1928, y: 8, w: 800, h: 600 })]]),
                    false, "win-b",
                );
                assert.equal(unsetCalls, 1, `${variant}: the native unset ran exactly once`);
                assert.equal(display.focus, winB, `${variant}: the actual fallback window is still focused`);
                const feedback = outcome.focusFeedback;
                assert.ok(feedback !== null, `${variant}: clear feedback is produced`);
                assert.equal(feedback.id, request.id);
                assert.equal(feedback.rev, request.rev);
                assert.equal(feedback.target, null);
                assert.deepEqual(feedback.disposition, { kind: "called", setter: "refused" });
                if (!("reason" in feedback)) {
                    assert.fail(`${variant}: expected a called feedback row: ${JSON.stringify(feedback)}`);
                }
                assert.equal(feedback.reason, "native-refused");
                assert.equal(feedback.pre, "win-b");
                assert.equal(feedback.post, "win-b");
                assert.equal(feedback.foregroundProven, false);

                const settled = await capture("settled", twoOutputReport({
                    windows: [winBRow],
                    closed: [], focused: "win-b",
                    focusFeedbacks: [feedback],
                }));
                assert.equal(settled.focusRequest, null, `${variant}: refused feedback retires the clear, no re-emission: ${JSON.stringify(settled.focusRequest)}`);

                const implicit: WorldCommand = { op: "toggle-maximize", win: { currentFocus: true } };
                const acted = await capture("implicit", twoOutputReport({
                    windows: [winBRow],
                    closed: [], focused: "win-b",
                }), { inlineCommands: [implicit] });
                assert.equal(acted.inlineResults?.[0]?.outcome, "ready", `${variant}: implicit shortcut dispatches: ${JSON.stringify(acted.inlineResults)}`);
                const actedRow = acted.windows.find((w) => w.win === "win-b");
                assert.ok(
                    actedRow?.state.some((s) => s.property === "maximized"),
                    `${variant}: implicit shortcut targets the live win-b: ${JSON.stringify(actedRow?.state)}`,
                );
            } finally {
                await transport.close();
            }
        }
    });

    it("redelivers exact bytes after transport loss without re-execution", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            // Simulate a lost reply: swallow the first DescribeWorld
            // response transport-side by killing the waiter, then resend
            // the exact retained bytes through the client.
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok");
            const sentBefore = transport.sent.length;
            assert.ok(sentBefore >= 3);
            // Direct exact replay against the broker: identical reply.
            const envelope = transport.sent[sentBefore - 1]?.payload ?? "";
            const replay = await transport.call("DescribeWorld", envelope);
            const direct = JSON.parse(replay) as Record<string, unknown>;
            assert.equal(direct["outcome"], undefined);
            assert.equal(direct["ready"], true);
            assert.equal(direct["source"], JSON.parse(envelope)["source"]);
        } finally {
            await transport.close();
        }
    });

    it("refuses a capture below the latest noted invalidation, then accepts a fresh one", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            assert.equal(client.noteNativeInvalid("3"), true);
            assert.equal(client.noteNativeInvalid("3"), false, "stale callback ignored");
            assert.equal(client.noteNativeInvalid("2"), false);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            const tooOld = await client.capture(inner, { nativeInvalid: "2" });
            assert.equal(tooOld.status, "transport");
            const fresh = await client.capture(inner, { nativeInvalid: "3" });
            assert.equal(fresh.status, "ok", JSON.stringify(fresh));
        } finally {
            await transport.close();
        }
    });

    it("carries inline commands positionally (1-RTT batch)", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            const commands: WorldCommand[] = [cmdToggleMaximize("win-a") as WorldCommand];
            const cap = await client.capture(inner, { inlineCommands: commands });
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.ok(Array.isArray(cap.value.reply.inlineResults));
                assert.equal(cap.value.reply.inlineResults?.length, 1);
            }
        } finally {
            await transport.close();
        }
    });

    it("fails closed on generation mismatch without retaining authority", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const firstGen = client.generation;
            assert.ok(firstGen !== null);
            // A second handshake under a new adapter lifetime rotates
            // the broker generation; the old client must refuse.
            const other = clientFor(transport);
            const hs2 = await other.handshake();
            assert.equal(hs2.status, "ok");
            assert.notEqual(other.generation, firstGen);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            const stale = await client.capture(inner);
            assert.equal(stale.status, "rejected", JSON.stringify(stale));
            assert.equal(client.bound, false, "generation mismatch drops binding");
        } finally {
            await transport.close();
        }
    });

    it("rebinds capabilities onto a fresh adapter lifetime", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const before = client.adapterId;
            client.rebindCapabilities(IDENTITY, capabilities({ nativeSelectorScope: "primary-only" }));
            assert.equal(client.bound, false);
            assert.notEqual(client.adapterId, before);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            const refused = await client.capture(inner);
            assert.equal(refused.status, "transport");
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const st = await client.settings([["gap", 8]]);
            assert.equal(st.status, "ok");
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
        } finally {
            await transport.close();
        }
    });

    it("never sends raw lanes from the GNOME producer path", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundClient(transport);
            const inner = buildWorldReportV4InnerJson(reportInput());
            assert.ok(inner !== null);
            // The producer guarantee (the broker tolerates unknown
            // inner keys, so this fence lives producer-side): the
            // shared encoder spells no KWin raw lane for GNOME, and
            // window rows carry ProcessId null.
            assert.ok(!inner.includes("nativeGesture"));
            assert.ok(!inner.includes("cursorWindow"));
            assert.ok(!inner.includes("nativeInvalidWitness"));
            assert.ok(inner.includes('"processId":null'));
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                const winA = cap.value.reply.windows.find((w) => w.win === "win-a");
                assert.ok(winA !== undefined && winA.alloc !== null, "clean producer report tiles");
            }
        } finally {
            await transport.close();
        }
    });

    it("requests hover focus only after the GNOME setting is accepted", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only" }));
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const settings = await client.settings([["focusFollowsCursor", false]]);
            assert.ok(settings.status === "ok", JSON.stringify(settings));
            assert.equal(settings.value.status, "accepted");
            assert.equal(settings.value.diagnostics.some(({ key }) => key === "focusFollowsCursor"), false);

            const capture = async (x: number, cursorHit: string) => {
                const input = fixtureReportInput(false);
                const inner = buildWorldReportV4InnerJson({ ...input, rawLanes: undefined, cursor: { x, y: 20 }, cursorHit });
                assert.ok(inner !== null);
                const result = await client.capture(inner);
                assert.ok(result.status === "ok", JSON.stringify(result));
                assert.equal(result.value.reply.ready, true);
                return result.value.reply.focusRequest;
            };

            await capture(20, "win-a");
            assert.equal(await capture(840, "win-b"), null);
            const enabled = await client.settings([["focusFollowsCursor", true]]);
            assert.ok(enabled.status === "ok", JSON.stringify(enabled));
            assert.equal(enabled.value.status, "accepted");
            assert.equal(enabled.value.diagnostics.some(({ key }) => key === "focusFollowsCursor"), false);
            await capture(20, "win-a");
            const hover = await capture(840, "win-b");
            assert.equal(hover?.kind === "window" ? hover.target : undefined, "win-b");
            assert.equal(hover?.cause, "focus-follows-cursor");
        } finally {
            await transport.close();
        }
    });

    it("tiles both the primary and the static secondary without writing the unobservable pin", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only" }));
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const st = await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]]);
            assert.equal(st.status, "ok", JSON.stringify(st));

            const inner = buildWorldReportV4InnerJson(ambiguousStickyReportInput());
            assert.ok(inner !== null);
            assert.ok(inner.includes('"win":"win-b"'), "null-sticky row rides, never dropped");
            assert.ok(inner.includes('"sticky":null'), "ambiguous sticky encodes null");
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status !== "ok") {
                return;
            }
            assert.equal(cap.value.reply.ready, true, "readiness latches on complete inventory");
            const primary = cap.value.reply.windows.find((w) => w.win === "win-a");
            assert.ok(primary !== undefined && primary.frame_auth === "controlled" && primary.frame_hold === "", "primary window tiles");
            assert.ok(primary !== undefined && primary.frame !== null);
            const secondary = cap.value.reply.windows.find((w) => w.win === "win-b");
            assert.ok(secondary?.frame_auth === "controlled" && secondary.frame_hold === "", "secondary window tiles");
            assert.ok(secondary.frame !== null && secondary.frame[0] >= 1920, "secondary frame stays on its output");
            assert.equal(cap.value.reply.transfers.some((t) => t.kind === "window" && t.win === "win-b"), false, "no transfer needed for an existing secondary member");
            assert.equal((secondary.state ?? []).some((s) => s.property === "sticky"), false, "no sticky write for ambiguous row");
        } finally {
            await transport.close();
        }
    });

    it("tiles two fixture windows disjointly and reflows the survivor on close", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only" }));
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const st = await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]]);
            assert.equal(st.status, "ok", JSON.stringify(st));

            const inner = buildWorldReportV4InnerJson(fixtureReportInput(false));
            assert.ok(inner !== null);
            assert.ok(inner.includes('"processId":null'), "fixture foreign pid rewritten to GNOME null");
            const cap1 = await client.capture(inner);
            assert.equal(cap1.status, "ok", JSON.stringify(cap1));
            assert.equal(cap1.status, "ok");
            if (cap1.status !== "ok") {
                return;
            }
            const frameOf = (reply: typeof cap1.value.reply, win: string): [number, number, number, number] | null => {
                const row = reply.windows.find((w) => w.win === win);
                return row?.frame_auth === "controlled" && row.frame_hold === "" ? row.frame : null;
            };
            const a1 = frameOf(cap1.value.reply, "win-a");
            const b1 = frameOf(cap1.value.reply, "win-b");
            assert.ok(a1 !== null, "win-a receives a tiling target");
            assert.ok(b1 !== null, "win-b receives a tiling target");
            const [ax, ay, aw, ah] = a1 as [number, number, number, number];
            const [bx, by, bw, bh] = b1 as [number, number, number, number];
            const overlap = ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah;
            assert.equal(overlap, false, "the two tiling targets do not overlap");

            const inner2 = buildWorldReportV4InnerJson(fixtureReportInput(true));
            assert.ok(inner2 !== null);
            const cap2 = await client.capture(inner2);
            assert.equal(cap2.status, "ok", JSON.stringify(cap2));
            assert.equal(cap2.status, "ok");
            if (cap2.status !== "ok") {
                return;
            }
            assert.equal(frameOf(cap2.value.reply, "win-b"), null, "closed window carries no target");
            const a2 = frameOf(cap2.value.reply, "win-a");
            assert.ok(a2 !== null, "survivor keeps a tiling target");
            assert.notDeepEqual(a2, a1, "survivor reflows onto the freed space");
        } finally {
            await transport.close();
        }
    });

    // Shared claim-6 standalone-view fixture: a primary-only client
    // over two screens whose native rows both read
    // [native-a1, native-a2] current native-a1, a report builder
    // (attempt dispositions mapped to `setter`), and an ok-asserting
    // capture helper.
    const standaloneViewRig = async (transport: BrokerEvalTransport) => {
        const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only", nativeDynamicRoster: false }));
        const hs = await client.handshake();
        assert.equal(hs.status, "ok", JSON.stringify(hs));
        const st = await client.settings([["gap", 8], ["outer", 8]]);
        assert.equal(st.status, "ok", JSON.stringify(st));
        const viewReport = (primary: string | null, viewAttempts: WorldViewAttempt[], setter: "accepted" | "refused" | "threw" = "accepted"): WorldReportV4Input => {
            const base = reportInput();
            const winA = base.windows[0] as WorldReportV4Input["windows"][number];
            const nativeRow = (out: string) => ({
                out,
                order: ["native-a1", "native-a2"],
                current: "native-a1",
                occupancy: [{ native: "native-a1", count: 1 }, { native: "native-a2", count: null }],
            });
            return {
                ...base,
                screens: [
                    { ...(base.screens[0] as WorldReportV4Input["screens"][number]), out: "out-a" },
                    {
                        out: "out-b",
                        full: { x: 1920, y: 0, w: 1920, h: 1080 },
                        work: { x: 1920, y: 0, w: 1920, h: 1040 },
                        complete: true, scale: 1,
                        manufacturer: null, model: null, serial: null, connector: null,
                    },
                ],
                windows: [
                    { ...winA, out: "out-a", nativeWsV4: "native-a1" },
                    { ...winA, win: "win-b", out: "out-b", nativeWsV4: "native-a1", rectV4: { x: 1928, y: 8, w: 800, h: 600 } },
                ],
                native: [nativeRow("out-a"), nativeRow("out-b")],
                ...(primary === null ? {} : { primary }),
                actionOutputs: ["out-a", "out-b"],
                presentation: {
                    ...base.presentation,
                    pagerOrder: ["native-a1"],
                    pagerFrames: [
                        { win: "win-a", live: { x: 0, y: 0, w: 800, h: 600 } },
                        { win: "win-b", live: { x: 1928, y: 8, w: 800, h: 600 } },
                    ],
                },
                viewAttempts: viewAttempts.map((row) => ({ ...row, disposition: { kind: "called" as const, setter } })),
            };
        };
        const capture = async (label: string, input: WorldReportV4Input, commands?: Parameters<typeof client.capture>[1]) => {
            const inner = buildWorldReportV4InnerJson(input);
            assert.ok(inner !== null, `${label} report encodes`);
            const cap = commands === undefined ? await client.capture(inner) : await client.capture(inner, commands);
            assert.equal(cap.status, "ok", `${label}: ${JSON.stringify(cap)}`);
            if (cap.status !== "ok") {
                throw new Error(label);
            }
            return cap.value;
        };
        return { viewReport, capture };
    };

    it("hides a retained standalone view while primary authority is unproved and republishes the same op", async () => {
        // Claim 6 wire pin (real broker): a standalone view dispatched
        // on the proved primary and reported accepted-but-unlanded is
        // retained held core-side. While selector authority is
        // unproved (primary undesignated across two screens) the
        // publish lane omits the op from transfers entirely, yet
        // outputs.view still names the target - absence is a hidden
        // scope, not a settlement. Redesignating the primary
        // republishes the SAME op. The GNOME spend-once guard must
        // therefore survive the hidden replies (bridge regression).
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const { viewReport, capture } = await standaloneViewRig(transport);
            await capture("boot", viewReport("out-a", []));
            const select = cmdSelectNumbered("out-a", 2);
            assert.ok(select !== null);
            const dispatched = await capture("select", viewReport("out-a", []), { inlineCommands: [select] });
            const viewTransfer = dispatched.reply.transfers.find((t) => t.kind === "view");
            assert.ok(viewTransfer !== undefined, "select publishes a standalone view transfer");
            assert.equal(viewTransfer.out, "out-a");
            const settled = await capture("accepted-unlanded", viewReport("out-a", [{
                op: viewTransfer.op,
                out: viewTransfer.out,
                ws: viewTransfer.ws,
                disposition: { kind: "called", setter: "accepted" },
                pre: { kind: "native", out: "out-a", ws: "native-a1" },
                post: { kind: "native", out: "out-a", ws: "native-a1" },
                base: { kind: "native", out: "out-a", ws: "native-a1" },
                attemptMs: dispatched.clock,
            }]));
            const held = settled.reply.transfers.find((t) => t.op === viewTransfer.op);
            assert.ok(held !== undefined, "accepted-unlanded view op is retained");
            assert.equal(held.held, true, "unproven view op publishes held");
            const hidden = await capture("undesignated", viewReport(null, []));
            assert.equal(
                hidden.reply.transfers.some((t) => t.op === viewTransfer.op),
                false,
                "unproved authority hides the retained view op from transfers",
            );
            assert.equal(
                hidden.reply.outputs.find((o) => o.out === "out-a")?.view,
                viewTransfer.ws,
                "outputs.view still names the retained target while hidden",
            );
            // The empty-display select rides the core clear lane: the
            // hidden reply carries the explicit-command clear (the
            // local empty-display tail stays dormant while a core
            // focusRequest is present).
            assert.deepEqual(hidden.reply.focusRequest, {
                kind: "clear", id: "focus-2", rev: "2", cause: "explicit-command",
                out: "out-a", ws: "ws-2", cmdSeq: "1", afterShown: null,
            });
            const republished = await capture("redesignated", viewReport("out-a", []));
            const again = republished.reply.transfers.find((t) => t.op === viewTransfer.op);
            assert.ok(again !== undefined, "redesignation republishes the same op");
            assert.equal(again.held, true);
        } finally {
            await transport.close();
        }
    });

    it("settles a refused standalone view permanently while a threw view is retained, both reported while primary authority is unproved", async () => {
        // Claim 6 blocker premise (real broker): a refused view
        // attempt incorporated while the publish lane hides the
        // retained op (primary undesignated) settles the flight for
        // good - redesignation does not republish it and
        // outputs.view reverts. That incorporation is the death
        // proof for refused spends. A threw attempt is NOT settled
        // the same way: its outcome is unknown, the flight stays
        // retained, and redesignation republishes the same op - no
        // safe death proof exists for threw, only late landing.
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const { viewReport, capture } = await standaloneViewRig(transport);
            await capture("boot", viewReport("out-a", [], "refused"));
            const select = cmdSelectNumbered("out-a", 2);
            assert.ok(select !== null);
            const dispatched = await capture("select", viewReport("out-a", [], "refused"), { inlineCommands: [select] });
            const viewTransfer = dispatched.reply.transfers.find((t) => t.kind === "view");
            assert.ok(viewTransfer !== undefined, "select publishes a standalone view transfer");
            const refusal = (setter: "refused" | "threw"): WorldViewAttempt => ({
                op: viewTransfer.op,
                out: viewTransfer.out,
                ws: viewTransfer.ws,
                disposition: { kind: "called", setter },
                pre: { kind: "native", out: "out-a", ws: "native-a1" },
                post: { kind: "native", out: "out-a", ws: "native-a1" },
                base: { kind: "native", out: "out-a", ws: "native-a1" },
                attemptMs: dispatched.clock,
            });
            const hidden = await capture("refused-hidden", viewReport(null, [refusal("refused")], "refused"));
            assert.equal(hidden.reply.transfers.some((t) => t.op === viewTransfer.op), false, "op hidden while authority unproved");
            const back = await capture("redesignated", viewReport("out-a", [], "refused"));
            assert.equal(
                back.reply.transfers.some((t) => t.op === viewTransfer.op),
                false,
                "refused op never republishes after redesignation",
            );
            assert.notEqual(
                back.reply.outputs.find((o) => o.out === "out-a")?.view,
                viewTransfer.ws,
                "outputs.view reverts once the refusal settles the flight",
            );
            // Threw does not settle: unknown outcome, retained flight.
            const select2 = cmdSelectNumbered("out-a", 2);
            assert.ok(select2 !== null);
            const dispatched2 = await capture("select-2", viewReport("out-a", [], "threw"), { inlineCommands: [select2] });
            const viewTransfer2 = dispatched2.reply.transfers.find((t) => t.kind === "view");
            assert.ok(viewTransfer2 !== undefined, "second select publishes a fresh view op");
            const thrown: WorldViewAttempt = {
                op: viewTransfer2.op,
                out: viewTransfer2.out,
                ws: viewTransfer2.ws,
                disposition: { kind: "called", setter: "threw" },
                pre: { kind: "native", out: "out-a", ws: "native-a1" },
                post: { kind: "native", out: "out-a", ws: "native-a1" },
                base: { kind: "native", out: "out-a", ws: "native-a1" },
                attemptMs: dispatched2.clock,
            };
            await capture("threw-hidden", viewReport(null, [thrown], "threw"));
            const back2 = await capture("redesignated-2", viewReport("out-a", [], "threw"));
            assert.equal(
                back2.reply.transfers.some((t) => t.op === viewTransfer2.op),
                true,
                "threw op is retained and republishes after redesignation",
            );
            assert.equal(
                back2.reply.outputs.find((o) => o.out === "out-a")?.view,
                viewTransfer2.ws,
                "outputs.view still names the retained target after a throw",
            );
        } finally {
            await transport.close();
        }
    });

    it("adopts an empty secondary and settles its landed-proxy flight", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only" }));
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const st = await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]]);
            assert.equal(st.status, "ok", JSON.stringify(st));

            // Two outputs, one window homed on the primary. The
            // secondary projects the empty producer shape (order []
            // / current ""): no window is homed there yet.
            const emptyReport = twoOutputReport(EMPTY_SECONDARY_NATIVE);
            const withoutFocus = buildWorldReportV4InnerJson({
                ...emptyReport,
                focusedGlobal: "",
                actionForeground: null,
                presentation: { ...emptyReport.presentation, foreground: "" },
            });
            assert.ok(withoutFocus !== null);
            const cap1 = await client.capture(withoutFocus);
            assert.equal(cap1.status, "ok", JSON.stringify(cap1));
            if (cap1.status !== "ok") {
                return;
            }
            const secondaryRow = cap1.value.reply.workspaces.find((w) => w.out === "out-b");
            assert.ok(secondaryRow !== undefined, "empty secondary adopts a logical workspace");
            assert.equal(secondaryRow.bind, "", "the adopted row is born unbound");
            const secondaryWs = secondaryRow.id;

            const gen = client.generation;
            assert.ok(gen !== null);
            const command = cmdSendDirectional("win-a", "right", false);
            assert.ok(command !== null);
            const queue = async (clientCmd: string) => {
                const take = { v: 4, gen, client: "send-proof", clientCmd };
                const filed = JSON.parse(await transport.call("QueueWorldCommand", JSON.stringify({ ...take, command })));
                assert.equal(filed.outcome, "queued");
                return JSON.stringify(take);
            };

            // Even with an explicit subject, a send must not run without
            // observed focus. Supplying focus in the next report, but
            // leaving the secondary empty, is enough to dispatch it.
            const takeUnfocused = await queue("1");
            const unfocused = await client.capture(withoutFocus);
            assert.equal(unfocused.status, "ok", JSON.stringify(unfocused));
            assert.equal(unfocused.value.reply.transfers.some((t) => t.kind === "window"), false);
            const refused = JSON.parse(await transport.call("TakeCommandResult", takeUnfocused));
            assert.equal(refused.outcome, "failed");
            assert.equal(refused.kind, "operation-refused");

            const withFocus = buildWorldReportV4InnerJson(emptyReport);
            assert.ok(withFocus !== null);
            const takeFocused = await queue("2");
            const cap2 = await client.capture(withFocus);
            assert.equal(cap2.status, "ok", JSON.stringify(cap2));
            if (cap2.status !== "ok") {
                return;
            }
            const transfer = cap2.value.reply.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(transfer !== undefined, "the directional send publishes a transfer to the empty secondary");
            assert.equal(transfer.held, false, "the transfer dispatches live");
            assert.equal(transfer.out, "out-b");
            assert.equal(transfer.ws, secondaryWs);
            const dispatchedRow = cap2.value.reply.workspaces.find((w) => w.out === "out-b" && w.id === secondaryWs);
            assert.equal(dispatchedRow?.bind, "", "the secondary still binds empty at dispatch");
            const accepted = JSON.parse(await transport.call("TakeCommandResult", takeFocused));
            assert.equal(accepted.outcome, "ready");

            const winA = emptyReport.windows[0];
            assert.ok(winA !== undefined);

            // The monitor leg lands the window on the primary's
            // active workspace object; the follow-up capture homes
            // it on the secondary under that proxy native id and
            // carries the accepted member attempt. The flight must
            // settle: no further transfer for the window.
            const landed = twoOutputReport(
                { out: "out-b", order: ["native-a"], current: "", occupancy: [{ native: "native-a", count: null }] },
                {
                    windows: [
                        {
                            ...winA,
                            out: "out-b",
                            rectV4: { ...winA.rectV4, x: SECONDARY_FULL.x, y: SECONDARY_FULL.y },
                            nativeWsV4: "native-a",
                            onAllDesktops: null,
                        },
                    ],
                    memberAttempts: [{
                        op: transfer.op,
                        win: "win-a",
                        out: "out-b",
                        ws: secondaryWs,
                        disposition: { kind: "called", setter: "accepted" },
                        pre: { kind: "native", out: "out-a", ws: "native-a" },
                        post: { kind: "native", out: "out-b", ws: "native-a" },
                        attemptMs: "1",
                    }],
                },
            );
            const inner3 = buildWorldReportV4InnerJson(landed);
            assert.ok(inner3 !== null);
            const cap3 = await client.capture(inner3);
            assert.equal(cap3.status, "ok", JSON.stringify(cap3));
            if (cap3.status !== "ok") {
                return;
            }
            assert.equal(
                cap3.value.reply.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                "the landed-proxy flight settles with no re-dispatched transfer",
            );
            const settled = cap3.value.reply.windows.find((w) => w.win === "win-a");
            assert.equal(settled?.out, "out-b");
            assert.equal(settled?.ws, secondaryWs);
            const boundRow = cap3.value.reply.workspaces.find((w) => w.out === "out-b" && w.id === secondaryWs);
            assert.equal(boundRow?.bind, "native-a", "landing binds the formerly empty secondary to the observed proxy");
        } finally {
            await transport.close();
        }
    });

    it("previews a drag onto an empty secondary once Mutter rehomes the mover", async () => {
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only", nativeDynamicRoster: true }));
            assert.equal((await client.handshake()).status, "ok");
            const st = await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]]);
            assert.equal(st.status, "ok", JSON.stringify(st));
            const emptyReport = twoOutputReport(EMPTY_SECONDARY_NATIVE);
            const winA = emptyReport.windows[0];
            assert.ok(winA !== undefined);
            const start = [winA.rectV4.x, winA.rectV4.y, winA.rectV4.w, winA.rectV4.h] as const;
            const capture = async (
                report: WorldReportV4Input,
                phase: "updated" | "released" | null,
                cursor: readonly [number, number],
            ) => {
                const inner = buildWorldReportV4InnerJson(phase === null ? report : {
                    ...report,
                    gestureIngress: {
                        win: "win-a", kind: "move", phase, id: "1", cursor,
                        startCursor: [40, 40], esc: false, modal: false, start,
                    },
                });
                assert.ok(inner !== null);
                const outcome = await client.capture(inner);
                assert.equal(outcome.status, "ok", JSON.stringify(outcome));
                if (outcome.status !== "ok") {
                    throw new Error("capture refused");
                }
                return outcome.value.reply;
            };
            await capture(emptyReport, null, [40, 40]);
            await capture(emptyReport, "updated", [40, 40]);

            // The scoped static row names the mover's proxy desktop but
            // never a current one.
            const crossed = twoOutputReport(
                { out: "out-b", order: ["native-a"], current: "", occupancy: [{ native: "native-a", count: null }] },
                {
                    windows: [{
                        ...winA,
                        out: "out-b",
                        rectV4: { ...winA.rectV4, x: SECONDARY_FULL.x + 100, y: SECONDARY_FULL.y + 100 },
                        nativeWsV4: "native-a",
                        onAllDesktops: null,
                    }],
                },
            );
            await capture(crossed, "updated", [2500, 500]);
            const hover = await capture(crossed, "updated", [2510, 500]);
            const preview = hover.dragPreview;
            assert.ok(preview !== null, "the empty secondary publishes a preview");
            assert.equal(preview.domainOut, "out-b");
            assert.equal(preview.win, "win-a");
            const row = hover.workspaces.find((w) => w.out === "out-b" && w.id === preview.domainWs);
            assert.equal(row?.bind, "native-a", "the adapter can prove the destination workspace");

            const released = await capture(crossed, "released", [2510, 500]);
            assert.equal(released.gestureSettled?.committed, true);
            const dropped = released.windows.find((w) => w.win === "win-a");
            assert.equal(dropped?.out, "out-b");
            assert.deepEqual(dropped.frame, preview.rect, "the preview is where the drop lands");
        } finally {
            await transport.close();
        }
    });

    it("previews a drag from a static secondary into the primary once Mutter rehomes the mover", async () => {
        // Reverse of the empty-secondary test above: win-c starts
        // alone on the static secondary; win-a|win-b tile the
        // primary (2048x1112 @1.25). Hover both halves of both
        // primary tiles before and after Mutter rehomes win-c:
        // core must publish, the adapter must show.
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only", nativeDynamicRoster: true }));
            assert.equal((await client.handshake()).status, "ok");
            assert.equal((await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]])).status, "ok");

            const renderer = new FakeOverlayRenderer();
            const homes = new Map<string, { readonly out: string; readonly ws: string }>([
                ["win-a", { out: "out-a", ws: "native-a" }],
                ["win-b", { out: "out-a", ws: "native-a" }],
            ]);
            const port: PresentationAdapterPort = {
                windowGroup: (): unknown => null,
                current: (): null => null,
                liveHome: (win: string): { out: string; ws: string } | null => homes.get(win) ?? null,
                outputPaintable: (): boolean => true,
                borderPaintable: (): boolean => true,
                activeGrab: (): ActiveGrabFacts | null => ({ id: "1", token: "win-c", kind: "move", keyboard: false, stale: false }),
                focusedWindow: (): string | null => "win-c",
                invalidWatermark: (): string => "1",
                structuralWatermark: (): string => "0",
                tokenOfActor: (): string | null => null,
                stage: (): unknown => null,
                appearance: (): typeof FALLBACK_APPEARANCE => FALLBACK_APPEARANCE,
                ownedMode: (): boolean => false,
                log: {
                    debug: (): void => undefined, info: (): void => undefined,
                    warn: (): void => undefined, error: (): void => undefined,
                } as unknown as PresentationAdapterPort["log"],
            };
            const adapter = new GnomePresentationAdapter(port, null, { createRenderer: () => renderer });

            // `moverOnSecondary` mirrors Mutter's rehome: the
            // reported output flips and the scoped secondary row
            // goes from occupied (order [ws], current "") to
            // empty (order []).
            const reverseReport = (moverOnSecondary: boolean): WorldReportV4Input => {
                const base = twoOutputReport(
                    moverOnSecondary
                        ? { out: "out-b", order: ["native-a"], current: "", occupancy: [{ native: "native-a", count: 1 }] }
                        : EMPTY_SECONDARY_NATIVE,
                );
                const winA = base.windows[0] as WorldReportV4Input["windows"][number];
                const mover = {
                    ...winA, win: "win-c", title: "Secondary mover", nativeWsV4: "native-a",
                    out: moverOnSecondary ? "out-b" : "out-a",
                    rectV4: moverOnSecondary
                        ? { x: SECONDARY_FULL.x + 100, y: SECONDARY_FULL.y + 100, w: 800, h: 600 }
                        : { x: 600, y: 300, w: 800, h: 600 },
                    onAllDesktops: moverOnSecondary ? null : false,
                };
                return {
                    ...base,
                    windows: [
                        { ...winA, win: "win-a", rectV4: { x: 8, y: 8, w: 800, h: 600 }, title: "Primary left" },
                        { ...winA, win: "win-b", rectV4: { x: 820, y: 8, w: 800, h: 600 }, title: "Primary right" },
                        mover,
                    ],
                    focusedGlobal: "win-c",
                    actionForeground: "win-c",
                    presentation: {
                        ...base.presentation, foreground: "win-c",
                        pagerOrder: ["win-a", "win-b", "win-c"],
                        pagerFrames: [
                            { win: "win-a", live: { x: 8, y: 8, w: 800, h: 600 } },
                            { win: "win-b", live: { x: 820, y: 8, w: 800, h: 600 } },
                            { win: "win-c", live: { ...mover.rectV4 } },
                        ],
                    },
                };
            };
            const start = reverseReport(true).windows[2]?.rectV4;
            assert.ok(start !== undefined, "fixture carries the mover row");
            const capture = async (report: WorldReportV4Input, phase: "updated" | null, cursor: readonly [number, number]): Promise<WorldReply> => {
                const inner = buildWorldReportV4InnerJson(phase === null ? report : {
                    ...report,
                    gestureIngress: {
                        win: "win-c", kind: "move", phase, id: "1", cursor,
                        startCursor: [start.x + 200, start.y + 300], esc: false, modal: false,
                        start: [start.x, start.y, start.w, start.h] as const,
                    },
                });
                assert.ok(inner !== null);
                const outcome = await client.capture(inner);
                assert.equal(outcome.status, "ok", JSON.stringify(outcome));
                if (outcome.status !== "ok") throw new Error("capture refused");
                return outcome.value.reply;
            };

            const adopted = await capture(reverseReport(true), null, [0, 0]);
            const primaryWs = adopted.windows.find((w) => w.win === "win-a")?.ws ?? "";
            assert.ok(primaryWs !== "", "fixture: primary workspace id known");
            const tiles = adopted.windows.filter((w) => w.win === "win-a" || w.win === "win-b");
            assert.equal(tiles.length, 2, "fixture: both primary tiles published");

            const beforeReport = reverseReport(true);
            const afterReport = reverseReport(false);
            const phases: Array<{
                readonly label: string;
                readonly report: WorldReportV4Input;
                readonly bind: string;
                readonly home: { readonly out: string; readonly ws: string };
            }> = [
                { label: "before rehome", report: beforeReport, bind: "native-a", home: { out: "out-b", ws: "native-a" } },
                { label: "after rehome", report: afterReport, bind: "", home: { out: "out-a", ws: "native-a" } },
            ];
            // One gesture across both phases: started on the
            // occupied secondary, rehomes mid-gesture.
            for (const [index, phase] of phases.entries()) {
                if (index === 0) {
                    await capture(phase.report, "updated", [start.x + 200, start.y + 300]);
                }
                for (const tile of tiles) {
                    const frame = tile.frame;
                    assert.ok(frame !== null, `${phase.label} ${tile.win}: tile published with a frame`);
                    const rects: Array<[number, number, number, number]> = [];
                    for (const frac of [0.05, 0.95] as const) {
                        const cursor: readonly [number, number] = [
                            Math.round(frame[0] + frame[2] * frac),
                            Math.round(frame[1] + frame[3] / 2),
                        ];
                        const reply = await capture(phase.report, "updated", cursor);
                        const where = `${phase.label} ${tile.win}@${frac}`;
                        // Core first, on the raw reply: hover names
                        // the mover, top-level win the neighbour.
                        const preview = reply.dragPreview;
                        assert.ok(preview !== null, `${where}: core publishes a preview`);
                        assert.equal(preview.hover?.win, "win-c", `${where}: hover mover`);
                        assert.equal(preview.win, tile.win, `${where}: hovered neighbour`);
                        assert.equal(preview.domainOut, "out-a", `${where}: domain primary`);
                        assert.equal(preview.domainWs, primaryWs, `${where}: domain workspace`);
                        assert.equal(preview.sourceOut, "out-b", `${where}: source secondary`);
                        assert.equal(
                            preview.sourceWs,
                            reply.workspaces.find((w) => w.out === "out-b")?.id,
                            `${where}: source workspace is the secondary row`,
                        );
                        assert.equal(
                            reply.workspaces.find((w) => w.out === "out-b")?.bind, phase.bind,
                            `${where}: secondary bind`,
                        );
                        assert.ok(
                            preview.rect[0] >= 0 && preview.rect[1] >= 0
                            && preview.rect[0] + preview.rect[2] <= 2048 && preview.rect[1] + preview.rect[3] <= 1112,
                            `${where}: rect ${JSON.stringify(preview.rect)} on the primary work area`,
                        );
                        rects.push(preview.rect);
                        // Adapter second, on the renderer input:
                        // the fence must hand the core preview
                        // through verbatim. The mover's live home
                        // follows the phase rehome.
                        homes.set("win-c", phase.home);
                        adapter.deriveIngress({
                            windows: [], native: phase.report.native,
                            focusedGlobal: "win-c", foregroundKnown: true, complete: true,
                            workspaceCount: 1, primaryOnly: true,
                            displayConfig: { kind: "unavailable" }, outputs: [],
                        }, [], adapter.beginFence());
                        const renders = renderer.accepts.length;
                        adapter.acceptReply(reply);
                        assert.equal(renderer.accepts.length, renders + 1, `${where}: adapter renders once`);
                        assert.deepEqual(
                            renderer.accepts.at(-1)?.preview, preview,
                            `${where}: adapter shows the core preview, core=${JSON.stringify(preview)}`,
                        );
                    }
                    assert.notDeepEqual(rects.at(0), rects.at(1), `${phase.label} ${tile.win}: left/right zones publish distinct slots`);
                }
                if (index === 0) {
                    await capture(afterReport, "updated", [600, 500]);
                }
            }
        } finally {
            await transport.close();
        }
    });

    it("sends the current focus right with follow into an empty secondary (inline)", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only", nativeDynamicRoster: true }));
            const hs = await client.handshake();
            assert.equal(hs.status, "ok", JSON.stringify(hs));
            const st = await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]]);
            assert.equal(st.status, "ok", JSON.stringify(st));

            // Exact empty-secondary topology: win-a focused on the
            // primary, secondary projecting order [] / current "".
            // Adoption leaves one unbound logical row as the
            // secondary monitor's retained view: monitor-only
            // authority, no native binding and no echo.
            const emptyReport = twoOutputReport(EMPTY_SECONDARY_NATIVE);
            const baselineInner = buildWorldReportV4InnerJson(emptyReport);
            assert.ok(baselineInner !== null);
            const cap1 = await client.capture(baselineInner);
            assert.equal(cap1.status, "ok", JSON.stringify(cap1));
            if (cap1.status !== "ok") {
                return;
            }
            const secondaryRow = cap1.value.reply.workspaces.find((w) => w.out === "out-b");
            assert.ok(secondaryRow !== undefined, "empty secondary adopts a logical workspace");
            assert.equal(secondaryRow.bind, "", "the adopted row is born unbound");
            const secondaryWs = secondaryRow.id;
            assert.equal(
                cap1.value.reply.outputs.find((o) => o.out === "out-b")?.view,
                secondaryWs,
                "the adopted row is the secondary monitor's retained view",
            );

            // The production keybinding shape (gnome shortcuts
            // sendDirectionalCommand): the shared builder over the
            // current-focus placeholder, converted to the
            // execution-time currentFocus subject and ridden inline
            // on the focused report, exactly as the capture loop
            // batches queued shortcut commands.
            const built = cmdSendDirectional("currentFocus", "right", true);
            assert.ok(built !== null);
            const command: WorldCommand = { ...(built as object), win: { currentFocus: true } } as WorldCommand;
            const dispatchInner = buildWorldReportV4InnerJson(emptyReport);
            assert.ok(dispatchInner !== null);
            const cap2 = await client.capture(dispatchInner, { inlineCommands: [command] });
            assert.equal(cap2.status, "ok", JSON.stringify(cap2));
            if (cap2.status !== "ok") {
                return;
            }
            const dispatch = cap2.value.reply;
            assert.equal(dispatch.inlineResults?.length, 1);
            assert.equal(
                dispatch.inlineResults?.[0]?.outcome,
                "ready",
                `inline follow send must not refuse: ${JSON.stringify(dispatch.inlineResults)}`,
            );
            const transfer = dispatch.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(transfer !== undefined, "inline follow send publishes a transfer to the empty secondary");
            assert.equal(transfer.out, "out-b");
            assert.equal(transfer.ws, secondaryWs);
            assert.equal(transfer.held, false, "the transfer dispatches live");
            assert.equal(transfer.follow, false, "monitor-only authority: no native view authority rides the wire transfer");
            assert.equal(dispatch.transfers.some((t) => t.kind === "view"), false, "no native view write for the static secondary");
            const dispatchedRow = dispatch.workspaces.find((w) => w.out === "out-b" && w.id === secondaryWs);
            assert.equal(dispatchedRow?.bind, "", "the secondary still binds empty at dispatch");
            assert.equal(
                dispatch.outputs.find((o) => o.out === "out-b")?.view,
                secondaryWs,
                "the retained monitor view still names the adopted row at dispatch",
            );

            // Logical follow survives the stripped wire follow: the
            // focus request targets the mover at its destination
            // home with the transfer op frozen in afterShown.
            const focus = dispatch.focusRequest;
            assert.ok(focus !== null, "logical follow keeps its focus request");
            assert.equal(focus.kind === "window" ? focus.target : undefined, "win-a");
            assert.equal(focus.cause, "explicit-command");
            assert.equal(focus.out, "out-b");
            assert.equal(focus.ws, secondaryWs);
            const afterShown = focus.afterShown;
            assert.ok(afterShown !== null, `follow focus freezes afterShown dependencies: ${JSON.stringify(focus)}`);
            assert.equal(afterShown.op, transfer.op);
            const member = afterShown.members.find((m) => m.win === "win-a");
            assert.ok(
                member !== undefined && member.out === "out-b" && member.ws === secondaryWs,
                `afterShown member homes at the destination: ${JSON.stringify(afterShown)}`,
            );
            assert.ok(
                afterShown.views.some((s) => s.out === "out-b" && s.ws === secondaryWs),
                `destination view dependency is the retained monitor view: ${JSON.stringify(afterShown)}`,
            );
            assert.ok(
                afterShown.selected.some((s) => s.out === "out-b" && s.ws === secondaryWs),
                `destination stays selected on the static secondary: ${JSON.stringify(afterShown)}`,
            );
            assert.equal(
                afterShown.departing.some((s) => s.out === "out-b" && s.ws === secondaryWs),
                false,
                "unchanged static destination is not departing",
            );

            // Scoped native landing, with no focus receipt yet: the
            // mover is reported on the secondary under the
            // primary's current native workspace (the only native
            // surface a window on the empty secondary can carry),
            // carrying the accepted member attempt. The secondary
            // native row is the singleton target order over that
            // home with current unknown ("") and occupancy null
            // (observe.ts static secondary projection). The mover
            // was the focused window and stays reported focused;
            // no focus feedback or focus change rides this report,
            // so its request is not yet spent.
            const winA = emptyReport.windows[0];
            assert.ok(winA !== undefined);
            const landedFrame: [number, number, number, number] =
                [SECONDARY_FULL.x, SECONDARY_FULL.y, winA.rectV4.w, winA.rectV4.h];
            const landedWindow = {
                ...winA,
                out: "out-b",
                rectV4: { x: landedFrame[0], y: landedFrame[1], w: landedFrame[2], h: landedFrame[3] },
                nativeWsV4: "native-a",
                onAllDesktops: null,
            };
            const landedNative: WorldReportV4Input["native"][number] =
                { out: "out-b", order: ["native-a"], current: "", occupancy: [{ native: "native-a", count: null }] };
            const landed = twoOutputReport(landedNative, {
                windows: [landedWindow],
                memberAttempts: [{
                    op: transfer.op,
                    win: "win-a",
                    out: "out-b",
                    ws: secondaryWs,
                    disposition: { kind: "called", setter: "accepted" },
                    pre: { kind: "native", out: "out-a", ws: "native-a" },
                    post: { kind: "native", out: "out-b", ws: "native-a" },
                    attemptMs: "1",
                }],
            });
            const landedInner = buildWorldReportV4InnerJson(landed);
            assert.ok(landedInner !== null);
            const cap3 = await client.capture(landedInner);
            assert.equal(cap3.status, "ok", JSON.stringify(cap3));
            if (cap3.status !== "ok") {
                return;
            }
            const landedReply = cap3.value.reply;
            assert.equal(
                landedReply.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `landing retires the transfer with no re-dispatch: ${JSON.stringify(landedReply.transfers)}`,
            );
            assert.equal(
                landedReply.transfers.some((t) => t.kind === "view"),
                false,
                "landing publishes no native view transfer for the static secondary",
            );
            const landedRow = landedReply.windows.find((w) => w.win === "win-a");
            assert.equal(landedRow?.out, "out-b");
            assert.equal(landedRow?.ws, secondaryWs);
            const boundRow = landedReply.workspaces.find((w) => w.out === "out-b" && w.id === secondaryWs);
            assert.ok(boundRow !== undefined, "landing keeps the adopted secondary row");
            assert.equal(boundRow.bind, "native-a", "singleton landing binds the formerly empty secondary to the observed proxy");
            assert.equal(
                landedReply.outputs.find((o) => o.out === "out-b")?.view,
                secondaryWs,
                "the retained monitor view still names the adopted row at landing",
            );
            // No focus receipt has ridden yet, so the logical follow
            // request is still retained awaiting its spend: same id,
            // target, destination and afterShown op, and no terminal
            // switch row for the transfer op.
            const retainedFocus = landedReply.focusRequest;
            assert.ok(retainedFocus !== null, "landing alone leaves the follow focus request awaiting");
            assert.equal(retainedFocus.id, focus.id);
            assert.equal(retainedFocus.kind === "window" ? retainedFocus.target : undefined, "win-a");
            assert.equal(retainedFocus.rev, focus.rev);
            assert.equal(retainedFocus.out, "out-b");
            assert.equal(retainedFocus.ws, secondaryWs);
            assert.equal(retainedFocus.afterShown?.op, transfer.op);
            assert.equal(
                landedReply.switchSettled.find((row) => row.op === transfer.op),
                undefined,
                `landing mints no terminal switch row while focus awaits: ${JSON.stringify(landedReply.switchSettled)}`,
            );

            // Next report: the genuine matching bracket. Its
            // watermark is the landed publication's obs (the reply
            // the host judged homing on, mirroring the production
            // spend), its home/frame come from that publication,
            // and it rides with the correlated focus feedback for
            // the retained request.
            const bracketObs = landedReply.obs;
            assert.ok(
                compareU64(bracketObs, afterShown.obs) > 0,
                `bracket watermark ${bracketObs} postdates issuing ${afterShown.obs}`,
            );
            const sample = {
                obs: bracketObs,
                lifetimeMatched: true,
                visible: true,
                suppressionOwned: false,
                minimized: false,
                hostHidden: false,
            };
            const bracketFrame: [number, number, number, number] =
                landedRow?.frame ?? landedFrame;
            const arrived = twoOutputReport(landedNative, {
                windows: [landedWindow],
                focusedGlobal: "",
                foregroundKnown: false,
                focusChanges: { after: landedReply.rev, events: [{ kind: "foreground", win: "win-a" }] },
                focusFeedbacks: [{
                    id: focus.id,
                    target: "win-a",
                    rev: focus.rev,
                    disposition: { kind: "called", setter: "accepted" },
                    reason: "",
                    pre: null,
                    post: "win-a",
                    foregroundProven: true,
                    arrival: [{
                        win: "win-a",
                        obs: bracketObs,
                        before: sample,
                        home: { out: "out-b", ws: boundRow.bind },
                        frame: bracketFrame,
                        after: sample,
                    }],
                    attemptMs: "7",
                }],
            });
            const arrivedInner = buildWorldReportV4InnerJson(arrived);
            assert.ok(arrivedInner !== null);
            const cap4 = await client.capture(arrivedInner);
            assert.equal(cap4.status, "ok", JSON.stringify(cap4));
            if (cap4.status !== "ok") {
                return;
            }
            const settledReply = cap4.value.reply;
            assert.equal(
                settledReply.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `follow arrival settles with no re-dispatched transfer: ${JSON.stringify(settledReply.transfers)}`,
            );
            assert.equal(settledReply.transfers.some((t) => t.kind === "view"), false, "no native view write for the static secondary");
            const settled = settledReply.windows.find((w) => w.win === "win-a");
            assert.equal(settled?.out, "out-b");
            assert.equal(settled?.ws, secondaryWs);
            const settledBoundRow = settledReply.workspaces.find((w) => w.out === "out-b" && w.id === secondaryWs);
            assert.equal(settledBoundRow?.bind, "native-a", "settlement keeps the secondary bound to the landed proxy");
            const switchRow = settledReply.switchSettled.find((row) => row.op === transfer.op);
            assert.ok(
                switchRow !== undefined,
                `follow arrival mints a terminal switch row: switchSettled=${JSON.stringify(settledReply.switchSettled)} focusRequest=${JSON.stringify(settledReply.focusRequest)} transfers=${JSON.stringify(settledReply.transfers)} diagnostics=${JSON.stringify(settledReply.diagnostics)}`,
            );
            assert.equal(switchRow.outcome, "complete", JSON.stringify(switchRow));
            assert.equal(switchRow.focus, "proven", `follow focus proves on arrival: ${JSON.stringify(switchRow)}`);
            assert.deepEqual(switchRow.failed, []);
        } finally {
            await transport.close();
        }
    });

    it("retires a vacated source bound row through a numbered follow send", async () => {
        const transport = BrokerEvalTransport.start("gnome");
        try {
            const client = clientFor(transport, capabilities({ nativeSelectorScope: "primary-only", nativeDynamicRoster: false }));
            assert.equal((await client.handshake()).status, "ok", "handshake");
            assert.equal((await client.settings([["mode", "per-output-local"], ["focusFollowsCursor", false]])).status, "ok", "settings");

            // The focused mover occupies the current native-a2;
            // native-a3 is already occupied. The secondary window
            // remains present throughout.
            const bootInner = buildWorldReportV4InnerJson(sourceRetireReport("source"));
            assert.ok(bootInner !== null);
            const cap1 = await client.capture(bootInner);
            assert.equal(cap1.status, "ok", JSON.stringify(cap1));
            if (cap1.status !== "ok") {
                return;
            }
            const bootReply = cap1.value.reply;
            assert.equal(bootReply.ready, true);
            const secondaryRow = bootReply.workspaces.find((w) => w.out === "out-b");
            assert.ok(secondaryRow !== undefined, "occupied secondary adopts one logical workspace");
            assert.equal(secondaryRow.bind, "native-a2", "secondary singleton binds the current primary native");
            assert.equal(secondaryRow.exist, true, "occupied bound secondary is kept");
            const sourceWs = bootReply.windows.find((w) => w.win === "win-a")?.ws ?? "";
            const bootSource = bootReply.workspaces.find((w) => w.out === "out-a" && w.id === sourceWs);
            assert.equal(bootSource?.bind, "native-a2", "mover starts on the source native");
            assert.equal(bootSource?.exist, true, "occupied source is kept before the send");
            const destWs = bootReply.workspaces.find((w) => w.out === "out-a" && w.bind === "native-a3")?.id ?? "";
            assert.ok(destWs !== "" && destWs !== sourceWs, "occupied destination identified");
            assert.equal(bootReply.windows.find((w) => w.win === "win-b")?.out, "out-b", "secondary window present at boot");

            // Production numbered shortcut shape: CurrentFocus +
            // HomeThenAction, index 2, follow, ridden inline.
            const built = cmdSendNumbered("currentFocus", implicitSource("home-then-action"), 2, true);
            assert.ok(built !== null);
            const command: WorldCommand = { ...(built as object), win: { currentFocus: true } } as WorldCommand;
            const dispatchInner = buildWorldReportV4InnerJson(sourceRetireReport("source"));
            assert.ok(dispatchInner !== null);
            const cap2 = await client.capture(dispatchInner, { inlineCommands: [command] });
            assert.equal(cap2.status, "ok", JSON.stringify(cap2));
            if (cap2.status !== "ok") {
                return;
            }
            const dispatch = cap2.value.reply;
            assert.equal(
                dispatch.inlineResults?.[0]?.outcome,
                "ready",
                `numbered follow send must dispatch: ${JSON.stringify(dispatch.inlineResults)}`,
            );
            const transfer = dispatch.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(transfer !== undefined, "numbered follow send publishes a window transfer");
            assert.equal(transfer.out, "out-a");
            assert.equal(transfer.ws, destWs, "send targets the occupied destination");
            assert.equal(transfer.follow, true, "same-output numbered follow stays follow");
            const focus = dispatch.focusRequest;
            assert.ok(focus !== null, "numbered follow publishes its focus request");
            const afterShown = focus.afterShown;
            assert.ok(afterShown !== null, `follow focus freezes afterShown: ${JSON.stringify(focus)}`);
            assert.equal(afterShown.op, transfer.op);

            // Exact accepted member attempt plus observed current
            // on the destination. Counts are ordinary primary
            // homes: a1=0, a2=0, a3=2. The secondary singleton is
            // the new current native-a3 with counted occupancy 1.
            const memberAttempt = {
                op: transfer.op,
                win: "win-a",
                out: "out-a",
                ws: destWs,
                disposition: { kind: "called" as const, setter: "accepted" as const },
                pre: { kind: "native" as const, out: "out-a", ws: "native-a2" },
                post: { kind: "native" as const, out: "out-a", ws: "native-a3" },
                attemptMs: "1",
            };
            const landedInner = buildWorldReportV4InnerJson(sourceRetireReport("destination", [memberAttempt]));
            assert.ok(landedInner !== null);
            const cap3 = await client.capture(landedInner);
            assert.equal(cap3.status, "ok", JSON.stringify(cap3));
            if (cap3.status !== "ok") {
                return;
            }
            const landedReply = cap3.value.reply;
            assert.equal(
                landedReply.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `accepted member attempt settles membership: ${JSON.stringify(landedReply.transfers)}`,
            );
            const landedWindow = landedReply.windows.find((w) => w.win === "win-a");
            assert.equal(landedWindow?.out, "out-a");
            assert.equal(landedWindow?.ws, destWs, "mover settles at the destination workspace");
            assert.equal(
                landedReply.outputs.find((o) => o.out === "out-a")?.view,
                destWs,
                "observed primary current is the destination",
            );
            const sourceRow = landedReply.workspaces.find((w) => w.out === "out-a" && w.id === sourceWs);
            assert.ok(sourceRow !== undefined, "vacated source keeps its bound row");
            assert.equal(sourceRow.bind, "native-a2", "vacated source keeps its native binding");
            assert.equal(landedReply.windows.find((w) => w.win === "win-b")?.out, "out-b", "secondary window remains present");

            // Correlated accepted focus arrival with readiness
            // brackets for the mover and the destination occupant.
            // Occupancy is unchanged from the landed readback.
            const bracketObs = landedReply.obs;
            const sample = {
                obs: bracketObs,
                lifetimeMatched: true,
                visible: true,
                suppressionOwned: false,
                minimized: false,
                hostHidden: false,
            };
            const arrivedInner = buildWorldReportV4InnerJson(sourceRetireReport(
                "destination",
                [memberAttempt],
                [{
                    id: focus.id,
                    target: "win-a",
                    rev: focus.rev,
                    disposition: { kind: "called", setter: "accepted" },
                    reason: "",
                    pre: null,
                    post: "win-a",
                    foregroundProven: true,
                    arrival: [
                        {
                            win: "win-a",
                            obs: bracketObs,
                            before: sample,
                            home: { out: "out-a", ws: "native-a3" },
                            frame: landedWindow?.frame ?? [8, 8, 800, 600],
                            after: sample,
                        },
                        {
                            win: "win-dest",
                            obs: bracketObs,
                            before: sample,
                            home: { out: "out-a", ws: "native-a3" },
                            frame: landedReply.windows.find((w) => w.win === "win-dest")?.frame ?? [820, 8, 800, 600],
                            after: sample,
                        },
                    ],
                    attemptMs: "7",
                }],
                { after: landedReply.rev, events: [{ kind: "foreground", win: "win-a" }] },
            ));
            assert.ok(arrivedInner !== null);
            const cap4 = await client.capture(arrivedInner);
            assert.equal(cap4.status, "ok", JSON.stringify(cap4));
            if (cap4.status !== "ok") {
                return;
            }
            const settledReply = cap4.value.reply;
            assert.equal(
                settledReply.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `follow arrival settles with no re-dispatched transfer: ${JSON.stringify(settledReply.transfers)}`,
            );
            const settledWindow = settledReply.windows.find((w) => w.win === "win-a");
            assert.equal(settledWindow?.out, "out-a");
            assert.equal(settledWindow?.ws, destWs, "follow settles at the destination workspace");
            const switchRow = settledReply.switchSettled.find((row) => row.op === transfer.op);
            assert.ok(
                switchRow !== undefined,
                `follow arrival mints a terminal switch row: ${JSON.stringify(settledReply.switchSettled)}`,
            );
            assert.equal(switchRow.outcome, "complete", JSON.stringify(switchRow));
            assert.equal(switchRow.focus, "proven", `follow focus proves on arrival: ${JSON.stringify(switchRow)}`);
            assert.deepEqual(switchRow.failed, []);

            // The settled follow leaves native-a2 empty and
            // non-current, so its bound row authorises removal.
            const retiredSource = settledReply.workspaces.find((w) => w.out === "out-a" && w.id === sourceWs);
            assert.ok(retiredSource !== undefined, "vacated source row remains published as its tombstone");
            assert.equal(retiredSource.bind, "native-a2", "vacated source keeps its native binding");
            assert.equal(
                retiredSource.exist,
                false,
                `vacated empty non-current bound source retires: workspaces=${JSON.stringify(settledReply.workspaces)}`,
            );
            assert.equal(retiredSource.hold, "", "the retirement row authorises native removal");
            assert.equal(settledReply.windows.find((w) => w.win === "win-b")?.out, "out-b", "secondary window remains present throughout");
            const keptSecondary = settledReply.workspaces.find((w) => w.out === "out-b");
            assert.ok(keptSecondary !== undefined, "occupied secondary row is kept throughout");
            assert.equal(keptSecondary.bind, "native-a3", "secondary singleton follows the observed current");
            assert.equal(keptSecondary.exist, true);
        } finally {
            await transport.close();
        }
    });

});
