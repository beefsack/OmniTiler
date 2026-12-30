// Stage 3 visibility module: family hide/show/release under a
// Shell fake that enforces the section 5 crash invariant after
// every mutating step (each inhibit, uninhibit, focus change,
// reparent, window add/close, and signal fire). The fake models
// Mutter's hide -> focus_ancestor_or_mru_window ->
// meta_window_focus(get_modal_transient) -> flush chain: a
// modelled visibility pass records a crash when the focus
// fallback would redirect through a shown ancestor's modal
// chain onto the focused window being hidden, re-running its
// hide inside itself. Assertions are on window state (counts,
// focus, recorded operations), not on result vocabulary.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WindowType, WorkspaceLike } from "gi://Meta";
import OmnitilerExtension from "../src/extension";
import { fenceLocalAuthority, retireAuthority } from "../src/capture-loop";
import { GnomeTransportError } from "../src/dbus-client";
import { createState, OWNED_DEV_ENV_KEY, type RuntimeState } from "../src/runtime-state";
import {
    GnomeVisibility,
    createStateVisibility,
    type VisibilityHost,
} from "../src/visibility";
import { GnomeWorldClient } from "../src/world-client";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import { cleanGlobal, installFakeGlobal, shortcutSettings } from "./support/shell-harness";
import { __firePrepareForSleep, __setLogindOwner } from "./gjs/Gio";
import { __flushGlue, __setTimeoutFailure } from "./gjs/GLib";
import { __resetMain, layoutManager } from "./gjs/main";
import { gjsFake } from "./gjs/state";

const NORMAL = 0;
const DOCK = 2;
const DIALOG = 3;
const MODAL_DIALOG = 4;
const POPUP_MENU = 10;

class VisWindow extends FakeWindow {
    visDisplay: VisDisplay | null = null;
    gone = false;
    throwOnTransient = false;
    throwOnType = false;
    throwOnSticky = false;
    inhibitCalls = 0;
    uninhibitCalls = 0;
    nextInhibitsToThrow = 0;
    nextUninhibitsToThrow = 0;
    throwAfterInhibit = false;
    throwAfterUninhibit = false;
    throwNextInhibitedRead = false;
    onInhibit: (() => void) | null = null;
    onUninhibit: (() => void) | null = null;

    override inhibit_mapped(): void {
        this.inhibitCalls += 1;
        const display = this.visDisplay;
        if (display !== null && display.focus === this) {
            display.violations.push(`inhibit-focused seq=${this.stableSequence}`);
        }
        if (this.gone) {
            throw new Error("inhibit on gone window");
        }
        if (this.nextInhibitsToThrow > 0) {
            this.nextInhibitsToThrow -= 1;
            throw new Error("injected inhibit failure");
        }
        super.inhibit_mapped();
        if (display !== null) {
            display.ops.push(`I${this.stableSequence}`);
        }
        this.onInhibit?.();
        display?.checkStepInvariant();
        if (this.throwAfterInhibit) {
            throw new Error("inhibit landed then threw");
        }
    }

    override uninhibit_mapped(): void {
        this.uninhibitCalls += 1;
        if (this.gone) {
            throw new Error("uninhibit on gone window");
        }
        if (this.nextUninhibitsToThrow > 0) {
            this.nextUninhibitsToThrow -= 1;
            throw new Error("injected uninhibit failure");
        }
        super.uninhibit_mapped();
        const display = this.visDisplay;
        if (display !== null) {
            display.ops.push(`U${this.stableSequence}`);
            this.onUninhibit?.();
            display.checkStepInvariant();
        }
        if (this.throwAfterUninhibit) {
            throw new Error("uninhibit landed then threw");
        }
    }

    override is_mapped_inhibited(): boolean {
        if (this.throwNextInhibitedRead) {
            this.throwNextInhibitedRead = false;
            throw new Error("injected inhibited-read failure");
        }
        if (this.gone) {
            throw new Error("read on gone window");
        }
        return super.is_mapped_inhibited();
    }

    override get_transient_for(): WindowLike | null {
        if (this.throwOnTransient) {
            throw new Error("unreadable transient-for");
        }
        return super.get_transient_for();
    }

    override get_window_type(): WindowType {
        if (this.throwOnType) {
            throw new Error("unreadable window type");
        }
        return super.get_window_type();
    }

    override is_on_all_workspaces(): boolean {
        if (this.throwOnSticky) {
            throw new Error("unreadable sticky");
        }
        return super.is_on_all_workspaces();
    }
}

class VisDisplay extends FakeDisplay {
    violations: string[] = [];
    ops: string[] = [];

    constructor(manager: FakeManager, windows: VisWindow[], focus: VisWindow | null) {
        super(manager, windows, focus);
        for (const win of windows) {
            win.visDisplay = this;
        }
    }

    list(): VisWindow[] {
        // Windows are VisWindows by construction in this suite.
        const wins: FakeWindow[] = this.windows;
        return wins as VisWindow[];
    }

    addWindow(win: VisWindow): void {
        win.visDisplay = this;
        win.manager = this.manager;
        this.windows.push(win);
        this.checkStepInvariant();
    }

    removeWindow(win: VisWindow): void {
        const index = this.windows.indexOf(win);
        if (index >= 0) {
            this.windows.splice(index, 1);
        }
        if (this.focus === win) {
            this.focus = null;
        }
        this.checkStepInvariant();
    }

    reparent(win: VisWindow, parent: VisWindow | null): void {
        win.transientForWin = parent;
        this.checkStepInvariant();
    }

    setFocus(win: VisWindow | null): void {
        this.focus = win;
        this.checkStepInvariant();
    }

    override unset_input_focus(_time: number): void {
        this.focus = null;
        this.checkStepInvariant();
    }

    override fire(signal: string, ...args: never[]): void {
        super.fire(signal, ...args);
        this.checkStepInvariant();
    }

    isModal(win: VisWindow): boolean {
        return win.windowType === MODAL_DIALOG;
    }

    parentOf(win: VisWindow): VisWindow | null {
        const parent = win.transientForWin;
        return parent instanceof VisWindow ? parent : null;
    }

    // Ancestors reached by following modal owners upward from win
    // (get_modal_transient's step chain, reversed).
    modalAncestors(win: VisWindow): VisWindow[] {
        const out: VisWindow[] = [];
        let current: VisWindow = win;
        const seen = new Set<VisWindow>([win]);
        while (this.isModal(current)) {
            const parent = this.parentOf(current);
            if (parent === null || !this.list().includes(parent) || seen.has(parent)) {
                break;
            }
            out.push(parent);
            seen.add(parent);
            current = parent;
        }
        return out;
    }

    // Faithful get_modal_transient: restart the roster scan per
    // step, stepping only onto modal-dialog children.
    getModalTransient(win: VisWindow): VisWindow | null {
        let modal: VisWindow = win;
        const seen = new Set<VisWindow>([win]);
        for (;;) {
            let stepped: VisWindow | null = null;
            for (const candidate of this.list()) {
                if (this.parentOf(candidate) === modal && this.isModal(candidate)) {
                    stepped = candidate;
                    break;
                }
            }
            if (stepped === null || seen.has(stepped)) {
                break;
            }
            seen.add(stepped);
            modal = stepped;
        }
        return modal === win ? null : modal;
    }

    locatedOnActive(win: VisWindow): boolean {
        const active = this.manager.get_active_workspace();
        return win.workspace === active || win.onAllWorkspaces || win.alwaysOnAll;
    }

    shouldShow(win: VisWindow): boolean {
        return this.locatedOnActive(win)
            && !win.minimized
            && !win.showingDesktop
            && win.mappedInhibitCount === 0;
    }

    focusable(win: VisWindow): boolean {
        return !win.gone && win.windowType !== DOCK && this.shouldShow(win);
    }

    // Step invariant: a focused inhibited window reachable through
    // a shown window's modal chain is the crash precondition.
    checkStepInvariant(): void {
        const focused = this.focus instanceof VisWindow ? this.focus : null;
        if (focused === null || focused.mappedInhibitCount === 0) {
            return;
        }
        for (const ancestor of this.modalAncestors(focused)) {
            if (ancestor.mappedInhibitCount === 0 && this.getModalTransient(ancestor) !== null) {
                const target = this.getModalTransient(ancestor);
                if (target === focused) {
                    this.violations.push(
                        `crash-shape: focused seq=${focused.stableSequence} hidden under shown seq=${ancestor.stableSequence}`,
                    );
                    return;
                }
            }
        }
    }

    // Modelled Mutter visibility pass (display.c
    // update_window_visibilities -> meta_window_hide ->
    // focus_ancestor_or_mru_window -> meta_window_focus ->
    // get_modal_transient -> flush): records a crash when the
    // fallback would focus the window being hidden itself.
    runPass(): void {
        for (const win of this.list()) {
            if (this.focus !== win || this.shouldShow(win)) {
                continue;
            }
            if (!this.locatedOnActive(win) || win.showingDesktop) {
                continue;
            }
            // Nearest focusable transient ancestor first.
            let ancestor: VisWindow | null = null;
            let current = this.parentOf(win);
            const seen = new Set<VisWindow>([win]);
            while (current !== null && !seen.has(current)) {
                seen.add(current);
                if (this.focusable(current) && !current.hidden) {
                    ancestor = current;
                    break;
                }
                current = this.parentOf(current);
            }
            if (ancestor === null) {
                // MRU fallback: roster reverse order stands in.
                const reversed = [...this.list()].reverse();
                ancestor = reversed.find((w) => w !== win && this.focusable(w)) ?? null;
            }
            if (ancestor === null) {
                continue;
            }
            const target = this.getModalTransient(ancestor) ?? ancestor;
            if (target === win) {
                this.violations.push(
                    `crash-pass: seq=${win.stableSequence} re-hid inside its own focus fallback`,
                );
            }
        }
        super.modelShowPass();
    }
}

// Independent family computation for the block-end invariant (the
// production walk is pinned separately by exact hide-effect tests).
function independentFamilies(windows: VisWindow[]): Map<VisWindow, VisWindow[]> {
    const roster = new Set(windows);
    const rootOf = (win: VisWindow): VisWindow | null => {
        let current = win;
        const seen = new Set<VisWindow>([win]);
        for (;;) {
            if (current.windowType !== MODAL_DIALOG) {
                return current;
            }
            const parent = current.transientForWin instanceof VisWindow
                ? current.transientForWin
                : null;
            if (parent === null) {
                return current;
            }
            if (!roster.has(parent) || seen.has(parent)) {
                return null;
            }
            seen.add(parent);
            current = parent;
        }
    };
    const families = new Map<VisWindow, VisWindow[]>();
    for (const win of windows) {
        const root = rootOf(win);
        if (root === null) {
            continue;
        }
        const members = families.get(root) ?? [];
        if (!members.includes(win)) {
            members.push(win);
        }
        families.set(root, members);
    }
    return families;
}

// `ignore` scopes out windows another authority hid: their shape
// is that authority's, and the armed sweep is what drains them.
function assertBlockInvariant(display: VisDisplay, ignore?: ReadonlySet<VisWindow>, label?: string): void {
    const problems: string[] = [];
    for (const [, members] of independentFamilies(display.list())) {
        for (const member of members) {
            if (member.mappedInhibitCount === 0 || (ignore?.has(member) ?? false)) {
                continue;
            }
            // Ancestor-closed along modal steps within the family.
            let current: VisWindow | null = member;
            const seen = new Set<VisWindow>([member]);
            while (current !== null && current.windowType === MODAL_DIALOG) {
                const parent: VisWindow | null = current.transientForWin instanceof VisWindow
                    ? current.transientForWin
                    : null;
                if (parent === null || !display.list().includes(parent) || seen.has(parent)) {
                    break;
                }
                seen.add(parent);
                if (members.includes(parent) && parent.mappedInhibitCount === 0) {
                    problems.push(
                        `seq=${member.stableSequence} hidden under shown family ancestor seq=${parent.stableSequence}`,
                    );
                }
                current = parent;
            }
        }
    }
    assert.deepEqual(problems, [], label ?? "block invariant problems");
    // Focused crash shapes naming an ignored (foreign-hidden)
    // window are that authority's shape, recorded when focus
    // landed on it before our ledger-only handler could act.
    const ignoredSeqs = new Set([...(ignore ?? [])].map((w) => w.stableSequence));
    const relevantViolations = display.violations.filter((violation) => {
        const match = /seq=(\d+)/.exec(violation);
        return match === null || !ignoredSeqs.has(Number(match[1]));
    });
    assert.deepEqual(relevantViolations, [], label ?? "block invariant violations");
}

function describeState(display: VisDisplay): string {
    const focusSeq = display.focus instanceof VisWindow ? display.focus.stableSequence : null;
    const rows = display.list().map((w) => {
        const parent = w.transientForWin instanceof VisWindow ? w.transientForWin.stableSequence : null;
        return `${w.stableSequence}:t${w.windowType}p${parent}c${w.mappedInhibitCount}${w.throwOnTransient ? "T" : ""}${w.throwOnType ? "Y" : ""}`;
    });
    return `focus=${focusSeq} [${rows.join(" ")}] violations=[${display.violations.join(";")}]`;
}

interface MakeVisOptions {
    armed?: boolean;
    hideable?: (win: VisWindow) => boolean;
    target?: object;
    primaryOnly?: boolean;
    primaryIndex?: number | null;
    clearFocusImpl?: (display: VisDisplay) => void;
    listCounter?: { count: number };
    holdableInScope?: boolean;
    throwOnFocusRead?: boolean;
}

function makeVis(display: VisDisplay, opts: MakeVisOptions = {}): { vis: GnomeVisibility; armed: { value: boolean } } {
    const armed = { value: opts.armed ?? true };
    const host: VisibilityHost = {
        listWindows: (): readonly WindowLike[] | null => {
            if (opts.listCounter) {
                opts.listCounter.count += 1;
            }
            return display.list_all_windows();
        },
        getFocusWindow: (): WindowLike | null => {
            if (opts.throwOnFocusRead === true) {
                throw new Error("focus read refused");
            }
            return display.get_focus_window();
        },
        clearFocus: (): boolean => {
            if (opts.clearFocusImpl) {
                opts.clearFocusImpl(display);
            } else {
                display.unset_input_focus(42);
            }
            return true;
        },
        isMemberHideable: (win: WindowLike): boolean =>
            opts.hideable ? opts.hideable(win as VisWindow) : true,
        isNewWindowHoldable: (): boolean => opts.holdableInScope ?? true,
        isArmed: (): boolean => armed.value,
        capabilityTarget: (): object | null => opts.target ?? VisWindow.prototype,
        primaryOnly: (): boolean => opts.primaryOnly ?? false,
        primaryMonitorIndex: (): number | null => opts.primaryIndex ?? 0,
        logger: {
            info(): void { /* silent */ },
            warn(): void { /* silent */ },
            debug(): void { /* silent */ },
        },
    };
    return { vis: new GnomeVisibility(host), armed };
}

let nextSeq = 1000;
function visWin(
    display: VisDisplay,
    opts: {
        type?: number;
        parent?: VisWindow | null;
        monitor?: number;
        onAll?: boolean;
        always?: boolean;
        minimized?: boolean;
    } = {},
): VisWindow {
    const active = display.manager.get_active_workspace() as WorkspaceLike;
    const win = new VisWindow(nextSeq, "App", { x: 0, y: 0, width: 200, height: 200 }, active);
    nextSeq += 1;
    win.windowType = opts.type ?? NORMAL;
    win.transientForWin = opts.parent ?? null;
    win.monitor = opts.monitor ?? 0;
    win.onAllWorkspaces = opts.onAll ?? false;
    win.alwaysOnAll = opts.always ?? false;
    win.minimized = opts.minimized ?? false;
    display.addWindow(win);
    return win;
}

function fixture(): { manager: FakeManager; display: VisDisplay } {
    const manager = new FakeManager(2);
    const display = new VisDisplay(manager, [], null);
    return { manager, display };
}

function counts(wins: VisWindow[]): number {
    return wins.reduce((sum, win) => sum + win.mappedInhibitCount, 0);
}

describe("visibility families", () => {
    it("judges non-modal dialogs alone and modal chains whole, by hide effects", () => {
        const { display } = fixture();
        const p = visWin(display);
        const n = visWin(display, { type: DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: n });
        const p2 = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p2 });
        const n2 = visWin(display, { type: DIALOG, parent: m });
        const { vis } = makeVis(display);
        // P <- N(non-modal) <- D(modal): family is {N, D}.
        assert.equal(vis.hideFamilyContaining(d), true);
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(n.mappedInhibitCount, 1);
        assert.equal(d.mappedInhibitCount, 1);
        assert.equal(vis.showFamilyContaining(d), true);
        // P2 <- M(modal) <- N2(non-modal): families {P2, M} and {N2}.
        assert.equal(vis.hideFamilyContaining(n2), true);
        assert.equal(n2.mappedInhibitCount, 1);
        assert.equal(m.mappedInhibitCount, 0);
        assert.equal(vis.showFamilyContaining(n2), true);
        assert.equal(vis.hideFamilyContaining(m), true);
        assert.equal(p2.mappedInhibitCount, 1);
        assert.equal(m.mappedInhibitCount, 1);
        assert.equal(n2.mappedInhibitCount, 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("hides a focused nested modal family ancestors-first with focus cleared first", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m1 = visWin(display, { type: MODAL_DIALOG, parent: p });
        const m2 = visWin(display, { type: MODAL_DIALOG, parent: m1 });
        display.setFocus(m2);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(m2), true);
        assert.equal(display.focus, null);
        assert.deepEqual(display.ops, [`I${p.stableSequence}`, `I${m1.stableSequence}`, `I${m2.stableSequence}`]);
        display.runPass();
        assertBlockInvariant(display);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.deepEqual(
            display.ops.slice(3),
            [`U${m2.stableSequence}`, `U${m1.stableSequence}`, `U${p.stableSequence}`],
        );
    });

    it("early departure: refuses a family holding live focus without clearing or hiding, unrelated hide still lands", () => {
        const { display } = fixture();
        const root = visWin(display);
        const modal = visWin(display, { type: MODAL_DIALOG, parent: root });
        const unrelated = visWin(display);
        // The retained target sits inside this departing family.
        display.setFocus(modal);
        let clearCalls = 0;
        const { vis } = makeVis(display, {
            clearFocusImpl: (d) => { clearCalls += 1; d.unset_input_focus(42); },
        });
        assert.equal(vis.hideFamilyContaining(root, true), false);
        assert.equal(clearCalls, 0, "no focus clear before refusal");
        assert.equal(counts([root, modal]), 0, "no family member hidden");
        assert.equal(display.focus, modal, "live focus untouched");
        // An eligible unrelated family still hides in the same mode.
        assert.equal(vis.hideFamilyContaining(unrelated, true), true);
        assert.equal(unrelated.mappedInhibitCount, 1);
        assert.equal(display.focus, modal);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("early departure: a focus shift onto a later family during an earlier hide refuses that family, later unrelated hide still lands", () => {
        const { display } = fixture();
        const target = visWin(display);
        const first = visWin(display);
        const laterRoot = visWin(display);
        const laterModal = visWin(display, { type: MODAL_DIALOG, parent: laterRoot });
        const unrelated = visWin(display);
        display.setFocus(target);
        first.onInhibit = () => { display.setFocus(laterModal); };
        let clearCalls = 0;
        const { vis } = makeVis(display, {
            clearFocusImpl: (d) => { clearCalls += 1; d.unset_input_focus(42); },
        });
        assert.equal(vis.hideFamilyContaining(first, true), true, "earlier unrelated hide lands");
        assert.equal(first.mappedInhibitCount, 1);
        assert.equal(display.focus, laterModal, "hiding the earlier family shifted focus into the later family");
        assert.equal(vis.hideFamilyContaining(laterRoot, true), false, "re-read focus belongs to this family");
        assert.equal(clearCalls, 0, "no focus clear before refusal");
        assert.equal(counts([laterRoot, laterModal]), 0, "later family stays shown");
        assert.equal(display.focus, laterModal);
        assert.equal(vis.hideFamilyContaining(unrelated, true), true, "eligible unrelated hide still lands");
        assert.equal(unrelated.mappedInhibitCount, 1);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("early departure: unknown focus fails closed without clearing or hiding", () => {
        const { display } = fixture();
        const root = visWin(display);
        const modal = visWin(display, { type: MODAL_DIALOG, parent: root });
        display.setFocus(modal);
        let clearCalls = 0;
        const { vis } = makeVis(display, {
            throwOnFocusRead: true,
            clearFocusImpl: (d) => { clearCalls += 1; d.unset_input_focus(42); },
        });
        assert.equal(vis.hideFamilyContaining(root, true), false);
        assert.equal(clearCalls, 0);
        assert.equal(counts([root, modal]), 0);
        assert.equal(display.focus, modal);
    });

    it("unavailable API and disarmed host refuse without touching counts", () => {
        const { display } = fixture();
        const p = visWin(display);
        const off = makeVis(display, { target: {} });
        assert.equal(off.vis.available, false);
        assert.equal(off.vis.hideFamilyContaining(p), false);
        assert.equal(p.mappedInhibitCount, 0);
        const { vis, armed } = makeVis(display);
        armed.value = false;
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(p.mappedInhibitCount, 0);
        // Ledger release still works while disarmed.
        armed.value = true;
        assert.equal(vis.hideFamilyContaining(p), true);
        armed.value = false;
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount, 0);
    });

    it("never stacks a second count and show is repeatable", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(p.inhibitCalls, 1);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(p.uninhibitCalls, 1);
    });

    it("a member another authority already inhibited refuses the family hide", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        p.mappedInhibitCount = 1; // another authority hid the root
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(p.inhibitCalls + d.inhibitCalls, 0, "nothing stacked, nothing hidden by us");
        assert.equal(p.mappedInhibitCount, 1, "foreign count untouched");
        assert.equal(d.mappedInhibitCount, 0);
        p.mappedInhibitCount = 0; // the other authority releases
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(d.mappedInhibitCount, 1);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0);
    });

    it("a held member keeps the whole family shown", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display, { hideable: (w) => w !== m });
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(counts([p, m, d]), 0);
    });

    it("an unmanaged modal owner blocks the family", () => {
        const { display } = fixture();
        const ghost = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: ghost });
        display.removeWindow(ghost);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(d), false);
        assert.equal(d.mappedInhibitCount, 0);
    });

    it("unreadable member reads block the family", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        d.throwOnType = true;
        assert.equal(vis.hideFamilyContaining(p), false);
        d.throwOnType = false;
        d.throwOnTransient = true;
        assert.equal(vis.hideFamilyContaining(p), false);
        d.throwOnTransient = false;
        assert.equal(vis.hideFamilyContaining(p), true);
    });

    it("root pin blocks, dialog pin is ignored, secondary forced value is not a pin", () => {
        // Root user-sticky blocks.
        {
            const { display } = fixture();
            const p = visWin(display, { onAll: true });
            visWin(display, { type: MODAL_DIALOG, parent: p, onAll: true });
            const { vis } = makeVis(display);
            assert.equal(vis.hideFamilyContaining(p), false);
            assert.equal(p.mappedInhibitCount, 0);
        }
        // Dialog-only pin ignored.
        {
            const { display } = fixture();
            const p = visWin(display);
            visWin(display, { type: MODAL_DIALOG, parent: p, onAll: true });
            const { vis } = makeVis(display);
            assert.equal(vis.hideFamilyContaining(p), true);
        }
        // Primary-only secondary root: forced on-all reads null
        // (not a proved pin) and hides; always-on-all blocks.
        {
            const { display } = fixture();
            const p = visWin(display, { monitor: 1, onAll: true });
            const d = visWin(display, { type: MODAL_DIALOG, parent: p, monitor: 0, onAll: true });
            const { vis } = makeVis(display, { primaryOnly: true, primaryIndex: 0 });
            assert.equal(vis.hideFamilyContaining(p), true);
            assert.equal(d.mappedInhibitCount, 1);
        }
        {
            const { display } = fixture();
            const p = visWin(display, { monitor: 1, onAll: true, always: true });
            const { vis } = makeVis(display, { primaryOnly: true, primaryIndex: 0 });
            assert.equal(vis.hideFamilyContaining(p), false);
        }
        // Unreadable root sticky read blocks.
        {
            const { display } = fixture();
            const p = visWin(display);
            p.throwOnSticky = true;
            const { vis } = makeVis(display);
            assert.equal(vis.hideFamilyContaining(p), false);
        }
    });

    it("leaf override-redirect popup is ignored; override-redirect intermediate blocks", () => {
        const { display } = fixture();
        const p = visWin(display);
        const menu = visWin(display, { type: POPUP_MENU, parent: p });
        menu.override_redirect = true;
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(menu.mappedInhibitCount, 0);
        assert.equal(vis.showFamilyContaining(p), true);

        const fixture2 = fixture();
        const p2 = visWin(fixture2.display);
        const menu2 = visWin(fixture2.display, { type: POPUP_MENU, parent: p2 });
        menu2.override_redirect = true;
        visWin(fixture2.display, { type: MODAL_DIALOG, parent: menu2 });
        const v2 = makeVis(fixture2.display).vis;
        assert.equal(v2.hideFamilyContaining(menu2), false);
    });

    it("parent on another display hides with the family, pin judged on the root only", () => {
        const { display } = fixture();
        const p = visWin(display, { monitor: 1 });
        const d = visWin(display, { type: MODAL_DIALOG, parent: p, monitor: 0, onAll: true });
        const { vis } = makeVis(display, { primaryOnly: true, primaryIndex: 0 });
        assert.equal(vis.hideFamilyContaining(d), true);
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(d.mappedInhibitCount, 1);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("dialog opening under a hidden parent joins the family without restacking", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d2 = visWin(display, { type: MODAL_DIALOG, parent: m });
        assert.equal(vis.hideFamilyContaining(d2), true);
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(m.mappedInhibitCount, 1);
        assert.equal(d2.mappedInhibitCount, 1);
        assert.equal(p.inhibitCalls, 1);
        display.runPass();
        assertBlockInvariant(display);
        assert.equal(vis.showFamilyContaining(d2), true);
        assert.equal(counts([p, m, d2]), 0);
    });

    it("focused newcomer under a hidden parent: focus cleared, then hidden", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        display.setFocus(d);
        assert.equal(vis.hideFamilyContaining(d), true);
        assert.equal(display.focus, null);
        assert.equal(d.mappedInhibitCount, 1);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("focus handler refocusing the member refuses the whole family", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        display.setFocus(d);
        const { vis } = makeVis(display, {
            clearFocusImpl: (disp): void => {
                disp.focus = null;
                disp.focus = d; // a focus handler refocuses mid-clear
            },
        });
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0);
    });

    it("focus outside the family is left alone", () => {
        const { display } = fixture();
        const p = visWin(display);
        const q = visWin(display);
        display.setFocus(q);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(display.focus, q);
    });

    it("member becoming unhideable while hidden: hide refuses, show still releases", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const held = new Set<VisWindow>();
        const { vis } = makeVis(display, { hideable: (w) => !held.has(w) });
        assert.equal(vis.hideFamilyContaining(p), true);
        held.add(m);
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(m.mappedInhibitCount, 1);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m]), 0);
    });

    it("window closing mid-hide is skipped and never touched again", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        p.onInhibit = (): void => {
            display.removeWindow(m);
            m.gone = true;
            vis.forgetWindow(m);
        };
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(m.inhibitCalls, 0);
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(d.mappedInhibitCount, 1);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("window closing mid-show is dropped without an uninhibit call", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        d.onUninhibit = (): void => {
            display.removeWindow(m);
            m.gone = true;
            vis.forgetWindow(m);
        };
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(m.uninhibitCalls, 0);
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(d.mappedInhibitCount, 0);
    });

    it("focus-window handler clears focus on a ledger-hidden window only", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const q = visWin(display);
        const { vis } = makeVis(display);
        // Empty ledger: no read effect, no clear.
        display.setFocus(d);
        assert.equal(vis.clearFocusIfLedgerHidden(), false);
        assert.equal(display.focus, d);
        assert.equal(vis.hideFamilyContaining(p), true);
        // External focus lands on the hidden dialog: handler clears.
        display.setFocus(d);
        assert.equal(vis.clearFocusIfLedgerHidden(), true);
        assert.equal(display.focus, null);
        // Focus on an unrelated shown window is untouched.
        display.setFocus(q);
        assert.equal(vis.clearFocusIfLedgerHidden(), false);
        assert.equal(display.focus, q);
    });
});

describe("visibility throw injection", () => {
    function family3(): { display: VisDisplay; p: VisWindow; m: VisWindow; d: VisWindow; vis: GnomeVisibility } {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        return { display, p, m, d, vis };
    }

    it("throw at each inhibit step rolls back to all-shown", () => {
        for (let step = 0; step < 3; step += 1) {
            const { display, p, m, d, vis } = family3();
            const target = [p, m, d][step] as VisWindow;
            target.nextInhibitsToThrow = 1;
            assert.equal(vis.hideFamilyContaining(p), false, `step ${step}`);
            assert.equal(counts([p, m, d]), 0, `step ${step}`);
            display.runPass();
            assertBlockInvariant(display);
            // Retry at the next opportunity succeeds whole.
            assert.equal(vis.hideFamilyContaining(p), true, `step ${step} retry`);
            assert.equal(vis.showFamilyContaining(p), true, `step ${step} show`);
            assert.equal(counts([p, m, d]), 0, `step ${step}`);
        }
    });

    it("throw at the first rollback uninhibit stops with hidden ancestors only", () => {
        const { display, p, m, d, vis } = family3();
        d.nextInhibitsToThrow = 1;
        m.nextUninhibitsToThrow = 1;
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(d.mappedInhibitCount, 0);
        assert.equal(m.mappedInhibitCount, 1);
        assert.equal(p.mappedInhibitCount, 1);
        display.runPass();
        assertBlockInvariant(display);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount + m.mappedInhibitCount, 0);
    });

    it("throw at each uninhibit step of show stops deepest-first and retries clean", () => {
        for (let step = 0; step < 3; step += 1) {
            const { display, p, m, d, vis } = family3();
            assert.equal(vis.hideFamilyContaining(p), true);
            const target = [p, m, d][step] as VisWindow;
            target.nextUninhibitsToThrow = 1;
            assert.equal(vis.showFamilyContaining(p), false, `step ${step}`);
            // Release runs deepest first (d, m, p), so the target
            // at each step leaves an ancestor-closed remainder:
            // p throws last (only p remains), m throws next
            // (m and p remain), d throws first (all remain).
            if (step === 0) {
                assert.equal(d.mappedInhibitCount + m.mappedInhibitCount, 0, `step ${step}`);
                assert.equal(p.mappedInhibitCount, 1, `step ${step}`);
            } else if (step === 1) {
                assert.equal(d.mappedInhibitCount, 0, `step ${step}`);
                assert.equal(m.mappedInhibitCount + p.mappedInhibitCount, 2, `step ${step}`);
            } else {
                assert.equal(p.mappedInhibitCount + m.mappedInhibitCount + d.mappedInhibitCount, 3, `step ${step}`);
            }
            display.runPass();
            assertBlockInvariant(display);
            assert.equal(vis.showFamilyContaining(p), true, `step ${step} retry`);
            assert.equal(counts([p, m, d]), 0, `step ${step}`);
        }
    });

    it("uninhibit that lands then throws still counts as released", () => {
        const { display, p, m, d, vis } = family3();
        assert.equal(vis.hideFamilyContaining(p), true);
        d.throwAfterUninhibit = true;
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("releaseAll continues across families; ledger retry heals a transient throw, a repeated throw leaves an ancestor-closed remainder", () => {
        const { display } = fixture();
        const p1 = visWin(display);
        const d1 = visWin(display, { type: MODAL_DIALOG, parent: p1 });
        const p2 = visWin(display);
        const d2 = visWin(display, { type: MODAL_DIALOG, parent: p2 });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p1), true);
        assert.equal(vis.hideFamilyContaining(p2), true);
        // Transient throw: the ledger pass stops family 1 at d1,
        // family 2 still releases, and the deepest-first retry
        // pass drains family 1 within the same releaseAll.
        d1.nextUninhibitsToThrow = 1;
        vis.releaseAll("disable");
        assert.equal(counts([p1, d1, p2, d2]), 0);
        display.runPass();
        assertBlockInvariant(display);
        // Repeated throw (ledger pass and retry both fail):
        // family 1 stays hidden ancestor-closed, family 2
        // releases, and the next releaseAll drains all.
        assert.equal(vis.hideFamilyContaining(p1), true);
        assert.equal(vis.hideFamilyContaining(p2), true);
        d1.nextUninhibitsToThrow = 2;
        vis.releaseAll("disable");
        assert.equal(p2.mappedInhibitCount + d2.mappedInhibitCount, 0);
        assert.equal(d1.mappedInhibitCount, 1);
        assert.equal(p1.mappedInhibitCount, 1, "retry must not show the ancestor under the failed dialog");
        display.runPass();
        assertBlockInvariant(display);
        vis.releaseAll("disable-retry");
        assert.equal(counts([p1, d1]), 0);
    });

    it("armed sweep drains another authority's stacked count; plain release never sweeps", () => {
        const { display } = fixture();
        const p = visWin(display);
        const q = visWin(display);
        q.mappedInhibitCount = 2;
        const { vis, armed } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        armed.value = false;
        vis.releaseAll("disable");
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(q.mappedInhibitCount, 2, "disarmed release must not sweep");
        armed.value = true;
        vis.releaseAll("disable");
        assert.equal(q.mappedInhibitCount, 2, "plain release must not sweep even when armed");
        vis.releaseAllAndSweep("disable");
        assert.equal(q.mappedInhibitCount, 0);
    });

    it("release twice and release with windows already gone", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        display.removeWindow(m);
        m.gone = true;
        vis.forgetWindow(m);
        vis.releaseAll("disable");
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(m.uninhibitCalls, 0);
        vis.releaseAll("disable");
        assert.equal(p.mappedInhibitCount, 0);
    });
});

describe("visibility review regressions", () => {
    function mergedSetup(): {
        display: VisDisplay; vis: GnomeVisibility;
        chain: VisWindow[]; a: VisWindow; c: VisWindow; d: VisWindow;
    } {
        const { display } = fixture();
        const { vis } = makeVis(display);
        const root = visWin(display);
        const chain = [root];
        let parent: VisWindow = root;
        for (let i = 0; i < 4; i += 1) {
            const m = visWin(display, { type: MODAL_DIALOG, parent });
            chain.push(m);
            parent = m;
        }
        const a = visWin(display, { type: MODAL_DIALOG, parent });
        chain.push(a);
        vis.hideFamilyContaining(root);
        const c = visWin(display);
        vis.hideFamilyContaining(c);
        const d = visWin(display);
        // Reparent while hidden: A (deep in the root family)
        // becomes a modal child of fresh D; C (its own root)
        // becomes a modal child of A.
        display.reparent(a, d);
        c.windowType = MODAL_DIALOG;
        display.reparent(c, a);
        return { display, vis, chain, a, c, d };
    }

    it("T1 show after reparent-merge releases deepest current topology first", () => {
        const { display, vis, chain, a, c, d } = mergedSetup();
        c.nextUninhibitsToThrow = 1;
        // Current topology: C -> A -> D is one tree; the original
        // chain is disconnected from it. C is deepest, so it is
        // attempted first, fails, and A is never attempted: no
        // ledgered window is shown over a hidden descendant.
        assert.equal(vis.showFamilyContaining(d), false);
        assert.equal(c.uninhibitCalls, 1);
        assert.equal(a.uninhibitCalls, 0, "ancestor not released over the failed descendant");
        assert.equal(a.mappedInhibitCount, 1);
        assert.equal(c.mappedInhibitCount, 1);
        assert.equal(counts(chain), chain.length, "disconnected chain untouched by this show");
        assert.deepEqual(display.violations, []);
        // Retry (throw consumed) drains the connected set.
        assert.equal(vis.showFamilyContaining(d), true);
        assert.equal(counts([a, c]), 0);
        vis.releaseAll("retry");
        assert.equal(counts(chain), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("T2 releaseAll after reparent-merge keeps the remainder ancestor-closed", () => {
        const { display, vis, chain, c } = mergedSetup();
        const a = chain[chain.length - 1] as VisWindow;
        c.nextUninhibitsToThrow = 2;
        vis.releaseAll("disable");
        // Ledger pass and its retry both stop at C; A stays hidden
        // with it. The disconnected chain releases fully.
        assert.equal(counts(chain.slice(0, -1)), 0);
        assert.equal(a.mappedInhibitCount, 1);
        assert.equal(c.mappedInhibitCount, 1);
        assert.deepEqual(display.violations, []);
        vis.releaseAll("disable-retry");
        assert.equal(counts([...chain, c]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("T3 other-authority inhibited intermediate refuses the family hide", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        m.mappedInhibitCount = 1; // another authority
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(d.mappedInhibitCount, 0);
        assert.equal(m.mappedInhibitCount, 1, "foreign count untouched");
        // The hidden-under-shown shape here is the foreign
        // authority's own count, not ours.
        assertBlockInvariant(display, new Set([m]));
    });

    it("T4 inhibit that lands then throws is verified and ledgered, hide completes", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        m.throwAfterInhibit = true;
        const { vis } = makeVis(display);
        // Verify-read after the throw sees the landed count, so
        // the member is ledgered as ours and the hide completes
        // whole instead of orphaning the count.
        assert.equal(vis.hideFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 3);
        display.runPass();
        assertBlockInvariant(display);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 0);
    });

    it("T5 transient cycle and self-parent are blocked", () => {
        const { display } = fixture();
        const a = visWin(display, { type: MODAL_DIALOG });
        const b = visWin(display, { type: MODAL_DIALOG, parent: a });
        display.reparent(a, b);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(a), false);
        assert.equal(counts([a, b]), 0);
        const s = visWin(display, { type: MODAL_DIALOG });
        display.reparent(s, s);
        assert.equal(vis.hideFamilyContaining(s), false);
        assert.equal(s.mappedInhibitCount, 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("T6 verify read throws after a landed inhibit: rollback is clean", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        m.onInhibit = (): void => { m.throwNextInhibitedRead = true; };
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), false);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("T7 show anchored at a root whose type became unreadable releases the whole set", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const orig = p.get_window_type.bind(p);
        p.get_window_type = (): WindowType => { throw new Error("unreadable type"); };
        assert.equal(vis.showFamilyContaining(p), true);
        p.get_window_type = orig;
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("T8 show anchored at a root removed from the roster releases the whole set", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        display.removeWindow(p);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(m.mappedInhibitCount, 0);
        assert.equal(d.mappedInhibitCount, 0);
        assert.equal(p.mappedInhibitCount, 0);
    });

    it("T9 show anchored at a middle member releases the whole connected ledger set", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const orig = p.get_window_type.bind(p);
        p.get_window_type = (): WindowType => { throw new Error("unreadable type"); };
        assert.equal(vis.showFamilyContaining(m), true);
        p.get_window_type = orig;
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B1 intermediate with unreadable type is still a possible modal link for show", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        // windowTypeFor never throws: an unreadable type reads as
        // modal:false, candidate:null. That is unknown, not
        // proven non-modal, so M must still link P to D.
        m.throwOnType = true;
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B1 descendant with unreadable type is still connected for show", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        d.throwOnType = true;
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B2a descendant with unreadable transient link cannot be proven unconnected", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        d.throwOnTransient = true;
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B2 anchor own link unreadable: show at D with D's link unreadable covers the whole ledger", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        d.throwOnTransient = true;
        assert.equal(vis.showFamilyContaining(d), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B2 anchor own link unreadable: show at M with M's link unreadable covers the whole ledger", () => {
        const { display } = fixture();
        const p = visWin(display);
        const m = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG, parent: m });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        m.throwOnTransient = true;
        assert.equal(vis.showFamilyContaining(m), true);
        assert.equal(counts([p, m, d]), 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("B2b ledgered window under a never-ledgered modal intermediate is covered from the root", () => {
        const { display } = fixture();
        const p = visWin(display);
        const x = visWin(display, { type: MODAL_DIALOG, parent: p });
        const d = visWin(display, { type: MODAL_DIALOG });
        const { vis } = makeVis(display);
        // D hidden in its own one-window family first; X and P
        // are never ledgered and stay shown.
        assert.equal(vis.hideFamilyContaining(d), true);
        display.reparent(d, x);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(d.mappedInhibitCount, 0);
        assert.equal(x.uninhibitCalls, 0, "never-ledgered intermediate untouched");
        assert.equal(p.uninhibitCalls, 0);
        display.runPass();
        assertBlockInvariant(display);
    });

    it("releaseAll leaves foreign counts (retry heals the ledger); only the enable/disable sweep drains them", () => {
        const { display } = fixture();
        const p = visWin(display);
        const q = visWin(display);
        q.mappedInhibitCount = 2;
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        p.nextUninhibitsToThrow = 1;
        vis.releaseAll("broker-exit");
        assert.equal(p.mappedInhibitCount, 0, "ledger retry healed the transient throw");
        assert.equal(q.mappedInhibitCount, 2, "foreign count survives a non-sweep release");
        vis.releaseAllAndSweep("disable");
        assert.equal(q.mappedInhibitCount, 0, "disable sweep drains foreign counts");
        display.runPass();
        assertBlockInvariant(display);
    });
});

describe("visibility randomized operation sequences", () => {
    it("seeded random topology/ops keep the invariant and end fully released", () => {
        let seed = 0x5eed1234;
        const rand = (): number => {
            seed = (seed * 1664525 + 1013904223) >>> 0;
            return seed / 0x100000000;
        };
        const pick = <T>(items: readonly T[]): T => items[Math.floor(rand() * items.length)] as T;
        for (let trial = 0; trial < 25; trial += 1) {
            const { display } = fixture();
            const held = new Set<VisWindow>();
            let foreign = new Set<VisWindow>();
            // Reparenting and foreign actuation can create a
            // hidden-under-shown shape by topology alone (the next
            // capture recomputes in the product). While dirty,
            // only the focused crash shape is asserted after an
            // op; a full release re-establishes the block rule.
            let topologyDirty = false;
            const { vis } = makeVis(display, { hideable: (w) => !held.has(w) });
            const count = 4 + Math.floor(rand() * 4);
            const wins: VisWindow[] = [];
            for (let i = 0; i < count; i += 1) {
                const type = pick([NORMAL, NORMAL, DIALOG, MODAL_DIALOG, MODAL_DIALOG]);
                const parent = i > 0 && rand() < 0.7 ? pick(wins) : null;
                wins.push(visWin(display, {
                    type,
                    parent,
                    monitor: rand() < 0.5 ? 0 : 1,
                    onAll: rand() < 0.15,
                }));
            }
            for (let op = 0; op < 80; op += 1) {
                const rosterNow = display.list();
                const violationsAtStart = display.violations.length;
                const action = Math.floor(rand() * 12);
                if (action === 0 && rosterNow.length > 0) {
                    vis.hideFamilyContaining(pick(rosterNow));
                } else if (action === 1 && rosterNow.length > 0) {
                    vis.showFamilyContaining(pick(rosterNow));
                } else if (action === 2) {
                    vis.releaseAll("random-op");
                } else if (action === 3 && rosterNow.length > 0) {
                    display.setFocus(rand() < 0.2 ? null : pick(rosterNow));
                    vis.clearFocusIfLedgerHidden();
                } else if (action === 4) {
                    display.runPass();
                } else if (action === 5 && rosterNow.length > 2) {
                    const victim = pick(rosterNow);
                    display.removeWindow(victim);
                    victim.gone = true;
                    vis.forgetWindow(victim);
                    foreign.delete(victim);
                } else if (action === 6 && rosterNow.length > 0) {
                    const parent = pick(rosterNow);
                    visWin(display, { type: pick([DIALOG, MODAL_DIALOG]), parent });
                } else if (action === 7 && rosterNow.length > 0) {
                    const win = pick(rosterNow);
                    if (held.has(win)) {
                        held.delete(win);
                    } else {
                        held.add(win);
                    }
                } else if (action === 8 && rosterNow.length > 0) {
                    // Reparent anywhere in the current roster,
                    // including self-parenting and cycles.
                    const win = pick(rosterNow);
                    display.reparent(win, rand() < 0.25 ? null : pick(rosterNow));
                    topologyDirty = true;
                } else if (action === 9 && rosterNow.length > 0) {
                    const win = pick(rosterNow);
                    const which = Math.floor(rand() * 3);
                    if (which === 0) {
                        win.throwOnTransient = !win.throwOnTransient;
                    } else if (which === 1) {
                        win.throwOnType = !win.throwOnType;
                    } else {
                        win.throwOnSticky = !win.throwOnSticky;
                    }
                } else if (action === 10 && rosterNow.length > 0) {
                    // Another authority inhibits/releases a window
                    // that is modal-rooted (no modal ancestors), so
                    // its own actuation never strands a relative.
                    topologyDirty = true;
                    const win = pick(rosterNow);
                    if (foreign.has(win)) {
                        if (win.mappedInhibitCount === 1) {
                            win.mappedInhibitCount = 0;
                        }
                        foreign.delete(win);
                    } else if (win.mappedInhibitCount === 0
                        && display.modalAncestors(win).length === 0) {
                        win.mappedInhibitCount = 1;
                        foreign.add(win);
                    }
                } else if (rosterNow.length > 0) {
                    const win = pick(rosterNow);
                    const throwAfter = rand() < 0.3;
                    if (rand() < 0.5) {
                        if (throwAfter) {
                            win.throwAfterInhibit = true;
                        } else {
                            win.nextInhibitsToThrow = 1;
                        }
                        vis.hideFamilyContaining(win);
                    } else {
                        if (throwAfter) {
                            win.throwAfterUninhibit = true;
                        } else {
                            win.nextUninhibitsToThrow = 1;
                        }
                        vis.showFamilyContaining(win);
                    }
                    win.throwAfterInhibit = false;
                    win.throwAfterUninhibit = false;
                }
                if (action === 2) {
                    // The armed sweep drained foreign counts it
                    // could reach; forget the drained ones.
                    foreign = new Set([...foreign].filter((w) => w.mappedInhibitCount > 0));
                }
                // Production ops (hide/show/release/fault-injected
                // hide|show) must never create a focused crash
                // shape; topology ops may create one by mutation
                // alone, which the next release recomputes away.
                const productionOp = action === 0 || action === 1 || action === 2 || action === 11;
                if (productionOp) {
                    assert.deepEqual(
                        display.violations.slice(violationsAtStart),
                        [],
                        `production op ${action} created a focused crash shape`,
                    );
                }
                if (topologyDirty && action !== 2) {
                    display.violations.length = 0;
                } else {
                    try {
                        assertBlockInvariant(display, foreign, `trial=${trial} op=${op} action=${action} ${describeState(display)}`);
                        topologyDirty = false;
                    } catch (error) {
                        if (!topologyDirty) {
                            throw error;
                        }
                        display.violations.length = 0;
                    }
                }
            }
            for (const win of display.list()) {
                win.nextInhibitsToThrow = 0;
                win.nextUninhibitsToThrow = 0;
                win.throwAfterInhibit = false;
                win.throwAfterUninhibit = false;
            }
            vis.releaseAllAndSweep("final");
            for (const win of display.list()) {
                assert.equal(win.mappedInhibitCount, 0, `trial ${trial} seq=${win.stableSequence}`);
            }
            display.runPass();
            assertBlockInvariant(display, undefined, `trial=${trial} final ${describeState(display)}`);
        }
    });
});

describe("visibility release paths through real callers", () => {
    it("fence immediate reasons release at once; rebind reasons arm the 5 s deadline", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        const state = createState();
        state.visibility = vis;
        assert.equal(vis.hideFamilyContaining(p), true);
        fenceLocalAuthority(state, "prepare-for-sleep");
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0);

        assert.equal(vis.hideFamilyContaining(p), true);
        fenceLocalAuthority(state, "settings-generation-mismatch");
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0, "session-lane mismatch releases immediately");

        assert.equal(vis.hideFamilyContaining(p), true);
        fenceLocalAuthority(state, "monitors-changed");
        assert.equal(p.mappedInhibitCount, 1, "rebind fence must stay hidden");
        __flushGlue();
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0, "deadline released");

        assert.equal(vis.hideFamilyContaining(p), true);
        fenceLocalAuthority(state, "rebind");
        vis.cancelReleaseDeadline(); // the fresh-capture cancel point
        __flushGlue();
        assert.equal(p.mappedInhibitCount, 1, "cancelled deadline must not fire");
        vis.releaseAll("test-end");
    });

    it("deadline arms over an empty ledger and releases windows hidden afterwards", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        const state = createState();
        state.visibility = vis;
        fenceLocalAuthority(state, "monitors-changed"); // ledger empty here
        assert.equal(vis.hideFamilyContaining(p), true);
        __flushGlue();
        assert.equal(p.mappedInhibitCount, 0, "armed deadline released the later hide");
    });

    it("deadline arm failure releases at once", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        const state = createState();
        state.visibility = vis;
        assert.equal(vis.hideFamilyContaining(p), true);
        __setTimeoutFailure(true);
        try {
            fenceLocalAuthority(state, "monitors-changed");
        } finally {
            __setTimeoutFailure(false);
        }
        assert.equal(p.mappedInhibitCount, 0, "unarmable deadline released immediately");
    });

    it("retireAuthority prepare-for-sleep releases through the real chain", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        const state = createState();
        state.visibility = vis;
        assert.equal(vis.hideFamilyContaining(p), true);
        retireAuthority(state, "prepare-for-sleep", { awaitFreshDisplayConfig: true });
        assert.equal(p.mappedInhibitCount, 0);
    });

    it("state factory sweep on the enable path drains a leaked count", () => {
        const { display } = fixture();
        const p = visWin(display);
        p.mappedInhibitCount = 3;
        const state = createState();
        state.visibilityArmed = true;
        const scope = installFakeGlobal(display, new FakeManager(1));
        const vis = createStateVisibility(state);
        state.visibility = vis;
        vis.releaseAllAndSweep("enable");
        assert.equal(p.mappedInhibitCount, 0);
        cleanGlobal(scope);
    });

    it("state factory: modal with known-closed absent parent hides, shows, and lists as its own family", () => {
        const { display } = fixture();
        const closedParent = visWin(display);
        const modal = visWin(display, { type: MODAL_DIALOG, parent: closedParent });
        const unprovedParent = visWin(display);
        const unproved = visWin(display, { type: MODAL_DIALOG, parent: unprovedParent });
        display.removeWindow(closedParent);
        display.removeWindow(unprovedParent);
        const state = createState();
        state.visibilityArmed = true;
        state.liveSet.add(modal);
        state.liveSet.add(unproved);
        state.unmanagedWindows.add(closedParent);
        const scope = installFakeGlobal(display, new FakeManager(1));
        try {
            const vis = createStateVisibility(state);
            state.visibility = vis;
            assert.deepEqual(vis.familyMembersOf(modal), [modal]);
            assert.equal(vis.hideFamilyContaining(modal), true);
            assert.equal(modal.mappedInhibitCount, 1);
            assert.equal(vis.showFamilyContaining(modal), true);
            assert.equal(modal.mappedInhibitCount, 0);
            assert.equal(vis.familyMembersOf(unproved), null, "unproved off-roster parent fails closed");
            assert.equal(vis.hideFamilyContaining(unproved), false, "unproved off-roster parent fails closed");
            assert.equal(unproved.mappedInhibitCount, 0);
        } finally {
            cleanGlobal(scope);
        }
    });

    it("disarmed empty ledger returns before listing windows (module and fence)", () => {
        const { display } = fixture();
        const p = visWin(display);
        p.mappedInhibitCount = 1; // foreign count must survive native paths
        const listCounter = { count: 0 };
        const { vis } = makeVis(display, { armed: false, listCounter });
        vis.releaseAll("disable");
        vis.releaseAllAndSweep("enable");
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(vis.clearFocusIfLedgerHidden(), false);
        vis.forgetWindow(p);
        const state = createState();
        state.visibility = vis;
        fenceLocalAuthority(state, "session-lost");
        fenceLocalAuthority(state, "rebind");
        assert.equal(listCounter.count, 0, "no roster listing in native idle paths");
        assert.equal(p.mappedInhibitCount, 1, "foreign count untouched while disarmed");
    });

    it("after dispose the module is inert to late callbacks", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        vis.armReleaseDeadline();
        vis.dispose();
        assert.equal(vis.showFamilyContaining(p), false);
        assert.equal(counts([p, d]), 2, "late show does nothing");
        vis.releaseAll("late");
        assert.equal(counts([p, d]), 2, "late releaseAll does nothing");
        assert.equal(vis.hideFamilyContaining(p), false);
        vis.armReleaseDeadline();
        __flushGlue();
        assert.equal(counts([p, d]), 2, "late deadline does nothing");
        display.setFocus(d);
        assert.equal(vis.clearFocusIfLedgerHidden(), false);
        assert.equal(display.focus, d, "late focus clear does nothing");
    });

    it("extension disable releases the ledger and sweeps when armed", () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const display = new VisDisplay(manager, [], null);
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const q = visWin(display);
        q.mappedInhibitCount = 2;
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state.visibility !== null, "visibility constructed at enable");
            state.visibilityArmed = true;
            assert.equal(state.visibility?.hideFamilyContaining(p), true);
            assert.equal(p.mappedInhibitCount, 1);
            // Focus handler wiring: external focus on the hidden
            // dialog is cleared by the real notify::focus-window lane.
            display.setFocus(d);
            display.fire("notify::focus-window");
            assert.equal(display.focus, null);
            ext.disable();
            assert.equal(p.mappedInhibitCount, 0);
            assert.equal(d.mappedInhibitCount, 0);
            assert.equal(q.mappedInhibitCount, 0, "disable sweep drained the leaked count");
        } finally {
            try {
                ext.disable();
            } catch (error) {
                void error;
            }
            cleanGlobal(scope);
        }
    });

    it("armed transport failure releases and rebinds; disarmed does nothing", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const display = new VisDisplay(manager, [], null);
        const p = visWin(display);
        const q = visWin(display);
        q.mappedInhibitCount = 1; // foreign: must survive while disarmed
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            await Promise.resolve();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state.client !== null);
            const notify = (state.client as unknown as {
                onTransportFailure?: (method: string, kind: string) => void;
            }).onTransportFailure;
            assert.equal(typeof notify, "function");
            notify?.("DescribeWorld", "timeout");
            assert.equal(q.mappedInhibitCount, 1, "disarmed: no release, no sweep");
            assert.equal(state.bindInFlight, false, "disarmed: no rebind");
            state.visibilityArmed = true;
            assert.equal(state.visibility?.hideFamilyContaining(p), true);
            notify?.("DescribeWorld", "timeout");
            assert.equal(p.mappedInhibitCount, 0, "armed failure released the ledger");
            assert.equal(q.mappedInhibitCount, 1, "transport failure releases the ledger only; foreign survives");
            assert.equal(state.bindInFlight, true, "armed failure requested a rebind");
            ext.disable();
            // Late callback after teardown: disposed state and a
            // disposed module both refuse.
            q.mappedInhibitCount = 1;
            notify?.("DescribeWorld", "timeout");
            assert.equal(q.mappedInhibitCount, 1, "after disable the callback is inert");
        } finally {
            try {
                ext.disable();
            } catch (error) {
                void error;
            }
            cleanGlobal(scope);
        }
    });

    it("persistently timing-out handshake does not self-retry after a transport failure", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const display = new VisDisplay(manager, [], null);
        const p = visWin(display);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            await Promise.resolve();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state.client !== null);
            // Every broker call times out, forever: the handshake
            // flight fails, and each failure notifies the armed
            // transport handler mid-flight.
            let calls = 0;
            const timingOut = {
                call: (_method: string, _payload: string, _opts?: { timeoutMs?: number }): Promise<string> => {
                    calls += 1;
                    return Promise.reject(new GnomeTransportError("timeout", "fake handshake timeout"));
                },
                restoreShortcutPreimage: (): Promise<void> => Promise.resolve(),
                sendLifecycleHint: (): Promise<string> => Promise.resolve(""),
                watchCapturePause: (): (() => void) => (): void => undefined,
                watchName: (): (() => void) => (): void => undefined,
                // A present owner, or the client refuses locally
                // ("planner not present") without ever dialling.
                currentOwner: ":1.42",
                ready: false,
                cancelInFlight(): void { /* fake */ },
                dispose(): void { /* fake */ },
            };
            (state.client as unknown as { transport: unknown }).transport = timingOut;
            const notify = (state.client as unknown as {
                onTransportFailure?: (method: string, kind: string) => void;
            }).onTransportFailure;
            assert.equal(typeof notify, "function");
            state.visibilityArmed = true;
            assert.equal(state.visibility?.hideFamilyContaining(p), true);
            // One failure outside a flight: release + one rebind flight.
            notify?.("DescribeWorld", "timeout");
            assert.equal(p.mappedInhibitCount, 0, "failure released the ledger");
            assert.equal(state.bindInFlight, true, "failure started a rebind flight");
            // Microtask yields only: a bounded flight settles well
            // inside them, while a self-requeue loop (failure ->
            // queue -> rerun while unbound) keeps calls growing
            // between the two samples.
            for (let i = 0; i < 500; i += 1) {
                await Promise.resolve();
            }
            assert.equal(state.bindInFlight, false, "flight settled");
            const settled = calls;
            assert.ok(settled > 0 && settled <= 12, `one bounded flight only, saw ${settled} calls`);
            for (let i = 0; i < 500; i += 1) {
                await Promise.resolve();
            }
            assert.equal(calls, settled, "no self-retry after the flight settled");
        } finally {
            try {
                ext.disable();
            } catch (error) {
                void error;
            }
            cleanGlobal(scope);
        }
    });

    // Actual release on sleep is the owned-mode edge
    // (retireAuthority): native mode retains visibility holds
    // across sleep by design, so this probe runs owned (dev
    // switch) and pins that resolution before firing the edge.
    it("logind PrepareForSleep(true) releases through the real subscription", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        gjsFake.env.set(OWNED_DEV_ENV_KEY, "1");
        __setLogindOwner(":1.7");
        const manager = new FakeManager(1);
        const display = new VisDisplay(manager, [], null);
        const p = visWin(display);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            // bus_get resolves on a microtask in the shim.
            await Promise.resolve();
            await Promise.resolve();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.equal(state.ownedMode, true, "probe requires owned mode (dev switch + probe)");
            state.visibilityArmed = true;
            assert.equal(state.visibility?.hideFamilyContaining(p), true);
            __firePrepareForSleep(true);
            assert.equal(p.mappedInhibitCount, 0);
        } finally {
            try {
                ext.disable();
            } catch (error) {
                void error;
            }
            cleanGlobal(scope);
        }
    });

    it("world client failure callback: timeout and transport failure notify; cancelled, superseded and disposed do not", async () => {
        const failures: Array<[string, string]> = [];
        const lostReasons: string[] = [];
        let rejectCall: (error: unknown) => void = (): void => undefined;
        const transport = {
            call: (_method: string, _payload: string, _opts?: { timeoutMs?: number }): Promise<string> => {
                const resolvers = Promise.withResolvers<string>();
                rejectCall = resolvers.reject;
                return resolvers.promise;
            },
            restoreShortcutPreimage: (): Promise<void> => Promise.resolve(),
            sendLifecycleHint: (): Promise<string> => Promise.resolve(""),
            watchCapturePause: (): (() => void) => (): void => undefined,
            watchName: (): (() => void) => (): void => undefined,
            currentOwner: null,
            ready: false,
            cancelInFlight(): void { /* fake */ },
            dispose(): void { /* fake */ },
        };
        const client = new GnomeWorldClient({
            transport,
            identity: { appId: null, executable: null, processId: null },
            capabilities: {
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
                unavailableFacts: ["processId", "executable"],
            } as never,
            onSessionLost: (reason: string): void => {
                lostReasons.push(reason);
            },
            onTransportFailure: (method: string, kind: string): void => {
                failures.push([method, kind]);
            },
        });
        const call = client as unknown as {
            transportCall(method: string, payload: string, timeoutMs: number): Promise<string>;
            gen: string | null;
        };
        const failingCall = async (kind: string): Promise<void> => {
            const pending = call.transportCall("DescribeWorld", "{}", 2000);
            rejectCall(new GnomeTransportError(kind as never, "fake transport failure"));
            await assert.rejects(pending);
        };
        await failingCall("timeout");
        assert.deepEqual(failures, [["DescribeWorld", "timeout"]]);
        await failingCall("busy");
        assert.deepEqual(
            failures,
            [["DescribeWorld", "timeout"], ["DescribeWorld", "busy"]],
            "any transport failure notifies while armed handling decides",
        );
        await failingCall("cancelled");
        assert.equal(failures.length, 2, "local cancellation does not notify");
        // Superseded epoch: reset during the flight suppresses.
        const superseded = call.transportCall("DescribeWorld", "{}", 2000);
        client.reset("rebind");
        rejectCall(new GnomeTransportError("timeout", "fake transport failure"));
        await assert.rejects(superseded);
        assert.equal(failures.length, 2, "superseded call does not notify");
        // Disposed client does not notify.
        client.dispose();
        await failingCall("timeout");
        assert.equal(failures.length, 2, "disposed client does not notify");
        // Bound session lost via reset carries its reason through.
        const lostClient = new GnomeWorldClient({
            transport,
            identity: { appId: null, executable: null, processId: null },
            capabilities: {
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
                unavailableFacts: ["processId", "executable"],
            } as never,
            onSessionLost: (reason: string): void => {
                lostReasons.push(reason);
            },
        });
        (lostClient as unknown as { gen: string | null }).gen = "gen-1";
        lostClient.reset("settings-generation-mismatch");
        assert.deepEqual(lostReasons, ["settings-generation-mismatch"]);
        lostClient.dispose();
    });
});

describe("new-window hold", () => {
    function fireMapped(win: VisWindow): void {
        win.fire("notify::mapped", win as never);
    }

    // Run only the deferred mapped-release idle callbacks, never
    // the 2 s deadline timers (those are __flushGlue's job).
    function flushMappedRelease(): void {
        const due = gjsFake.glueQueue.filter((entry) => entry.kind === "idle");
        gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => entry.kind !== "idle");
        for (const entry of due) {
            entry.callback();
        }
    }

    it("releases a fresh window at mapped with no reply and no activate", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(w), true);
        assert.equal(w.mappedInhibitCount, 1);
        assert.equal(vis.isHeldNewcomer(w), true);
        assertBlockInvariant(display, new Set([w]));
        fireMapped(w);
        assert.equal(w.mappedInhibitCount, 1, "mapped release is deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(w.mappedInhibitCount, 0, "redraw release landed without any capture reply");
        assert.equal(vis.isHeldNewcomer(w), false);
        assert.equal(vis.isLedgered(w), false);
        assert.equal(w.activated, false, "release must not activate the window");
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "the 2 s timer was cancelled on release");
        assertBlockInvariant(display);
    });

    it("releases a dialog under a shown parent and keeps focus on the parent", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(d.mappedInhibitCount, 1);
        assert.equal(p.mappedInhibitCount, 0);
        assertBlockInvariant(display, new Set([d]));
        display.setFocus(p);
        fireMapped(d);
        assert.equal(d.mappedInhibitCount, 1, "release deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(d.mappedInhibitCount, 0);
        assert.equal(display.focus, p, "focus stays with the shown parent");
        assert.equal(d.activated, false);
        __flushGlue();
        assert.equal(d.mappedInhibitCount, 0);
    });

    it("keeps a dialog of a hidden parent hidden into its family ledger", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(d.mappedInhibitCount, 1);
        fireMapped(d);
        assert.equal(d.mappedInhibitCount, 1, "hidden family keeps the newcomer hidden");
        assert.equal(vis.isHeldNewcomer(d), true);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0, "released with its family");
        assert.equal(vis.isHeldNewcomer(d), false);
        __flushGlue();
        assert.equal(d.mappedInhibitCount, 0);
    });

    it("deadline releases a window whose mapped never fires", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(w), true);
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "bounded hold released at the deadline");
        assert.equal(vis.isHeldNewcomer(w), false);
        assert.equal(vis.isLedgered(w), false);
    });

    it("deadline keeps a newcomer whose parent is known and hidden", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        assert.equal(vis.holdNewWindow(d), true);
        __flushGlue();
        assert.equal(d.mappedInhibitCount, 1, "stays hidden with its family past the deadline");
        assert.equal(p.mappedInhibitCount, 1);
        assert.equal(vis.isHeldNewcomer(d), false, "the hold entry itself expired");
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount + d.mappedInhibitCount, 0);
    });

    it("failed family hide takeover keeps the held newcomer deadline-bound", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        const e = visWin(display, { type: MODAL_DIALOG, parent: p });
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(d.mappedInhibitCount, 1);
        fireMapped(d);
        assert.equal(d.mappedInhibitCount, 1, "release deferred out of the mapped dispatch");
        e.nextInhibitsToThrow = 1;
        assert.equal(vis.hideFamilyContaining(p), false, "sibling inhibit fails: the hide rolls back");
        assert.equal(p.mappedInhibitCount, 0, "rollback released the root");
        assert.equal(d.mappedInhibitCount, 1, "newcomer still held after the rollback");
        assert.equal(vis.isHeldNewcomer(d), true, "takeover cancels only the deferred release, not the hold");
        flushMappedRelease();
        assert.equal(d.mappedInhibitCount, 1, "the cancelled deferred release does not fire");
        __flushGlue();
        assert.equal(d.mappedInhibitCount, 0, "the 2 s deadline still releases it under the shown family");
        assert.equal(vis.isHeldNewcomer(d), false);
        assertBlockInvariant(display);
    });

    it("judges the root only: a sticky transient of a sticky root releases at mapped", () => {
        const { display } = fixture();
        const p = visWin(display, { onAll: true });
        const d = visWin(display, { type: MODAL_DIALOG, parent: p, onAll: true });
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(d.mappedInhibitCount, 1);
        fireMapped(d);
        assert.equal(d.mappedInhibitCount, 1, "release deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(d.mappedInhibitCount, 0, "root pin blocked: shown, released at the redraw");
        assert.equal(p.mappedInhibitCount, 0);
    });

    it("skips override-redirect, non-application types, disarmed and out-of-scope windows", () => {
        const { display } = fixture();
        const { vis } = makeVis(display);
        const orWin = visWin(display);
        orWin.override_redirect = true;
        assert.equal(vis.holdNewWindow(orWin), false);
        assert.equal(orWin.mappedInhibitCount, 0);
        const dock = visWin(display, { type: DOCK });
        assert.equal(vis.holdNewWindow(dock), false);
        assert.equal(dock.mappedInhibitCount, 0);
        const other = visWin(display, { type: 999 });
        assert.equal(vis.holdNewWindow(other), false);
        assert.equal(other.mappedInhibitCount, 0);
        const disarmed = makeVis(display, { armed: false });
        const w = visWin(display);
        assert.equal(disarmed.vis.holdNewWindow(w), false);
        assert.equal(w.mappedInhibitCount, 0);
        const scoped = makeVis(display, { holdableInScope: false });
        assert.equal(scoped.vis.holdNewWindow(w), false);
        assert.equal(w.mappedInhibitCount, 0);
        assert.equal(vis.isHeldNewcomer(w), false);
    });

    it("refused newcomer never reveals hidden relatives; deadline shows the family", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        d.nextInhibitsToThrow = 1;
        assert.equal(vis.holdNewWindow(d), true, "a refusal entry still bounds the newcomer");
        assert.equal(d.mappedInhibitCount, 0, "the inhibit was refused");
        assert.equal(vis.isLedgered(d), false, "no ledger count of ours in a refusal");
        assert.equal(vis.isHeldNewcomer(d), true);
        fireMapped(d);
        assert.equal(p.mappedInhibitCount, 1, "mapped on a refusal reveals no relatives");
        assert.equal(vis.isHeldNewcomer(d), true);
        d.fire("notify::on-all-workspaces", d as never);
        assert.equal(p.mappedInhibitCount, 1, "on-all-workspaces rejudge keeps hidden relatives");
        vis.rejudgeHeld(d);
        assert.equal(p.mappedInhibitCount, 1, "capture rejudge keeps hidden relatives");
        __flushGlue();
        assert.equal(p.mappedInhibitCount, 0, "the deadline at latest shows the whole family");
        assert.equal(vis.isHeldNewcomer(d), false);
    });

    it("refusal rejudge on a shown family drops the entry without uninhibiting", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        d.nextInhibitsToThrow = 1;
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(vis.showFamilyContaining(p), true);
        assert.equal(p.mappedInhibitCount, 0);
        vis.rejudgeHeld(d);
        assert.equal(vis.isHeldNewcomer(d), false);
        assert.equal(d.uninhibitCalls, 0, "nothing of ours was inhibited, nothing released");
        __flushGlue();
        assert.equal(d.uninhibitCalls, 0);
    });

    it("foreign-inhibited newcomer is tracked but never counted by us", () => {
        const { display } = fixture();
        const w = visWin(display);
        w.mappedInhibitCount = 1; // someone else's hold
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(w), true);
        assert.equal(w.inhibitCalls, 0, "already inhibited: no second count of ours");
        assert.equal(vis.isLedgered(w), false);
        fireMapped(w);
        assert.equal(w.mappedInhibitCount, 1, "foreign count survives our release");
        assert.equal(w.uninhibitCalls, 0);
        assert.equal(vis.isHeldNewcomer(w), false);
    });

    it("destroyed while held leaves no timer and no uninhibit on the corpse", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(w), true);
        vis.forgetHeld(w); // unmanaging lane
        w.gone = true;
        __flushGlue(); // a live timer would throw reading the corpse
        assert.equal(w.mappedInhibitCount, 1, "corpses are never uninhibited");
        vis.forgetWindow(w);
        assert.equal(vis.isLedgered(w), false);
    });

    it("holds several windows at once, each on its own mapped and deadline", () => {
        const { display } = fixture();
        const a = visWin(display);
        const b = visWin(display);
        const c = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(a), true);
        assert.equal(vis.holdNewWindow(b), true);
        assert.equal(vis.holdNewWindow(c), true);
        fireMapped(b);
        assert.equal(b.mappedInhibitCount, 1, "release deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(b.mappedInhibitCount, 0);
        assert.equal(a.mappedInhibitCount + c.mappedInhibitCount, 2, "siblings still held past the redraw");
        __flushGlue();
        assert.equal(a.mappedInhibitCount + b.mappedInhibitCount + c.mappedInhibitCount, 0);
        assert.equal(vis.isHeldNewcomer(a), false);
        assert.equal(vis.isHeldNewcomer(b), false);
        assert.equal(vis.isHeldNewcomer(c), false);
    });

    it("releaseAll and disposal cancel held timers; the rebind path releases through its deadline", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(w), true);
        vis.releaseAll("test");
        assert.equal(w.mappedInhibitCount, 0);
        assert.equal(vis.isHeldNewcomer(w), false);
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "no held timer fired after releaseAll");

        assert.equal(vis.holdNewWindow(w), true);
        vis.armReleaseDeadline();
        assert.equal(vis.isHeldNewcomer(w), true, "rebind arming leaves the held timer pending (B1)");
        assert.equal(w.mappedInhibitCount, 1);
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "rebind deadline path released the hold");
        assert.equal(vis.isHeldNewcomer(w), false);

        const { vis: vis2 } = makeVis(display);
        assert.equal(vis2.holdNewWindow(w), true);
        vis2.dispose();
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 1, "disposal cancels the timer; nothing fires after");
    });

    it("unknown transient chain releases at mapped: keep only when proven hidden (F2)", () => {
        const { display } = fixture();
        const p = visWin(display);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        d.throwOnTransient = true;
        const { vis } = makeVis(display);
        assert.equal(vis.holdNewWindow(d), true);
        fireMapped(d);
        assert.equal(d.mappedInhibitCount, 1, "unknown release deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(d.mappedInhibitCount, 0, "unknown is not proven hidden: redraw releases");
        assert.equal(vis.isHeldNewcomer(d), false);
        __flushGlue();
        assert.equal(d.mappedInhibitCount, 0, "the cancelled deadline does not re-fire");
        // And without mapped, the deadline releases unknown too.
        const d2 = visWin(display, { type: MODAL_DIALOG, parent: p });
        d2.throwOnTransient = true;
        assert.equal(vis.holdNewWindow(d2), true);
        __flushGlue();
        assert.equal(d2.mappedInhibitCount, 0, "deadline releases what mapped could not judge");
    });

    it("hold timer is 2000 ms, distinct from the 5 s rebind deadline, and survives rebind success (B1)", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        const holdTimers = (): number =>
            gjsFake.glueQueue.filter((entry) => entry.interval === 2000).length;
        const before = holdTimers();
        assert.equal(vis.holdNewWindow(w), true);
        assert.equal(holdTimers(), before + 1, "exactly one new 2000 ms timer");
        vis.armReleaseDeadline();
        assert.ok(gjsFake.glueQueue.some((entry) => entry.interval === 5000), "the 5 s rebind timer is distinct");
        assert.equal(holdTimers(), before + 1, "arming the rebind deadline must not cancel held timers");
        vis.cancelReleaseDeadline(); // the fresh-capture success point
        assert.equal(holdTimers(), before + 1, "rebind success leaves the held timer pending, never re-armed");
        assert.equal(vis.isHeldNewcomer(w), true);
        assert.equal(w.mappedInhibitCount, 1);
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "the still-pending 2 s timer released it");
        assert.equal(vis.isHeldNewcomer(w), false);
    });

    it("releaseAll drops refusal entries with their signals (F3)", () => {
        const { display } = fixture();
        const p = visWin(display);
        const { vis } = makeVis(display);
        assert.equal(vis.hideFamilyContaining(p), true);
        const d = visWin(display, { type: MODAL_DIALOG, parent: p });
        d.nextInhibitsToThrow = 1;
        assert.equal(vis.holdNewWindow(d), true);
        assert.equal(vis.isHeldNewcomer(d), true);
        vis.releaseAll("test");
        assert.equal(p.mappedInhibitCount, 0);
        assert.equal(vis.isHeldNewcomer(d), false, "refusal entry dropped, not just its timer");
        assert.equal(vis.hideFamilyContaining(p), true);
        fireMapped(d);
        assert.equal(p.mappedInhibitCount, 1, "disconnected mapped watcher cannot act after releaseAll");
        __flushGlue();
        assert.equal(p.mappedInhibitCount, 1, "no held timer survived releaseAll");
        vis.releaseAll("test-end");
    });

    it("focused newcomer: focus cleared first, then the hold proceeds (F4)", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        display.setFocus(w);
        assert.equal(vis.holdNewWindow(w), true);
        assert.equal(display.focus, null, "focus on the newcomer was cleared before inhibiting");
        assert.equal(w.mappedInhibitCount, 1);
        assert.equal(vis.isLedgered(w), true);
        fireMapped(w);
        assert.equal(w.mappedInhibitCount, 1, "release deferred out of the mapped dispatch");
        flushMappedRelease();
        assert.equal(w.mappedInhibitCount, 0);
    });

    it("unreadable focus read refuses the hold fail-closed, no inhibit (F4 residual)", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display, { throwOnFocusRead: true });
        assert.equal(vis.holdNewWindow(w), true, "a refusal entry still bounds the newcomer");
        assert.equal(w.inhibitCalls, 0, "inhibit never attempted without proof of unfocus");
        assert.equal(w.mappedInhibitCount, 0);
        assert.equal(vis.isLedgered(w), false);
        assert.equal(vis.isHeldNewcomer(w), true);
        __flushGlue();
        assert.equal(w.mappedInhibitCount, 0, "deadline shows the family: nothing of ours to release");
        assert.equal(w.uninhibitCalls, 0);
    });

    it("focused newcomer that keeps focus after the clear is refused, never inhibited (F4)", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display, { clearFocusImpl: (): void => undefined });
        display.setFocus(w);
        assert.equal(vis.holdNewWindow(w), true, "a refusal entry still bounds the newcomer");
        assert.equal(w.mappedInhibitCount, 0, "a focused window is never inhibited by the hold");
        assert.equal(vis.isLedgered(w), false);
        assert.equal(display.focus, w, "focus was left where the failed clear left it");
        fireMapped(w);
        assert.equal(vis.isHeldNewcomer(w), false, "shown-family rejudge drops the refusal entry");
        assert.equal(w.mappedInhibitCount, 0);
        assert.equal(w.uninhibitCalls, 0);
    });

    it("deadline arm failure judges immediately", () => {
        const { display } = fixture();
        const w = visWin(display);
        const { vis } = makeVis(display);
        __setTimeoutFailure(true);
        try {
            assert.equal(vis.holdNewWindow(w), true);
        } finally {
            __setTimeoutFailure(false);
        }
        assert.equal(w.mappedInhibitCount, 0, "unarmable timer released at once, not stranded");
        assert.equal(vis.isHeldNewcomer(w), false);
        __flushGlue();
    });
});
