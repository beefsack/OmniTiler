// Shared fakes for the shell-bridge test files: honest Meta shapes
// mirroring the gnome/src/gjs.d.ts structural surface (canonical
// decimal stable-sequence identity, boxed-rect returns, workspace
// roster membership), plus the real-broker line transport the
// toggle-workspace-tiling integration tests drive. No live Shell.

import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { dirname, join, resolve } from "node:path";

import type { DisplayLike, Rectangle, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import type { ApplyHost, PendingWaylandResize } from "../../src/apply-lane-types";
import { listWorkspaces, readFrameRect, readMaximized } from "../../src/compat";
import { windowMatchesScope, WorkspaceLifetimeIds, type DisplayConfigState, type ShellHost } from "../../src/observe";
import type { WorldReply } from "../../../ts/world-client/src/index";

function brokerRepoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 5; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("repo root not found");
}

export class BrokerEvalTransport {
    private readonly proc: ChildProcess;
    private readonly waiters: Array<{ resolve: (reply: string) => void; reject: (error: Error) => void }> = [];
    private dead: string | null = null;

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

    // Default start is the historical evaluator mode every existing
    // caller uses (KDE host, unarmed routes). `{ gnome: true }` opts
    // this one process into the evaluator's explicit `--host gnome`
    // mode: GN5 lifecycle arms and the first-capture proof then run
    // through the real broker in-process. Calls stay strictly
    // sequential (see `call`), so recorded planner-call order is the
    // broker commit order in both modes.
    static start(options: { readonly gnome?: boolean } = {}): BrokerEvalTransport {
        const args = ["run", "--offline", "-q", "-p", "tiler-broker", "--example", "broker_world_eval"];
        if (options.gnome === true) {
            args.push("--", "--host", "gnome");
        }
        return new BrokerEvalTransport(
            spawn("cargo", args, {
                cwd: brokerRepoRoot(),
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

    call(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        const line = JSON.stringify({ method, body: payload });
        const { promise, resolve, reject } = Promise.withResolvers<string>();
        this.waiters.push({ resolve, reject });
        this.proc.stdin?.write(`${line}\n`, (error) => {
            if (error) {
                reject(error instanceof Error ? error : new Error(String(error)));
            }
        });
        return promise;
    }

    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (error) {
            void error;
        }
        // The process is a throwaway fixture and every forwarded
        // call has been awaited by now, so the exit event (not a
        // wall-clock wait) is the only signal close needs.
        try {
            this.proc.kill("SIGKILL");
        } catch (error) {
            void error;
        }
        const { promise, resolve } = Promise.withResolvers<void>();
        if (this.proc.exitCode !== null || this.proc.signalCode !== null) {
            resolve();
        } else {
            this.proc.once("exit", () => resolve());
        }
        await promise;
    }
}

// MetaWindowActor fake mirroring the renderer joins: cached per
// window (exact-identity joins), parent-group membership, signal
// connect/disconnect, identity transform and frame-tracking
// allocation, plus get_meta_window for wire-token walks.
export class FakeWindowActor {
    parent: unknown = null;
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;

    constructor(readonly window: FakeWindow) {}

    is_destroyed(): boolean {
        return this.window.destroyed;
    }

    get_meta_window(): FakeWindow {
        return this.window;
    }

    get_parent(): unknown {
        return this.parent;
    }

    // ClutterActor.get_previous_sibling: the sibling before this
    // actor in its parent group, or null at the bottom.
    get_previous_sibling(): unknown {
        if (this.parent instanceof FakeWindowGroup) {
            const siblings = this.parent.childrenArr;
            const index = siblings.indexOf(this);
            return index > 0 ? siblings[index - 1] : null;
        }
        return null;
    }

    get_translation(): readonly [number, number] {
        return [0, 0];
    }

    get_scale(): readonly [number, number] {
        return [1, 1];
    }

    get_pivot_point(): readonly [number, number] {
        return [0, 0];
    }

    get_position(): readonly [number, number] {
        return [this.window.rect.x, this.window.rect.y];
    }

    get_size(): readonly [number, number] {
        return [this.window.rect.width, this.window.rect.height];
    }

    get_visible(): boolean {
        return !this.window.destroyed;
    }

    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }

    fire(signal: string): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb();
        }
    }

    handlerCount(): number {
        let total = 0;
        for (const list of this.handlers.values()) {
            total += list.length;
        }
        return total;
    }
}

// Clutter window-group fake: one-parent child order with the
// insert/remove surface the overlay renderer pins through.
export class FakeWindowGroup {
    readonly childrenArr: unknown[] = [];
    private nextHandlerId = 1;
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();

    get_children(): readonly unknown[] {
        return [...this.childrenArr];
    }

    get_parent(): unknown {
        return null;
    }

    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(id: number): void {
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }

    private detach(child: unknown): void {
        const index = this.childrenArr.indexOf(child);
        if (index >= 0) {
            this.childrenArr.splice(index, 1);
        }
        if (child !== null && typeof child === "object" && "parent" in child) {
            (child as { parent: unknown }).parent = null;
        }
    }

    private attach(child: unknown, index: number): void {
        this.detach(child);
        const at = Math.max(0, Math.min(index, this.childrenArr.length));
        this.childrenArr.splice(at, 0, child);
        if (child !== null && typeof child === "object" && "parent" in child) {
            (child as { parent: unknown }).parent = this;
        }
    }

    insert_child_above(child: unknown, sibling: unknown): void {
        if (sibling === null || sibling === undefined) {
            this.attach(child, this.childrenArr.length);
            return;
        }
        const index = this.childrenArr.indexOf(sibling);
        this.attach(child, index < 0 ? this.childrenArr.length : index + 1);
    }

    insert_child_below(child: unknown, sibling: unknown): void {
        if (sibling === null || sibling === undefined) {
            this.attach(child, 0);
            return;
        }
        const index = this.childrenArr.indexOf(sibling);
        this.attach(child, index < 0 ? 0 : index);
    }

    set_child_above_sibling(child: unknown, sibling: unknown): void {
        this.insert_child_above(child, sibling);
    }

    set_child_below_sibling(child: unknown, sibling: unknown): void {
        this.insert_child_below(child, sibling);
    }

    remove_child(child: unknown): void {
        this.detach(child);
    }
}

export class FakeWindow implements WindowLike {
    stableSequence: number;
    rect: { x: number; y: number; width: number; height: number };
    minimized = false;
    // Raw Mutter hidden flag (is_hidden): the modelled calc-showing
    // pass (FakeDisplay.modelShowPass) is the only writer after
    // fixture setup, exactly like meta_window_show/hide in Mutter.
    hidden = false;
    showingDesktop = false;
    maximizedH = false;
    maximizedV = false;
    fullscreen = false;
    // _NET_WM_USER_TIME model: meta_window_set_user_time semantics
    // are modelled by test helpers; production only reads it back.
    userTime = 0;
    userTimeSet = false;
    demandsAttention = false;
    private _above = false;
    windowType = 0;
    appId: string | null;
    destroyed = false;
    activated = false;
    moveCalls: Array<[boolean, number, number, number, number]> = [];
    // Deferred-commit Wayland model: WAYLAND=0 / X11=1
    // mirroring Meta.WindowClientType. A deferred window records
    // the requested frame without landing it, so the immediate
    // readback stays at the pre-write rect until commitPending()
    // fires the size-changed a real client commit would emit.
    clientType = 1;
    deferred = false;
    pendingFrame: { x: number; y: number; width: number; height: number } | null = null;
    unmaximizeFlags: number | null = null;
    stickCalls = 0;
    alwaysOnAll = false;
    onAllWorkspaces = false;
    // Tiler-owned visibility (stage 3): counted inhibit standing
    // on this window, Meta 50+ mapped_inhibit_count semantics.
    mappedInhibitCount = 0;
    override_redirect = false;
    workspaceCalls: WorkspaceLike[] = [];
    monitorCalls: number[] = [];
    workspace: WorkspaceLike | null;
    manager: WorkspaceManagerLike | null = null;
    monitor = 0;
    transientForWin: WindowLike | null = null;
    // Owning display, bound by the FakeDisplay constructor:
    // lets inhibit_mapped record the section 5 crash shape.
    ownerDisplay: FakeDisplay | null = null;

    constructor(seq: number, appId: string | null, rect: { x: number; y: number; width: number; height: number }, workspace: WorkspaceLike | null) {
        this.stableSequence = seq;
        this.appId = appId;
        this.rect = rect;
        this.workspace = workspace;
        // Proper plumbing for the active-workspace home read
        // below: a FakeWorkspace knows its FakeManager, so a
        // window homed on one starts manager-bound without any
        // fixture wiring. FakeDisplay rebinds on construction.
        const owner = workspace as unknown as { manager?: WorkspaceManagerLike | null } | null;
        this.manager = owner?.manager ?? null;
    }

    get_stable_sequence(): number { return this.stableSequence; }
    get_user_time(): number { return this.userTime; }
    get_frame_rect(): Rectangle {
        return { x: this.rect.x, y: this.rect.y, width: this.rect.width, height: this.rect.height };
    }
    get_client_type(): number { return this.clientType; }
    move_resize_frame(userOp: boolean, x: number, y: number, w: number, h: number): void {
        this.moveCalls.push([userOp, x, y, w, h]);
        if (this.deferred && (w !== this.rect.width || h !== this.rect.height)) {
            this.pendingFrame = { x, y, width: w, height: h };
            return;
        }
        this.rect = { x, y, width: w, height: h };
    }
    // Land the deferred configure as a real Wayland commit would:
    // the rect moves and size-changed fires. `size` may be a
    // clamped landing smaller than the requested frame.
    commitPending(size?: { w: number; h: number }): void {
        const pending = this.pendingFrame;
        this.pendingFrame = null;
        if (pending === null) {
            return;
        }
        this.rect = {
            x: pending.x,
            y: pending.y,
            width: size?.w ?? pending.width,
            height: size?.h ?? pending.height,
        };
        this.fire("size-changed", this as never);
    }
    // A client that commits nothing (fixed-minimum refusal): the
    // pending configure is dropped with no signal, exactly like a
    // Wayland client acking the configure at its current size.
    refusePending(): void {
        this.pendingFrame = null;
    }
    get_window_type(): import("gi://Meta").WindowType { return this.windowType as import("gi://Meta").WindowType; }
    is_hidden(): boolean { return this.hidden; }
    showing_on_its_workspace(): boolean {
        return !this.minimized && !this.showingDesktop && this.mappedInhibitCount === 0;
    }
    inhibit_mapped(): void {
        // Section 5 crash invariant, enforced by recording:
        // inhibiting the focused window or one of its modal
        // ancestors is a violation, whatever the caller. The
        // new-window hold is the documented exception: it
        // inhibits only a newcomer dialog under its shown
        // focused parent (a descendant of the focus, never the
        // focus or its ancestor), so that shape records nothing.
        const display = this.ownerDisplay;
        if (display !== null && display.focus !== null) {
            let current: FakeWindow | null = display.focus;
            for (let hops = 0; hops < 64 && current !== null; hops += 1) {
                if (current === this) {
                    display.inhibitViolations.push(`seq=${this.stableSequence} focus=${display.focus.stableSequence}`);
                    break;
                }
                const parent = current.transientForWin as FakeWindow | null;
                if (parent === undefined || parent === current) {
                    break;
                }
                current = parent;
            }
        }
        this.mappedInhibitCount += 1;
    }
    uninhibit_mapped(): void {
        if (this.mappedInhibitCount <= 0) {
            throw new Error("uninhibit_mapped below zero");
        }
        this.mappedInhibitCount -= 1;
    }
    is_mapped_inhibited(): boolean { return this.mappedInhibitCount > 0; }
    allows_resize(): boolean { return true; }
    titleText = "fake";
    get_title(): string { return this.titleText; }
    get_wm_class(): string | null { return this.appId; }
    get_sandboxed_app_id(): string | null { return this.appId; }
    get_workspace(): WorkspaceLike | null {
        // Mutter reports the active workspace for an
        // on-all-workspaces window, not its stored home: the
        // sticky window shows on whichever workspace is active,
        // so its home read tracks a primary switch. A window
        // without a manager-bound fixture keeps its stored
        // workspace, which is all a managerless probe can prove.
        if (this.onAllWorkspaces && this.manager !== null) {
            return this.manager.get_active_workspace();
        }
        return this.workspace;
    }
    get_monitor(): number { return this.monitor; }
    is_fullscreen(): boolean { return this.fullscreen; }
    get_maximize_flags(): number {
        return (this.maximizedH ? 1 : 0) | (this.maximizedV ? 2 : 0);
    }
    is_maximized(): boolean {
        return this.maximizedH && this.maximizedV;
    }
    get maximized_horizontally(): boolean { return this.maximizedH; }
    set maximized_horizontally(v: boolean) { this.maximizedH = v; }
    get maximized_vertically(): boolean { return this.maximizedV; }
    set maximized_vertically(v: boolean) { this.maximizedV = v; }
    get above(): boolean { return this._above; }
    set above(v: boolean) { this._above = v; }
    get_transient_for(): WindowLike | null { return this.transientForWin; }
    find_root_ancestor(): WindowLike {
        // Modelled meta_window_find_root_ancestor: follow the
        // backing C transient chain (never the JS getter above,
        // which tests override to throw) to the topmost
        // non-unmanaging ancestor. The visited guard is
        // fake-only safety; Mutter's chain cannot cycle.
        let ancestor: FakeWindow = this;
        let current: FakeWindow | null = this;
        const seen = new Set<FakeWindow>([this]);
        while (current !== null) {
            const parent = current.transientForWin as FakeWindow | null;
            if (parent === null || parent === undefined || seen.has(parent)) {
                break;
            }
            seen.add(parent);
            if (!parent.destroyed) {
                ancestor = parent;
            }
            current = parent;
        }
        return ancestor as unknown as WindowLike;
    }
    foreach_transient(func: (window: WindowLike) => boolean): void {
        // Modelled meta_window_foreach_transient over the
        // display DEFAULT roster: override-redirect and
        // unmanaging windows are never visited, and a window is
        // visited when its backing ancestor chain contains this
        // window, whatever its JS get_transient_for wrapper
        // does. Iteration stops when the callback returns
        // false, exactly like Mutter.
        const roster = this.ownerDisplay?.windows ?? [this];
        for (const win of roster) {
            if (win.override_redirect || win.destroyed) {
                continue;
            }
            let current = win.transientForWin as FakeWindow | null;
            const seen = new Set<FakeWindow>();
            let found = false;
            while (current !== null && current !== undefined && !seen.has(current)) {
                if (current === this) {
                    found = true;
                    break;
                }
                seen.add(current);
                current = current.transientForWin as FakeWindow | null;
            }
            if (found && !func(win as unknown as WindowLike)) {
                break;
            }
        }
    }
    is_on_all_workspaces(): boolean { return this.onAllWorkspaces; }
    is_always_on_all_workspaces(): boolean { return this.alwaysOnAll; }
    change_workspace(ws: WorkspaceLike): void {
        this.workspaceCalls.push(ws);
        // Modelled Mutter public change_workspace (51.1
        // window.c): the guard refuses an override-redirect
        // called window outright; otherwise the called window,
        // every foreach_transient descendant, and every ancestor
        // in the backing chain are moved in that order -
        // siblings move only when they are descendants or
        // ancestors of the called window, never by undirected
        // reachability. Each member is unstuck before its
        // equality check, exactly like
        // change_workspace_without_transients.
        if (this.override_redirect) {
            return;
        }
        const descendants: FakeWindow[] = [];
        this.foreach_transient((win): boolean => {
            descendants.push(win as unknown as FakeWindow);
            return true;
        });
        const ancestors: FakeWindow[] = [];
        {
            let current = this.transientForWin as FakeWindow | null;
            const seen = new Set<FakeWindow>([this]);
            while (current !== null && current !== undefined && !seen.has(current)) {
                ancestors.push(current);
                seen.add(current);
                current = current.transientForWin as FakeWindow | null;
            }
        }
        const owner = ws as unknown as { manager?: WorkspaceManagerLike | null } | null;
        for (const member of [this, ...descendants, ...ancestors]) {
            if (member.destroyed || member.override_redirect) {
                continue;
            }
            if (member.onAllWorkspaces) {
                member.onAllWorkspaces = false;
            }
            member.workspace = ws;
            if (owner?.manager) {
                member.manager = owner.manager;
            }
        }
    }
    move_to_monitor(monitor: number): void { this.monitor = monitor; this.monitorCalls.push(monitor); }
    is_above(): boolean { return this._above; }
    get_layer(): import("gi://Meta").StackLayer { return 2 as import("gi://Meta").StackLayer; }
    get_pid(): number { return 0; }
    actor: FakeWindowActor | null = null;

    get_compositor_private(): import("gi://Meta").WindowActorLike | null {
        if (this.destroyed) {
            return null;
        }
        if (this.actor === null) {
            this.actor = new FakeWindowActor(this);
        }
        return this.actor as unknown as import("gi://Meta").WindowActorLike;
    }
    maximize(_flags?: number): void { this.maximizedH = true; this.maximizedV = true; }
    unmaximize(flags?: number): void { this.unmaximizeFlags = flags ?? 0; this.maximizedH = false; this.maximizedV = false; }
    set_unmaximize_flags(flags: number): void { this.unmaximizeFlags = flags; }
    make_fullscreen(): void { this.fullscreen = true; }
    unmake_fullscreen(): void { this.fullscreen = false; }
    stick(): void { this.stickCalls += 1; }
    unstick(): void { this.stickCalls -= 1; }
    activate(_time: number): void { this.activated = true; }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    handlerTotal(): number {
        let total = 0;
        for (const list of this.handlers.values()) {
            total += list.length;
        }
        return total;
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

export class FakeWorkspace implements WorkspaceLike {
    idx: number;
    activatedAt: number | null = null;
    withFocusWin: WindowLike | null = null;
    manager: FakeManager | null = null;
    windows: WindowLike[] = [];
    activate(time: number): void { this.activatedAt = time; }
    activate_with_focus(win: WindowLike, time: number): void {
        this.withFocusWin = win;
        this.activatedAt = time;
        win.activate(time);
    }
    constructor(idx: number) { this.idx = idx; }
    index(): number { return this.idx; }
    readonly workAreas = new Map<number, Rectangle>();
    get_work_area_for_monitor(m: number): Rectangle { return this.workAreas.get(m) ?? { x: 0, y: 0, width: 1920, height: 1040 }; }
    get_work_area_all_monitors(): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    list_windows(): WindowLike[] { return this.windows; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

export class FakeStage {
    private handlers = new Map<number, { signal: string; callback: () => void }>();
    private nextId = 1;
    connectCalls = 0;

    connect(signal: string, callback: () => void): number {
        this.connectCalls += 1;
        const id = this.nextId;
        this.nextId += 1;
        this.handlers.set(id, { signal, callback });
        return id;
    }

    disconnect(id: number): void {
        this.handlers.delete(id);
    }

    fire(signal: string): void {
        for (const entry of [...this.handlers.values()]) {
            if (entry.signal === signal) {
                entry.callback();
            }
        }
    }
}

// Meta.CursorTracker fake: the `position-invalidated` signal
// the FFC lane subscribes to. Handlers are fireable by tests;
// connects/disconnects are recorded so missing-API and
// teardown cases can pin subscription counts exactly. When
// `connectThrows` is set the connect probe itself fails (the
// production lane must fail closed, never fall back).
export class FakeCursorTracker {
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    connectCount = 0;
    disconnectCount = 0;
    connectThrows = false;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        this.connectCount += 1;
        if (this.connectThrows) {
            throw new Error("fake cursor tracker connect refused");
        }
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    fire(signal = "position-invalidated"): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb();
        }
    }
    subscriberCount(signal = "position-invalidated"): number {
        return (this.handlers.get(signal) ?? []).length;
    }
}

export class FakeLaters {
    private nextId = 1;
    readonly pending = new Map<number, { when: number; cb: () => boolean }>();
    add(when: number, cb: () => boolean): number {
        const id = this.nextId;
        this.nextId += 1;
        this.pending.set(id, { when, cb });
        return id;
    }
    remove(id: number): void {
        this.pending.delete(id);
    }
    pendingCount(): number {
        return this.pending.size;
    }
    // Modelled stage before-update: laters run in MetaLaterType
    // order, each type's list snapshotted at its turn. Like
    // Mutter, a false result removes the later after invocation;
    // true leaves it registered unless the callback removed it.
    runPass(): void {
        for (let when = 0; when <= 5; when += 1) {
            const due = [...this.pending].filter(([, entry]) => entry.when === when);
            for (const [id, entry] of due) {
                if (this.pending.has(id) && entry.cb() !== true) {
                    this.pending.delete(id);
                }
            }
        }
    }
}

export class FakeManager implements WorkspaceManagerLike {
    workspaces: FakeWorkspace[] = [];
    activeIndex = 0;
    constructor(count: number) {
        for (let i = 0; i < count; i += 1) {
            const ws = new FakeWorkspace(i);
            ws.manager = this;
            this.workspaces.push(ws);
        }
    }
    // M3: when true the roster read throws (unreadable roster must
    // veto creation, never fabricate an empty before-roster).
    // No get_workspaces: annotated (skip) since Mutter 48.0, so
    // GJS has no binding for it on 48-51.
    throwOnRosterRead = false;
    get_n_workspaces(): number {
        if (this.throwOnRosterRead) {
            throw new Error("fake roster unreadable");
        }
        return this.workspaces.length;
    }
    get_workspace_by_index(index: number): WorkspaceLike | null { return this.workspaces[index] ?? null; }
    get_active_workspace(): WorkspaceLike | null { return this.workspaces[this.activeIndex] ?? this.workspaces[0] ?? null; }
    get_active_workspace_index(): number { return this.activeIndex; }
    // Modelled Mutter activation ordering (workspace.c
    // meta_workspace_activate_with_focus, 48.0/51.1): the active
    // workspace flips and "active-workspace-changed" is emitted
    // FIRST; calc-showing (which clears raw hidden) is queued
    // behind it and only runs in the modelled show pass. Flipping
    // here therefore leaves every window's hidden flag stale.
    modelActivate(index: number): void {
        this.activeIndex = index;
        this.fire("active-workspace-changed", this as never);
    }
    appendedWorkspaces: FakeWorkspace[] = [];
    removedWorkspaces: WorkspaceLike[] = [];
    // H1: GIR arity recordings pin append(activate, timestamp) and
    // remove(ws, timestamp) - a missing/shifted argument fails here.
    appendCalls: Array<{ via: string; activate: boolean; timestamp: number }> = [];
    removeCalls: Array<{ workspace: WorkspaceLike; timestamp: number }> = [];
    throwOnAppend = false;
    append_workspace(activate: boolean, timestamp: number): WorkspaceLike {
        this.appendCalls.push({ via: "append_workspace", activate, timestamp });
        if (this.throwOnAppend) {
            throw new Error("fake append refused");
        }
        const ws = new FakeWorkspace(this.workspaces.length);
        ws.manager = this;
        this.workspaces.push(ws);
        this.appendedWorkspaces.push(ws);
        return ws;
    }
    append_new_workspace(activate: boolean, timestamp: number): WorkspaceLike {
        this.appendCalls.push({ via: "append_new_workspace", activate, timestamp });
        if (this.throwOnAppend) {
            throw new Error("fake append refused");
        }
        const ws = new FakeWorkspace(this.workspaces.length);
        ws.manager = this;
        this.workspaces.push(ws);
        this.appendedWorkspaces.push(ws);
        return ws;
    }
    remove_workspace(workspace: WorkspaceLike, timestamp: number): void {
        this.removeCalls.push({ workspace, timestamp });
        const index = this.workspaces.indexOf(workspace as FakeWorkspace);
        if (index >= 0) {
            this.workspaces.splice(index, 1);
        }
        this.removedWorkspaces.push(workspace);
    }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

// Backend monitor-manager fake: connector join plus a fireable
// monitors-changed signal (the hotplug seam signal-wiring owns).
export class FakeMonitorManager {
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;

    readonly monitorIndices = new Map<string, number>();
    get_monitor_for_connector(connector: string): number {
        return this.monitorIndices.get(connector) ?? 0;
    }
    get_monitors(): unknown[] {
        return [];
    }
    get_logical_monitors(): unknown[] {
        return [];
    }
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

export class FakeDisplay implements DisplayLike {
    manager: FakeManager;
    windows: FakeWindow[];
    focus: FakeWindow | null;
    // Every inhibit of a focused-family member, recorded by
    // FakeWindow.inhibit_mapped. Success paths keep this empty.
    inhibitViolations: string[] = [];
    // Display-wide last_user_time model for activation-refusal
    // modelling in tests (meta_window_activate_full stale check).
    lastUserTime = 0;
    readonly laters = new FakeLaters();
    private compositor: { get_laters(): FakeLaters } | null = null;
    get_compositor(): { get_laters(): FakeLaters } {
        if (this.compositor === null) {
            const laters = this.laters;
            this.compositor = { get_laters: (): FakeLaters => laters };
        }
        return this.compositor;
    }
    // The backend cursor tracker for this display's backend
    // fake (installFakeGlobal owns the object; tests reach it
    // through the installed scope). Null-accessor modelling
    // lives in the harness, which may omit get_cursor_tracker.
    readonly cursorTracker = new FakeCursorTracker();
    // Modelled calc-showing pass followed by the laters pass
    // (display.c queue + meta-later.c on_before_update): windows
    // that should show on the active workspace (or sticky) clear
    // raw hidden; the rest set it. Laters then run in type order,
    // so a BEFORE_REDRAW later always lands after this pass,
    // including when no window was shown at all. FFC coalesced
    // checks are BEFORE_REDRAW laters too, so a FFC test's
    // modelled redraw pass runs them (schedule, never poll).
    modelShowPass(): void {
        const active = this.manager.get_active_workspace();
        for (const win of this.windows) {
            const located = win.workspace !== null && win.workspace !== undefined
                && (win.workspace === active || win.onAllWorkspaces || win.alwaysOnAll);
            win.hidden = !(located && win.showing_on_its_workspace());
        }
        this.laters.runPass();
    }
    constructor(manager: FakeManager, windows: FakeWindow[], focus: FakeWindow | null) {
        this.manager = manager;
        this.windows = windows;
        this.focus = focus;
        // Bind every listed window to this manager so the
        // on-all-workspaces home read resolves the active
        // workspace even for windows homed on a plain fixture
        // workspace carrying no manager of its own.
        for (const win of windows) {
            win.manager = manager;
            win.ownerDisplay = this;
        }
    }
    // Spawn/bind a later window: owning display and manager are
    // bound exactly like the constructor roster, so the crash
    // recording above is live for newcomers too.
    addWindow(win: FakeWindow): void {
        win.manager = this.manager;
        win.ownerDisplay = this;
        this.windows.push(win);
    }
    get_workspace_manager(): WorkspaceManagerLike { return this.manager; }
    listAllWindowsCalls = 0;
    list_all_windows(): WindowLike[] { this.listAllWindowsCalls += 1; return this.windows; }
    get_tab_list(_f: number, _w: WorkspaceLike | null): WindowLike[] { return this.windows; }
    get_focus_window(): WindowLike | null { return this.focus; }
    monitorGeometries: Rectangle[] = [{ x: 0, y: 0, width: 1920, height: 1080 }];
    get_n_monitors(): number { return this.monitorGeometries.length; }
    get_monitor_geometry(m: number): Rectangle { return this.monitorGeometries[m] ?? this.monitorGeometries[0] ?? { x: 0, y: 0, width: 1920, height: 1080 }; }
    get_monitor_scale(_m: number): number { return 1; }
    get_primary_monitor(): number { return 0; }
    get_current_monitor(): number { return 0; }
    get_current_time(): number { return 42; }
    unset_input_focus(_time: number): void { this.focus = null; }
    monitorFullscreen = false;
    get_monitor_in_fullscreen(_m: number): boolean { void _m; return this.monitorFullscreen; }
    // Shortcut conflict probe recordings: every probed chord in
    // call order; ids start at 101, conflicts return 0 (NONE).
    acceleratorChords: string[] = [];
    acceleratorConflicts = new Set<string>();
    // "nonboolean" makes ungrab_accelerator return an unreadable
    // value the extension adapter must throw on (never coerce);
    // every attempt is recorded so binder retries are observable.
    ungrabMode: "true" | "nonboolean" = "true";
    ungrabAttempts: number[] = [];
    private nextAcceleratorId = 100;
    grab_accelerator(chord: string, _flags?: number): number {
        this.acceleratorChords.push(chord);
        if (this.acceleratorConflicts.has(chord)) {
            return 0;
        }
        this.nextAcceleratorId += 1;
        return this.nextAcceleratorId;
    }
    ungrab_accelerator(_id: number): boolean {
        this.ungrabAttempts.push(_id);
        if (this.ungrabMode === "nonboolean") {
            return undefined as unknown as boolean;
        }
        return true;
    }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

export function readyConfig(): DisplayConfigState {
    return {
        kind: "ready",
        rows: [{
            out: "o-HDMI-1",
            connector: "HDMI-1",
            manufacturer: "ACME",
            model: "Mon",
            serial: "S1",
            full: null,
            work: null,
            scale: null,
            monitorIndex: 0,
        }],
    };
}

export function shellHost(display: DisplayLike, ids: WorkspaceLifetimeIds = new WorkspaceLifetimeIds()): ShellHost {
    return {
        display,
        layoutMonitors: [{}],
        getOverviewVisible: (): boolean => false,
        monitorForConnector: (): number => 0,
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> | null => listWorkspaces(display.get_workspace_manager()),
        workspaceIdOf: (ws: WorkspaceLike): string => ids.idFor(ws),
        workspacesOnlyOnPrimary: false,
    };
}

export function replyShell(windows: WorldReply["windows"], extra: Partial<WorldReply> = {}): WorldReply {
    return {
        adapter: "adapter-1",
        gen: "gen-1",
        req: "req-1",
        obs: "1",
        rev: "1",
        ready: true,
        consumed: true,
        scopes: [],
        workspaces: [
            { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [{ out: "o0", view: "ws-a", mode: "tiled", hold: "" }],
        windows,
        transfers: [],
        focusRequest: null,
        dragPreview: null,
        gestureSettled: null,
        gestureAssoc: null,
        gestureSettledAssoc: null,
        operationSettled: [],
        switchSettled: [],
        diagnostics: [],
        nativeCreations: [],
        warpRequest: null,
        intentDesired: [],
        presentation: {
            foreground: "",
            border: { visible: false, reason: "no-target", subject: null, outsets: null, width: null, radius: null, witness: null },
            underlay: { status: "hidden", reason: "idle", baseRev: null },
            rev: "1",
            suspendedOutput: null,
            pager: [],
        },
        source: "src-1",
        nativeInvalid: "0",
        clock: "0",
        ...extra,
    } as WorldReply;
}

export function applyHost(opts: {
    windows: Map<string, WindowLike>;
    focused: string | null;
    // Clear-spend reads: focusedUnknown makes the proved-foreground
    // read unproved; locked drives the session-lock veto (absent
    // reads proved-unlocked in this fake); unsetCalls counts
    // unsetInputFocus calls, unsetThrows makes it throw.
    focusedUnknown?: boolean;
    locked?: boolean;
    unsetCalls?: { value: number };
    unsetThrows?: boolean;
    overview?: boolean | null;
    scope: readonly string[];
    workspaceIds?: WorkspaceLifetimeIds;
    workspaceObjects?: Record<string, WorkspaceLike>;
    liveView?: { out: string; ws: string } | null;
    primaryOut?: string | null;
    primaryOnly?: boolean;
    monitorIndexByOut?: Record<string, number>;
    dynamic?: boolean;
    complete?: boolean;
    spentCreationOps?: readonly string[];
    liveFullscreen?: (win: WindowLike) => boolean | null;
    liveSticky?: (win: WindowLike) => boolean | null;
    liveMembership?: (win: WindowLike) => { out: string; ws: string } | null;
    focusFollowsCursorProved?: () => boolean;
    rosterNativeIds?: () => string[] | null;
    createWorkspace?: () => WorkspaceLike | null;
    removeWorkspace?: (ws: WorkspaceLike) => boolean;
    windowCount?: (ws: WorkspaceLike) => number | null;
    nowMs?: () => string;
    nowMsClock?: { value: string };
    ownedMode?: boolean;
    isSuppressedByUs?: (win: WindowLike) => boolean;
    hideDepartingFamily?: NonNullable<ApplyHost["hideDepartingFamily"]>;
    grabActive?: () => boolean;
    memberAttemptedSet?: Set<string>;
    stickyAttemptedByWin?: Map<string, string>;
    previousLogicalHome?: (win: string) => { out: string; ws: string } | null;
    ownedFamilyOf?: (win: WindowLike) => readonly WindowLike[] | null;
}): ApplyHost {
    let frameSeq = 0;
    const pendingWaylandResizes = new Map<string, PendingWaylandResize>();
    const memberAttemptedSet = opts.memberAttemptedSet ?? new Set<string>();
    const stickyAttemptedByWin = opts.stickyAttemptedByWin ?? new Map<string, string>();
    const focusClearSpentSet = new Set<string>();
    const ids = opts.workspaceIds ?? new WorkspaceLifetimeIds();
    return {
        displayLastUserTime: (): number => 42,
        isStillListed: (win: WindowLike): boolean => [...opts.windows.values()].includes(win),
        overviewVisible: (): boolean | null => opts.overview === undefined ? false : opts.overview,
        readLiveFrame: (win: WindowLike) => readFrameRect(win),
        readLiveMembership: (win: WindowLike) => {
            if (opts.liveMembership) {
                return opts.liveMembership(win);
            }
            const ws = win.get_workspace();
            return ws === null ? null : { out: "o0", ws: ids.idFor(ws) };
        },
        readLiveFullscreen: (win: WindowLike): boolean | null => opts.liveFullscreen ? opts.liveFullscreen(win) : win.is_fullscreen(),
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => opts.liveSticky ? opts.liveSticky(win) : win.is_always_on_all_workspaces(),
        resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null => opts.workspaceObjects?.[nativeId] ?? null,
        readLiveView: (): { out: string; ws: string } | null => opts.liveView ?? null,
        primaryOutputId: (): string | null => opts.primaryOut ?? null,
        workspacesOnlyOnPrimary: (): boolean => opts.primaryOnly === true,
        monitorIndexOfOut: (out: string): number | null => opts.monitorIndexByOut?.[out] ?? (out === "o0" ? 0 : null),
        nativeDynamicRoster: (): boolean => opts.dynamic === true,
        inventoryComplete: (): boolean => opts.complete !== false,
        creationSpent: (op: string): boolean => opts.spentCreationOps?.includes(op) === true,
        rosterNativeIds: (): string[] | null => opts.rosterNativeIds ? opts.rosterNativeIds() : null,
        createNativeWorkspace: (): WorkspaceLike | null => opts.createWorkspace ? opts.createWorkspace() : null,
        removeNativeWorkspace: (ws: WorkspaceLike): boolean => opts.removeWorkspace ? opts.removeWorkspace(ws) : false,
        workspaceWindowCount: (ws: WorkspaceLike): number | null => {
            if (opts.windowCount) {
                return opts.windowCount(ws);
            }
            try {
                // Mirror production exactly: only an exact
                // is_on_all_workspaces()===true read is excluded;
                // exact false counts, anything else keeps.
                const listed = ws.list_windows();
                if (!Array.isArray(listed)) {
                    return null;
                }
                let occupants = 0;
                for (const win of listed) {
                    let onAll: boolean | null = null;
                    try {
                        const probe = typeof win.is_on_all_workspaces === "function"
                            ? win.is_on_all_workspaces()
                            : null;
                        onAll = probe === true ? true : probe === false ? false : null;
                    } catch (error) {
                        void error;
                        onAll = null;
                    }
                    if (onAll === null) {
                        return null;
                    }
                    if (!onAll) {
                        occupants += 1;
                    }
                }
                return occupants;
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWindow: (winId: string): WindowLike | null => opts.windows.get(winId) ?? null,
        focusedWinId: (): string | null => opts.focused,
        provedForeground: (): string | null | undefined => (opts.focusedUnknown === true ? undefined : opts.focused),
        sessionLocked: (): boolean => opts.locked === true,
        unsetInputFocus: (): boolean => {
            if (opts.unsetCalls !== undefined) {
                opts.unsetCalls.value += 1;
            }
            if (opts.unsetThrows === true) {
                throw new Error("unset failed");
            }
            opts.focused = null;
            return true;
        },
        focusClearSpent: (id: string, rev: string): boolean => focusClearSpentSet.has(`${id}\u0000${rev}`),
        markFocusClearSpent: (id: string, rev: string): void => { focusClearSpentSet.add(`${id}\u0000${rev}`); },
        ...(opts.focusFollowsCursorProved === undefined
            ? {}
            : { focusFollowsCursorProved: opts.focusFollowsCursorProved }),
        ...(opts.ownedMode === undefined ? {} : { ownedMode: opts.ownedMode }),
        ...(opts.isSuppressedByUs === undefined ? {} : { isSuppressedByUs: opts.isSuppressedByUs }),
        ...(opts.hideDepartingFamily === undefined ? {} : { hideDepartingFamily: opts.hideDepartingFamily }),
        ...(opts.grabActive === undefined ? {} : { grabActive: opts.grabActive }),
        memberAttempted: (op: string, win: string): boolean => memberAttemptedSet.has(`${op}/${win}`),
        markMemberAttempted: (op: string, win: string): void => { memberAttemptedSet.add(`${op}/${win}`); },
        stateAttempted: (win: string, property: string, target: boolean, cmdSeq: string | null): boolean =>
            property === "sticky"
            && stickyAttemptedByWin.get(win) === `${target}/${cmdSeq}`,
        markStateAttempted: (win: string, property: string, target: boolean, cmdSeq: string | null): void => {
            if (property === "sticky") {
                stickyAttemptedByWin.set(win, `${target}/${cmdSeq}`);
            }
        },
        clearStateAttempted: (win: string, property: string): void => {
            if (property === "sticky") {
                stickyAttemptedByWin.delete(win);
            }
        },
        ...(opts.previousLogicalHome === undefined ? {} : { previousLogicalHome: opts.previousLogicalHome }),
        ...(opts.ownedFamilyOf === undefined ? {} : { ownedFamilyOf: opts.ownedFamilyOf }),
        inScope: (winId: string): boolean => {
            if (opts.scope.length === 0) {
                return true;
            }
            const win = opts.windows.get(winId);
            return win !== undefined && windowMatchesScope(win, opts.scope);
        },
        nowMs: (): string => opts.nowMsClock ? opts.nowMsClock.value : opts.nowMs ? opts.nowMs() : "100",
        nextFrameAttemptId: (): string => String(++frameSeq),
        pendingWaylandResizes,
    };
}


export function observedFact(win: string, rect: { x: number; y: number; w: number; h: number }, fullScreen = false): import("../../src/observe").ObservedWindowFact {
    return {
        win, out: "o0", rect, nativeWs: "w0",
        minimized: false, hidden: false, fullScreen, fullScreenable: true, maximized: false, maximizeFlags: 0,
        alwaysOnAllWorkspaces: false, above: false, below: null,
        modal: false, transient: false, transientFor: null, resizable: null,
        hints: { minW: null, minH: null, maxW: null, maxH: null },
        title: "t", appId: "App", windowType: "normal", wantsInput: true,
    };
}
