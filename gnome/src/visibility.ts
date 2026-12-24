// Tiler-owned visibility: ledger (set of windows) holding one
// inhibit_mapped count each, whole-family hide at call time,
// and one release routine (show, rollback, releaseAll, sweep)
// ordered deepest-first from live topology, never stored tags.
// Failure/unreadable keeps known ancestors hidden that pass.
// Hide refuses on any unhideable/foreign-inhibited member or a
// pinned root; focus is cleared and re-read first. Requires
// probed API + armed host (owned mode arms it at enable before
// the sweep; native mode never arms): disarmed + empty ledger
// returns before listing/marking, dispose() silences late
// callbacks. Native mode untouched.

import GLib from "gi://GLib";
import Meta from "gi://Meta";
import type { DisplayLike, WindowLike } from "gi://Meta";
import { compatUnsetInputFocus, hasFunction } from "./compat";
import type { OmnitilerLogger } from "./log";
import { nativeStickyOf, windowMatchesScope, windowTypeFor } from "./observe";
import { advanceCounter, constNumber, displayTimeNow, type RuntimeState } from "./runtime-state";

declare const global: { display: DisplayLike };

// Stay hidden while a rebind runs, then release if it has not
// landed in time (section 7). Caller cancels on fresh capture.
const REBIND_DEADLINE_MS = 5000;
// Bounded per-window sweep drain (section 7).
const SWEEP_MAX_PER_WINDOW = 64;

export interface VisibilityHost {
    // Fresh roster over every Meta.Window; null/throw = unreadable.
    listWindows(): readonly WindowLike[] | null;
    getFocusWindow(): WindowLike | null;
    clearFocus(): boolean;
    // Managed by OmniTiler (live-set snapshot plus scope).
    isMemberHideable(win: WindowLike): boolean;
    isArmed(): boolean;
    capabilityTarget(): object | null;
    primaryOnly(): boolean;
    primaryMonitorIndex(): number | null;
    logger: OmnitilerLogger;
    // Fires at the top of every release (releaseAll, sweep,
    // deadline): the state owner cancels any pending owned
    // phase 2 and fences gate-held applies, so nothing can
    // re-hide after a release (section 7 review B1).
    readonly onRelease?: () => void;
}

interface WindowInfo {
    modal: boolean | null;
    candidate: boolean | null;
    transientFor: WindowLike | null | undefined; // undefined = read failed
    overrideRedirect: boolean | null;
}

function probeAvailable(host: VisibilityHost): boolean {
    try {
        const target = host.capabilityTarget();
        if (target === null || target === undefined || typeof target !== "object") {
            return false;
        }
        return hasFunction(target, "inhibit_mapped")
            && hasFunction(target, "uninhibit_mapped")
            && hasFunction(target, "is_mapped_inhibited");
    } catch (error) { void error; return false; }
}

export class GnomeVisibility {
    // Probed once at construction; never read version numbers.
    readonly available: boolean;
    private readonly host: VisibilityHost;
    private readonly ledger = new Set<WindowLike>();
    private readonly dead = new WeakSet<WindowLike>();
    private deadlineId: number | null = null;
    private deadlineEpoch = 0;
    private disposed = false;

    constructor(host: VisibilityHost) {
        this.host = host;
        this.available = probeAvailable(host);
    }

    private isArmed(): boolean {
        try { return this.host.isArmed() === true; } catch (error) { void error; return false; }
    }

    // Ledger membership read for observe/arrival separation of
    // hidden-by-us from other hiding. Pure set read: no listing,
    // no probe, safe on a disposed instance (reads false).
    isLedgered(win: WindowLike): boolean {
        return !this.disposed && this.ledger.has(win);
    }

    // Window-closed row (section 7): drop the ledger entry; the
    // terminal unmanaged signal is the wiring point. Disarmed
    // with an empty ledger marks nothing.
    forgetWindow(win: WindowLike): void {
        if (this.disposed) {
            return;
        }
        const wasLedgered = this.ledger.delete(win);
        if (!wasLedgered && !this.isArmed() && this.ledger.size === 0) {
            return;
        }
        this.dead.add(win);
    }

    // Focus rule (section 5): focus naming a window we hid
    // clears synchronously. Empty ledger reads no focus.
    clearFocusIfLedgerHidden(): boolean {
        if (this.disposed || this.ledger.size === 0) {
            return false;
        }
        const focus = this.readFocus();
        if (!focus.ok || focus.win === null || !this.ledger.has(focus.win)) {
            return false;
        }
        try { this.host.clearFocus(); } catch (error) { void error; }
        return true;
    }

    // Hide the whole family containing the anchor, computed now:
    // root above modal owners, members root plus transitive
    // modal descendants, ancestors first. False when any member
    // cannot be hidden, the root is pinned/unreadable, a member
    // is foreign-inhibited, a read fails, focus stays on a
    // member, or a stopped rollback leaves hidden ancestors.
    hideFamilyContaining(anchor: WindowLike): boolean {
        if (this.disposed || !this.available || !this.isArmed()) {
            return false;
        }
        const fam = this.computeFamily(anchor);
        if (fam === null) {
            return false;
        }
        const members = fam.members;
        const memberSet = new Set(members);
        let focus = this.readFocus();
        if (!focus.ok) {
            return false;
        }
        if (focus.win !== null && memberSet.has(focus.win)) {
            try { this.host.clearFocus(); } catch (error) { void error; }
            focus = this.readFocus();
            if (!focus.ok || (focus.win !== null && memberSet.has(focus.win))) {
                return false;
            }
        }
        const inhibitedNow = new Set<WindowLike>();
        for (const member of members) {
            if (this.dead.has(member) || this.ledger.has(member)) {
                continue;
            }
            if (this.readInhibited(member) !== false) {
                // Unreadable, or foreign-inhibited after the check.
                this.releasePass(inhibitedNow, false);
                return false;
            }
            const outcome = this.inhibitOnce(member);
            if (outcome === "failed") {
                this.releasePass(inhibitedNow, false);
                return false;
            }
            this.ledger.add(member);
            inhibitedNow.add(member);
            if (outcome === "maybe") {
                this.releasePass(inhibitedNow, false);
                return false;
            }
        }
        return true;
    }

    // Release every ledgered window connected to the anchor
    // through modal links, even with an unreadable root above.
    showFamilyContaining(anchor: WindowLike): boolean {
        if (this.disposed || !this.available) {
            return false;
        }
        if (this.ledger.size === 0) {
            return true;
        }
        const targets = this.connectedTargets(anchor);
        return targets.size === 0 || this.releasePass(targets, false).ok;
    }

    // Live modal family for an owned cross-output send: root
    // plus transitive modal descendants over the whole roster,
    // root first, computed now. Topology only - no hideability,
    // pin or ledger gates (a hidden family must move too).
    // Null when the roster is unreadable, the anchor is not on
    // it, or any modal link/type on the chain reads unreadable:
    // the caller holds the send rather than move half a family.
    familyMembersOf(anchor: WindowLike): readonly WindowLike[] | null {
        if (this.disposed || !this.available) {
            return null;
        }
        const roster = this.roster();
        if (roster === null || !roster.set.has(anchor)) {
            return null;
        }
        const infoOf = (win: WindowLike): WindowInfo | null => {
            let modal: boolean | null = null;
            let candidate: boolean | null = null;
            try {
                const kind = windowTypeFor(win);
                modal = kind.modal;
                candidate = kind.candidate;
            } catch (error) { void error; }
            if (modal === null || candidate === null) {
                return null;
            }
            let transientFor: WindowLike | null | undefined;
            try {
                const parent = win.get_transient_for();
                transientFor = parent === null || parent === undefined
                    ? null
                    : (typeof parent === "object" ? parent : undefined);
            } catch (error) { void error; transientFor = undefined; }
            if (transientFor === undefined && modal === true) {
                return null;
            }
            return { modal, candidate, transientFor, overrideRedirect: null };
        };
        const children = new Map<WindowLike, WindowLike[]>();
        for (const win of roster.list) {
            let parent: WindowLike | null = null;
            try {
                const read = win.get_transient_for();
                parent = read !== null && read !== undefined && typeof read === "object" ? read : null;
            } catch (error) {
                void error;
                // An unreadable link anywhere on the roster voids
                // the family (the contract above): dropping just
                // this child would move a split family.
                return null;
            }
            if (parent === null || !roster.set.has(parent)) {
                continue;
            }
            const siblings = children.get(parent) ?? [];
            siblings.push(win);
            children.set(parent, siblings);
        }
        let root: WindowLike | null = null;
        {
            let current = anchor;
            const seen = new Set<WindowLike>([anchor]);
            for (;;) {
                const info = infoOf(current);
                if (info === null) {
                    return null;
                }
                if (info.modal !== true) {
                    root = current;
                    break;
                }
                const parent = info.transientFor ?? null;
                if (parent === null) {
                    root = current;
                    break;
                }
                if (seen.has(parent) || !roster.set.has(parent)) {
                    return null;
                }
                seen.add(parent);
                current = parent;
            }
        }
        if (root === null) {
            return null;
        }
        const members: WindowLike[] = [];
        const inFamily = new Set<WindowLike>([root]);
        const queue: WindowLike[] = [root];
        while (queue.length > 0) {
            const member = queue.shift() as WindowLike;
            members.push(member);
            for (const child of children.get(member) ?? []) {
                if (inFamily.has(child)) {
                    continue;
                }
                const info = infoOf(child);
                if (info === null) {
                    return null;
                }
                if (info.modal !== true) {
                    continue;
                }
                inFamily.add(child);
                queue.push(child);
            }
        }
        return members;
    }

    // Release the ledger only (broker exit, session lost, sleep,
    // deadline, transport failure). A failed first pass is
    // retried once over the remaining entries, same ancestor
    // blocking. Foreign counts are never touched here; section 7
    // gives the roster sweep to enable/disable only (below).
    // Disarmed+empty returns before listing windows.
    releaseAll(reason: string): void {
        this.fireReleaseHook();
        this.cancelReleaseDeadline();
        if (this.disposed || !this.available || (this.ledger.size === 0 && !this.isArmed())) {
            return;
        }
        if (this.releaseLedger()) {
            this.host.logger.debug(`event=visibility-release reason=${reason} remaining=${this.ledger.size}`);
        }
    }

    // Enable/disable only: ledger release (with retry), then
    // (armed only) sweep the roster for anything still
    // inhibited, including another authority's counts.
    releaseAllAndSweep(reason: string): void {
        this.fireReleaseHook();
        this.cancelReleaseDeadline();
        if (this.disposed || !this.available || (this.ledger.size === 0 && !this.isArmed())) {
            return;
        }
        let activity = this.releaseLedger();
        if (this.isArmed()) {
            const roster = this.roster();
            if (roster !== null) {
                const targets = roster.list.filter((win): boolean => this.readInhibited(win) !== false);
                if (targets.length > 0) {
                    const outcome = this.releasePass(targets, true);
                    activity = activity || outcome.changed > 0 || !outcome.ok;
                }
            }
        }
        if (activity) {
            this.host.logger.debug(`event=visibility-release reason=${reason} remaining=${this.ledger.size}`);
        }
    }

    private fireReleaseHook(): void {
        // Owned releases only: in native mode the ledger is
        // never armed, and fenceLocalAuthority reaches
        // releaseAll there too - a native fence must not move
        // the invalid counter or the client floor. Armed
        // owned releases fire even with an empty ledger.
        if (!this.isArmed()) {
            return;
        }
        try {
            this.host.onRelease?.();
        } catch (error) {
            void error;
        }
    }

    private releaseLedger(): boolean {
        if (this.ledger.size === 0) {
            return false;
        }
        let outcome = this.releasePass(new Set(this.ledger), false);
        let activity = outcome.changed > 0 || !outcome.ok;
        if (this.ledger.size > 0) {
            outcome = this.releasePass(new Set(this.ledger), false);
            activity = activity || outcome.changed > 0 || !outcome.ok;
        }
        return activity;
    }

    // Rebind fence (section 7): arms even over an empty ledger
    // (armed host); timer creation failure releases at once.
    // The capture loop cancels on first successful fresh capture.
    armReleaseDeadline(): void {
        this.cancelReleaseDeadline();
        if (this.disposed || !this.available) {
            return;
        }
        if (!this.isArmed() && this.ledger.size === 0) {
            return;
        }
        const epoch = ++this.deadlineEpoch;
        let id: number | null = null;
        try {
            id = GLib.timeout_add(
                constNumber(GLib.PRIORITY_DEFAULT, 0),
                REBIND_DEADLINE_MS,
                (): boolean => {
                    this.deadlineId = null;
                    if (epoch === this.deadlineEpoch && !this.disposed) {
                        this.releaseAll("rebind-deadline");
                    }
                    return false;
                },
            );
        } catch (error) { void error; id = null; }
        if (typeof id !== "number" || !Number.isSafeInteger(id) || id === 0) {
            this.releaseAll("rebind-deadline-arm-failed");
            return;
        }
        this.deadlineId = id;
    }

    cancelReleaseDeadline(): void {
        this.deadlineEpoch += 1;
        const id = this.deadlineId;
        this.deadlineId = null;
        if (id !== null) {
            try { GLib.source_remove(id); } catch (error) { void error; }
        }
    }

    // Teardown tail: late callbacks do nothing after this.
    dispose(): void {
        this.disposed = true;
        this.cancelReleaseDeadline();
    }

    // The one release routine. Order from live topology at pass
    // start: deepest first; a window whose chain could not be
    // fully read sorts ahead of fully-read shallower windows.
    // drainAll=false: one uninhibit per ledger target. drainAll:
    // drain until shown or bound (sweep). Failure/unreadable
    // blocks walked ancestors for this pass; the rest carry on.
    private releasePass(targets: Iterable<WindowLike>, drainAll: boolean): { ok: boolean; changed: number } {
        const list = [...new Set(targets)];
        if (list.length === 0) {
            return { ok: true, changed: 0 };
        }
        const roster = this.roster();
        const rosterSet: ReadonlySet<WindowLike> | null = roster?.set ?? null;
        const rosterIndex = new Map<WindowLike, number>();
        roster?.list.forEach((win, index): void => { rosterIndex.set(win, index); });
        const entries = list.map((win, index) => {
            const walk = this.transientWalk(win, rosterSet);
            return {
                win,
                index: rosterIndex.get(win) ?? index,
                unreadable: walk.unreadable,
                depth: walk.depth,
                ancestors: walk.ancestors,
            };
        });
        entries.sort((a, b): number =>
            (Number(b.unreadable) - Number(a.unreadable)) || (b.depth - a.depth) || (a.index - b.index));
        const blocked = new Set<WindowLike>();
        let ok = true;
        let changed = 0;
        for (const entry of entries) {
            const win = entry.win;
            if (this.dead.has(win)) {
                if (this.ledger.delete(win)) {
                    changed += 1;
                }
                continue;
            }
            if (!drainAll && !this.ledger.has(win)) {
                continue;
            }
            if (blocked.has(win)) {
                ok = false;
                continue;
            }
            const done = drainAll ? this.drainWindow(win) : this.uninhibitOnce(win);
            if (done) {
                this.ledger.delete(win);
                changed += 1;
            } else {
                ok = false;
                this.host.logger.warn("event=visibility-uninhibit-failed");
                for (const ancestor of entry.ancestors) {
                    blocked.add(ancestor);
                }
            }
        }
        return { ok, changed };
    }

    // Live transient ancestors (cycle-safe), stopping at null, a
    // parent outside the roster, a repeat, or an unreadable link.
    private transientWalk(win: WindowLike, rosterSet: ReadonlySet<WindowLike> | null): {
        depth: number; unreadable: boolean; ancestors: WindowLike[];
    } {
        const ancestors: WindowLike[] = [];
        const seen = new Set<WindowLike>([win]);
        let current: WindowLike = win;
        for (;;) {
            let parent: WindowLike | null;
            try {
                parent = current.get_transient_for() ?? null;
            } catch (error) { void error; return { depth: ancestors.length, unreadable: true, ancestors }; }
            if (parent === null || typeof parent !== "object" || seen.has(parent)) {
                return { depth: ancestors.length, unreadable: false, ancestors };
            }
            if (rosterSet !== null && !rosterSet.has(parent)) {
                return { depth: ancestors.length, unreadable: false, ancestors };
            }
            seen.add(parent);
            ancestors.push(parent);
            current = parent;
        }
    }

    // Ledgered windows connected to the anchor through modal
    // links over the whole roster (never-ledgered intermediates
    // connect too). windowTypeFor never throws: unreadable type
    // is candidate:null with modal:false, which is unknown, not
    // proven non-modal, so it stays a possible link; a link is
    // only excluded when proven non-modal. A ledgered window
    // whose upward chain hits an unreadable transient link
    // before a proven barrier cannot be proven unconnected and
    // is included. If the anchor's own upward chain is
    // unreadable, nothing above it is provable either, so every
    // ledgered window is a target. Unreadable roster likewise.
    private connectedTargets(anchor: WindowLike): Set<WindowLike> {
        const roster = this.roster();
        if (roster === null) {
            return new Set(this.ledger);
        }
        const nodes = new Set<WindowLike>(roster.list);
        nodes.add(anchor);
        const parentOf = new Map<WindowLike, WindowLike | null>();
        const unreadable = new Set<WindowLike>();
        const linkedUp = new Set<WindowLike>();
        const adjacency = new Map<WindowLike, WindowLike[]>();
        const link = (a: WindowLike, b: WindowLike): void => {
            const siblings = adjacency.get(a) ?? [];
            siblings.push(b);
            adjacency.set(a, siblings);
        };
        for (const win of nodes) {
            let parent: WindowLike | null = null;
            try {
                const read = win.get_transient_for();
                parent = read !== null && read !== undefined && typeof read === "object" ? read : null;
            } catch (error) { void error; unreadable.add(win); }
            parentOf.set(win, parent);
            if (parent === null || !nodes.has(parent)) {
                continue;
            }
            let possible = true;
            try {
                const kind = windowTypeFor(win);
                possible = kind.modal === true || kind.candidate === null;
            } catch (error) { void error; }
            if (!possible) {
                continue;
            }
            linkedUp.add(win);
            link(win, parent);
            link(parent, win);
        }
        {
            let current: WindowLike = anchor;
            const seen = new Set<WindowLike>();
            while (!seen.has(current)) {
                seen.add(current);
                if (unreadable.has(current)) {
                    return new Set(this.ledger);
                }
                const parent = parentOf.get(current) ?? null;
                if (parent === null || !nodes.has(parent) || !linkedUp.has(current)) {
                    break;
                }
                current = parent;
            }
        }
        const visited = new Set<WindowLike>([anchor]);
        const queue: WindowLike[] = [anchor];
        const targets = new Set<WindowLike>();
        while (queue.length > 0) {
            const current = queue.shift() as WindowLike;
            if (this.ledger.has(current)) {
                targets.add(current);
            }
            for (const next of adjacency.get(current) ?? []) {
                if (!visited.has(next)) {
                    visited.add(next);
                    queue.push(next);
                }
            }
        }
        for (const win of this.ledger) {
            if (targets.has(win)) {
                continue;
            }
            let current: WindowLike = win;
            const seen = new Set<WindowLike>();
            while (!seen.has(current)) {
                seen.add(current);
                if (unreadable.has(current)) {
                    targets.add(win);
                    break;
                }
                const parent = parentOf.get(current) ?? null;
                if (parent === null || !nodes.has(parent) || !linkedUp.has(current)) {
                    break;
                }
                if (parent === anchor) {
                    targets.add(win);
                    break;
                }
                current = parent;
            }
        }
        return targets;
    }

    private computeFamily(anchor: WindowLike): { root: WindowLike; members: WindowLike[] } | null {
        const roster = this.roster();
        if (roster === null || !roster.set.has(anchor)) {
            return null;
        }
        const memo = new Map<WindowLike, WindowInfo>();
        const infoOf = (win: WindowLike): WindowInfo => {
            const known = memo.get(win);
            if (known !== undefined) {
                return known;
            }
            let modal: boolean | null = null;
            let candidate: boolean | null = null;
            try {
                const kind = windowTypeFor(win);
                modal = kind.modal;
                candidate = kind.candidate;
            } catch (error) { void error; }
            let transientFor: WindowLike | null | undefined;
            try {
                const parent = win.get_transient_for();
                transientFor = parent === null || parent === undefined
                    ? null
                    : (typeof parent === "object" ? parent : undefined);
            } catch (error) { void error; transientFor = undefined; }
            let overrideRedirect: boolean | null = null;
            try {
                const value: unknown = win.override_redirect;
                overrideRedirect = value === true ? true : value === false ? false : null;
            } catch (error) { void error; }
            const info: WindowInfo = { modal, candidate, transientFor, overrideRedirect };
            memo.set(win, info);
            return info;
        };
        const children = new Map<WindowLike, WindowLike[]>();
        let unknownModalOwner = false;
        for (const win of roster.list) {
            const info = infoOf(win);
            if (info.transientFor === undefined && info.modal === true) {
                unknownModalOwner = true;
            }
            if (info.transientFor !== null && info.transientFor !== undefined) {
                const siblings = children.get(info.transientFor) ?? [];
                siblings.push(win);
                children.set(info.transientFor, siblings);
            }
        }
        let root: WindowLike | null = null;
        let blocked = false;
        {
            let current: WindowLike = anchor;
            const seen = new Set<WindowLike>([anchor]);
            for (;;) {
                const info = infoOf(current);
                if (info.candidate === null || info.modal === null) { blocked = true; break; }
                if (!info.modal) {
                    root = current;
                    break;
                }
                const parent = info.transientFor;
                if (parent === undefined) { blocked = true; break; }
                if (parent === null) {
                    root = current;
                    break;
                }
                if (seen.has(parent) || !roster.set.has(parent)) { blocked = true; break; }
                seen.add(parent);
                current = parent;
            }
        }
        if (root === null || unknownModalOwner) {
            return null;
        }
        const members: WindowLike[] = [];
        const inFamily = new Set<WindowLike>([root]);
        const queue: WindowLike[] = [root];
        while (queue.length > 0) {
            const member = queue.shift() as WindowLike;
            members.push(member);
            for (const child of children.get(member) ?? []) {
                if (inFamily.has(child)) {
                    continue;
                }
                const info = infoOf(child);
                if (info.candidate === null || info.modal === null) {
                    blocked = true;
                    continue;
                }
                if (info.modal) {
                    inFamily.add(child);
                    queue.push(child);
                }
            }
        }
        if (blocked) {
            return null;
        }
        for (const member of members) {
            const info = infoOf(member);
            if (info.candidate === false || info.overrideRedirect === true) {
                return null;
            }
            let hideable = false;
            try { hideable = this.host.isMemberHideable(member) === true; } catch (error) { void error; }
            if (!hideable) {
                return null;
            }
            const current = this.readInhibited(member);
            if (current === null || (current === true && !this.ledger.has(member))) {
                return null;
            }
        }
        return this.rootPinBlocked(root) ? null : { root, members };
    }

    // Root-only pin (section 8): nativeStickyOf on the root;
    // ambiguous null (forced on-all, primary-only secondary) is
    // not a pin. Unreadable reads block like a pin.
    private rootPinBlocked(root: WindowLike): boolean {
        let primaryOnly = false;
        try { primaryOnly = this.host.primaryOnly() === true; } catch (error) { void error; }
        let onPrimary = true;
        if (primaryOnly) {
            let monitor: unknown;
            try {
                monitor = root.get_monitor();
            } catch (error) { void error; return true; }
            if (typeof monitor !== "number" || !Number.isSafeInteger(monitor) || monitor < 0) { return true; }
            let primary: number | null = null;
            try { primary = this.host.primaryMonitorIndex(); } catch (error) { void error; }
            if (primary === null) { return true; }
            onPrimary = monitor === primary;
        }
        let sticky: boolean | null;
        try {
            sticky = nativeStickyOf(root, primaryOnly, onPrimary);
        } catch (error) { void error; return true; }
        return sticky === true;
    }

    private roster(): { list: WindowLike[]; set: Set<WindowLike> } | null {
        let listed: readonly WindowLike[] | null;
        try {
            listed = this.host.listWindows();
        } catch (error) { void error; return null; }
        if (!Array.isArray(listed)) {
            return null;
        }
        const list: WindowLike[] = [];
        const set = new Set<WindowLike>();
        for (const win of listed) {
            if (win !== null && win !== undefined && typeof win === "object" && !set.has(win)) {
                set.add(win);
                list.push(win);
            }
        }
        return { list, set };
    }

    private readFocus(): { win: WindowLike | null; ok: boolean } {
        try {
            const win = this.host.getFocusWindow();
            if (win === null || win === undefined) {
                return { win: null, ok: true };
            }
            return typeof win === "object" ? { win, ok: true } : { win: null, ok: false };
        } catch (error) { void error; return { win: null, ok: false }; }
    }

    private readInhibited(win: WindowLike): boolean | null {
        try {
            if (typeof win.is_mapped_inhibited !== "function") {
                return null;
            }
            const value = win.is_mapped_inhibited();
            return value === true ? true : value === false ? false : null;
        } catch (error) { void error; return null; }
    }

    // Verify-read either way: landed-then-threw is ok, unreadable
    // verify is maybe (caller ledgers it for rollback/release).
    private inhibitOnce(win: WindowLike): "ok" | "maybe" | "failed" {
        try { win.inhibit_mapped?.(); } catch (error) { void error; }
        const after = this.readInhibited(win);
        if (after === true) {
            return "ok";
        }
        return after === null ? "maybe" : "failed";
    }

    // Verify-read on throw: landed counts as released; still
    // inhibited or unreadable counts as failed (ancestors stay).
    private uninhibitOnce(win: WindowLike): boolean {
        const before = this.readInhibited(win);
        if (before === false) {
            return true; // already shown; our count is gone
        }
        if (before === null) {
            return false;
        }
        try {
            win.uninhibit_mapped?.();
        } catch (error) { void error; return this.readInhibited(win) === false; }
        return this.readInhibited(win) === false;
    }

    private drainWindow(win: WindowLike): boolean {
        for (let count = 0; count < SWEEP_MAX_PER_WINDOW; count += 1) {
            const current = this.readInhibited(win);
            if (current === false) {
                return true;
            }
            if (current === null) {
                return false;
            }
            try {
                win.uninhibit_mapped?.();
            } catch (error) { void error; return this.readInhibited(win) === false; }
        }
        return this.readInhibited(win) === false;
    }
}

// Production host: roster/focus read the display directly,
// hideability is live-set membership inside scope, arm gate
// stays false until stage 4's owned mode exists.
export function createStateVisibility(state: RuntimeState): GnomeVisibility {
    return new GnomeVisibility({
        listWindows: (): readonly WindowLike[] | null => {
            try {
                const wins = global.display.list_all_windows();
                return Array.isArray(wins) ? wins : null;
            } catch (error) { void error; return null; }
        },
        getFocusWindow: (): WindowLike | null => global.display.get_focus_window() ?? null,
        clearFocus: (): boolean => {
            try {
                return compatUnsetInputFocus(global.display, displayTimeNow());
            } catch (error) { void error; return false; }
        },
        isMemberHideable: (win: WindowLike): boolean => {
            try {
                // The grabbed window is held: a move/resize drag
                // must never have its surface inhibited
                // mid-gesture. The owned apply predicate defers
                // whole visibility phases during any grab; this
                // is the member-level second fence for a grab
                // that began on a family member after that check.
                return win !== state.grabWindow
                    && state.liveSet.has(win)
                    && (state.scope.length === 0 || windowMatchesScope(win, state.scope));
            } catch (error) { void error; return false; }
        },
        isArmed: (): boolean => state.visibilityArmed === true,
        capabilityTarget: (): object | null => {
            try {
                const proto: unknown = Meta.Window?.prototype;
                return proto !== null && proto !== undefined && typeof proto === "object" ? proto : null;
            } catch (error) { void error; return null; }
        },
        primaryOnly: (): boolean => state.workspaceGates?.[0] === true,
        primaryMonitorIndex: (): number | null => {
            try {
                const monitor = global.display.get_primary_monitor();
                return Number.isSafeInteger(monitor) && monitor >= 0 ? monitor : null;
            } catch (error) { void error; return null; }
        },
        logger: state.log,
        // Every release (transport failure, rebind deadline,
        // fence, teardown) cancels a pending owned phase 2 and
        // advances the invalid floor, so a gate-held apply also
        // drops on freshness instead of re-hiding afterwards.
        // A fresh capture after rebind re-derives legitimate
        // hides, so cancelling here is always safe.
        onRelease: (): void => {
            state.ownedPhaseEpoch += 1;
            const cancel = state.ownedPhase2Cancel;
            state.ownedPhase2Cancel = null;
            try {
                cancel?.();
            } catch (error) {
                void error;
            }
            try {
                state.client?.noteNativeInvalid(advanceCounter(state, "invalid"));
            } catch (error) {
                void error;
            }
        },
    });
}
