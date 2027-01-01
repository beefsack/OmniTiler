// GNOME shortcut catalog + binder behavior against structural
// fakes that mirror the real GJS seams the integration unit will
// supply: Gio.Settings strv reads with changed::key signals,
// Main.wm.addKeybinding/removeKeybinding, and the synchronous
// Meta.Display grab/ungrab accelerator probe. Every fake records
// into one shared event log so ordering guarantees (handlers
// connected before any registration; probe before add; removal
// before re-validation) are assertions, not intentions.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

import type { WorldCommand } from "../../ts/world-client/src/index";
import {
    GNOME_SHORTCUT_CATALOG,
    GNOME_SHORTCUT_TOKENS,
    GnomeShortcutBinder,
    gnomeAcceleratorForCanonicalChord,
    gnomeShortcutKeyForToken,
    parseAllowlistedAccelerator,
    type GnomePressStamp,
    type GnomeShortcutBinderOptions,
    type GnomeShortcutSettingsLike,
} from "../src/shortcuts";

const CONSTANTS = { keyBindingFlagsNone: 0, keyBindingIgnoreAutorepeat: 16, actionModeNormal: 0, keyBindingActionNone: 0 };

type ChangedHandler = (settings: GnomeShortcutSettingsLike, key: string) => void;

class FakeSettings implements GnomeShortcutSettingsLike {
    readonly values = new Map<string, string[]>();
    readonly handlers = new Map<string, Map<number, ChangedHandler>>();
    readonly disconnected: number[] = [];
    private seq = 0;

    constructor(private readonly events: string[]) {
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            this.values.set(gnomeShortcutKeyForToken(entry.token), [...entry.defaultAccelerators]);
        }
    }

    get_strv(key: string): string[] {
        return [...(this.values.get(key) ?? [])];
    }

    connect(signal: string, handler: ChangedHandler): number {
        this.seq += 1;
        const id = this.seq;
        const key = signal.replace("changed::", "");
        let byId = this.handlers.get(key);
        if (byId === undefined) {
            byId = new Map();
            this.handlers.set(key, byId);
        }
        byId.set(id, handler);
        this.events.push(`connect:${key}`);
        return id;
    }

    disconnect(id: number): void {
        this.disconnected.push(id);
        for (const byId of this.handlers.values()) {
            byId.delete(id);
        }
    }

    // A foreign settings write: value changed underneath the binder,
    // then the changed signal fires.
    foreignWrite(key: string, values: string[]): void {
        this.values.set(key, [...values]);
        const byId = this.handlers.get(key);
        if (byId !== undefined) {
            for (const handler of [...byId.values()]) {
                handler(this, key);
            }
        }
    }
}

class FakeWm {
    readonly actions = new Map<string, { flags: number; mode: number; chords: readonly string[]; handler: (...args: readonly unknown[]) => void }>();
    readonly noneFor = new Set<string>();
    readonly throwsFor = new Set<string>();
    // Removal hook: the fixture marks the removed action's chords
    // as still held by the not-yet-reloaded native table.
    onRemove: ((name: string, chords: readonly string[]) => void) | null = null;
    onAdd: ((name: string) => void) | null = null;

    constructor(private readonly events: string[]) {}

    addKeybinding(
        name: string,
        settings: GnomeShortcutSettingsLike,
        flags: number,
        mode: number,
        handler: (...args: readonly unknown[]) => void,
    ): number {
        this.events.push(`add:${name}`);
        if (this.noneFor.has(name)) {
            return 0;
        }
        if (this.throwsFor.has(name)) {
            throw new Error(`addKeybinding refused ${name}`);
        }
        this.actions.set(name, { flags, mode, chords: settings.get_strv(name), handler });
        this.onAdd?.(name);
        return 1;
    }

    removeKeybinding(name: string): void {
        this.events.push(`remove:${name}`);
        const previous = this.actions.get(name);
        this.actions.delete(name);
        this.onRemove?.(name, previous?.chords ?? []);
    }

    press(token: string): void {
        const action = this.actions.get(gnomeShortcutKeyForToken(token));
        assert.ok(action !== undefined, `expected a bound action for ${token}`);
        action.handler();
    }
}

class FakeDisplayProbe {
    readonly held = new Set<string>();
    // Chords our own removed actions still occupy in the stale
    // native table until the queued prefs reload lands.
    readonly staleHeld = new Set<string>();
    readonly probed: string[] = [];
    readonly grabFlags: number[] = [];
    readonly aliases = new Map<string, string>();
    readonly grabs = new Map<number, string>();
    readonly ungrabAttempts: number[] = [];
    // Seam-level ungrab unknowns keyed by native key: configured
    // attempts throw while the grab stays held, modelling an
    // adapter/native failure whose outcome cannot be confirmed.
    private readonly ungrabThrowLeft = new Map<string, number>();
    private readonly ungrabThrowAlways = new Set<string>();
    private seq = 0;

    constructor(private readonly events: string[]) {}

    grabAccelerator(accelerator: string, flags: number): number {
        this.probed.push(accelerator);
        this.grabFlags.push(flags);
        this.events.push(`probe:${accelerator}`);
        const nativeKey = this.aliases.get(accelerator) ?? accelerator;
        if (this.held.has(nativeKey) || this.staleHeld.has(nativeKey) || [...this.grabs.values()].includes(nativeKey)) {
            return 0;
        }
        this.seq += 1;
        this.grabs.set(this.seq, nativeKey);
        return this.seq;
    }

    throwOnUngrabFor(nativeKey: string, times: number): void {
        this.ungrabThrowLeft.set(nativeKey, times);
    }

    throwOnUngrabAlways(nativeKey: string): void {
        this.ungrabThrowAlways.add(nativeKey);
    }

    clearUngrabThrows(): void {
        this.ungrabThrowLeft.clear();
        this.ungrabThrowAlways.clear();
    }

    ungrabAccelerator(actionId: number): boolean {
        this.ungrabAttempts.push(actionId);
        const nativeKey = this.grabs.get(actionId);
        if (nativeKey === undefined) {
            // Mutter false: no external grab entry for this id.
            return false;
        }
        if (this.ungrabThrowAlways.has(nativeKey)) {
            throw new Error(`ungrab unavailable for ${nativeKey}`);
        }
        const left = this.ungrabThrowLeft.get(nativeKey) ?? 0;
        if (left > 0) {
            this.ungrabThrowLeft.set(nativeKey, left - 1);
            throw new Error(`ungrab unavailable for ${nativeKey}`);
        }
        return this.grabs.delete(actionId);
    }

    applyNativeReload(): void {
        this.staleHeld.clear();
    }
}

// One-shot idle-style queue: callbacks run only when flushed, in
// scheduling order, and cancelled entries never run (the binder's
// cancel port). The fixture flushes native reloads first, mirroring
// the later-priority idle the integration supplies.
class FakeNativeScheduler {
    private readonly queue: Array<{ callback: () => void; cancelled: boolean }> = [];

    schedule(callback: () => void): () => void {
        const entry = { callback, cancelled: false };
        this.queue.push(entry);
        return () => {
            entry.cancelled = true;
        };
    }

    flush(): void {
        const due = this.queue.splice(0, this.queue.length);
        for (const entry of due) {
            if (!entry.cancelled) {
                entry.callback();
            }
        }
    }
}

interface BinderFixture {
    readonly events: string[];
    readonly settings: FakeSettings;
    readonly wm: FakeWm;
    readonly display: FakeDisplayProbe;
    readonly scheduler: FakeNativeScheduler;
    readonly retryScheduler: FakeNativeScheduler;
    runNativeIdle: () => void;
    binder: GnomeShortcutBinder;
    readonly submitted: Array<{ token: string; command: WorldCommand }>;
    readonly submittedStamps: Array<GnomePressStamp | null>;
    pressStamp: GnomePressStamp | null;
    readonly failed: string[];
    readonly ungrabFailed: Array<{ readonly actionId: number; readonly accelerator: string }>;
    submitOk: boolean;
    submitThrows: boolean;
    resizeSignature: string | null;
    tilingCommand: WorldCommand | null;
}

function makeBinder(overrides?: {
    readonly settings?: Readonly<Record<string, readonly string[]>>;
    readonly held?: readonly string[];
    readonly wmNone?: readonly string[];
    readonly wmThrows?: readonly string[];
    readonly withConflictRetry?: boolean;
    readonly omitUngrabFailedCallback?: boolean;
    readonly onRefused?: GnomeShortcutBinderOptions["onRefused"];
    readonly onBindPassComplete?: GnomeShortcutBinderOptions["onBindPassComplete"];
}): BinderFixture {
    const events: string[] = [];
    const settings = new FakeSettings(events);
    for (const [token, values] of Object.entries(overrides?.settings ?? {})) {
        settings.values.set(gnomeShortcutKeyForToken(token), [...values]);
    }
    const wm = new FakeWm(events);
    for (const token of overrides?.wmNone ?? []) {
        wm.noneFor.add(gnomeShortcutKeyForToken(token));
    }
    for (const token of overrides?.wmThrows ?? []) {
        wm.throwsFor.add(gnomeShortcutKeyForToken(token));
    }
    const display = new FakeDisplayProbe(events);
    for (const chord of overrides?.held ?? []) {
        display.held.add(chord);
    }
    const scheduler = new FakeNativeScheduler();
    const retryScheduler = new FakeNativeScheduler();
    wm.onRemove = (_name, chords) => {
        for (const chord of chords) {
            display.staleHeld.add(chord);
        }
    };
    const submitted: BinderFixture["submitted"] = [];
    const submittedStamps: BinderFixture["submittedStamps"] = [];
    const failed: string[] = [];
    const ungrabFailed: BinderFixture["ungrabFailed"] = [];
    const fixture: BinderFixture = {
        events,
        settings,
        wm,
        display,
        scheduler,
        retryScheduler,
        runNativeIdle: () => undefined,
        submitted,
        submittedStamps,
        pressStamp: null,
        failed,
        ungrabFailed,
        submitOk: true,
        submitThrows: false,
        resizeSignature: null,
        tilingCommand: null,
        binder: null as unknown as GnomeShortcutBinder,
    };
    fixture.runNativeIdle = () => {
        display.applyNativeReload();
        scheduler.flush();
    };
    const binderOptions: GnomeShortcutBinderOptions = {
        wm,
        settings,
        display,
        constants: CONSTANTS,
        scheduleAfterNativeUpdate: (callback) => scheduler.schedule(callback),
        ...(overrides?.withConflictRetry === true
            ? { scheduleConflictRetry: (callback: () => void) => retryScheduler.schedule(callback) }
            : {}),
        submitCommand: (command, token, stamp) => {
            if (fixture.submitThrows) {
                throw new Error("inline capture refused");
            }
            if (!fixture.submitOk) {
                return false;
            }
            submitted.push({ token, command });
            submittedStamps.push(stamp);
            return true;
        },
        onFailed: (token) => {
            failed.push(token);
        },
        ...(overrides?.onRefused === undefined ? {} : { onRefused: overrides.onRefused }),
        ...(overrides?.onBindPassComplete === undefined ? {} : { onBindPassComplete: overrides.onBindPassComplete }),
        ...(overrides?.omitUngrabFailedCallback === true
            ? {}
            : {
                onUngrabFailed: (actionId: number, accelerator: string): void => {
                    ungrabFailed.push({ actionId, accelerator });
                },
            }),
        env: {
            readPressStamp: () => fixture.pressStamp,
            readResizeSignature: () => fixture.resizeSignature,
            toggleWorkspaceTilingCommand: () => fixture.tilingCommand,
        },
    };
    fixture.binder = new GnomeShortcutBinder(binderOptions);
    return fixture;
}

function statusOf(fixture: BinderFixture, token: string): string {
    const entry = fixture.binder.snapshotReport().entries.find((row) => row.token === token);
    assert.ok(entry !== undefined, `missing status for ${token}`);
    return entry.status;
}

function probeIdFor(fixture: BinderFixture, accelerator: string): number {
    for (const [id, chord] of fixture.display.grabs.entries()) {
        if (chord === accelerator) {
            return id;
        }
    }
    assert.fail(`no held probe for ${accelerator}`);
}

function ungrabAttemptsFor(fixture: BinderFixture, actionId: number): number {
    return fixture.display.ungrabAttempts.filter((id) => id === actionId).length;
}

describe("GNOME shortcut catalog", () => {
    it("carries the 71 supported actions with no launchers", () => {
        assert.equal(GNOME_SHORTCUT_TOKENS.length, 71);
        assert.equal(new Set(GNOME_SHORTCUT_TOKENS).size, 71);
        assert.equal(GNOME_SHORTCUT_TOKENS.includes("workspace-output"), false);
        for (const token of GNOME_SHORTCUT_TOKENS) {
            assert.equal(token.startsWith("launch-"), false, token);
        }
    });

    it("defaults every primary action and leaves advanced actions unbound", () => {
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            if (entry.advanced) {
                assert.deepEqual(entry.defaultAccelerators, [], entry.token);
            } else {
                assert.ok(entry.defaultAccelerators.length >= 1, entry.token);
            }
        }
    });

    it("keeps defaults unique, allowlisted, and clear of Super+L", () => {
        const seen = new Map<string, string>();
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            for (const accelerator of entry.defaultAccelerators) {
                assert.equal(seen.has(accelerator), false, `${accelerator} claimed twice`);
                seen.set(accelerator, entry.token);
                assert.ok(parseAllowlistedAccelerator(accelerator) !== null, accelerator);
                assert.notEqual(accelerator, "<Super>l");
            }
        }
        assert.equal(seen.size, 82);
    });

    it("drops only the lock chord from its action and keeps the arrows", () => {
        const byToken = new Map(GNOME_SHORTCUT_CATALOG.map((entry) => [entry.token, entry.defaultAccelerators]));
        assert.deepEqual(byToken.get("focus-right"), ["<Super>Right"]);
        assert.deepEqual(byToken.get("focus-left"), ["<Super>h", "<Super>Left"]);
        assert.deepEqual(byToken.get("toggle-fullscreen"), ["<Super>F11"]);
        assert.deepEqual(byToken.get("workspace-send-2"), ["<Super><Shift>0x0b"]);
        assert.deepEqual(byToken.get("workspace-select-0"), ["<Super>0x13"]);
        assert.deepEqual(byToken.get("send-output-left"), ["<Super><Control><Alt>h", "<Super><Control><Alt>Left"]);
        assert.deepEqual(byToken.get("workspace-select-prev"), [
            "<Super><Control>h",
            "<Super><Control>k",
            "<Super><Control>Left",
            "<Super><Control>Up",
        ]);
    });

    it("pins the shipped schema to the catalog and settings keys", () => {
        const fromRoot = join(process.cwd(), "gnome", "schemas", "org.gnome.shell.extensions.omnitiler.gschema.xml");
        const fromGnome = join(process.cwd(), "schemas", "org.gnome.shell.extensions.omnitiler.gschema.xml");
        const xml = readFileSync(existsSync(fromRoot) ? fromRoot : fromGnome, "utf8");
        assert.ok(xml.includes('id="org.gnome.shell.extensions.omnitiler"'));
        assert.ok(xml.includes('<key name="debug-logging" type="b">'));
        assert.equal(xml.includes("shortcut-profile"), false, "profile key belongs to the unimplemented backend mode");
        assert.equal(xml.includes("shortcut-conflict-mode"), false, "conflict-mode key belongs to the unimplemented backend mode");
        assert.ok(xml.includes('<key name="focus-follows-cursor" type="b">'));
        assert.ok(xml.includes("<default>false</default>"));
        assert.ok(xml.includes('<key name="cursor-warp" type="b">'), "cursor-warp is a portable Settings key (false default; GNOME declares warp:false, so core refuses it as unsupported until the adapter wires it)");
        assert.ok(xml.includes('<key name="gaps-inner" type="i">'));
        assert.ok(xml.includes('<key name="border-width" type="d">'));
        assert.ok(xml.includes('<key name="first-run-completed" type="b">'));
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            assert.ok(xml.includes(`<key name="${gnomeShortcutKeyForToken(entry.token)}" type="as">`), entry.token);
            assert.ok(xml.includes(`<summary>${entry.label}</summary>`), entry.token);
        }
        // D2 guard: every own `as` key carries the omnitiler- prefix,
        // so none can equal a stock Mutter/Shell keybinding key.
        const asKeys: string[] = [];
        for (const match of xml.matchAll(/<key name="([^"]+)" type="as">/g)) {
            const name = match[1];
            if (name !== undefined) {
                asKeys.push(name);
            }
        }
        assert.equal(asKeys.length, 71);
        for (const key of asKeys) {
            assert.ok(key.startsWith("omnitiler-"), key);
        }
        assert.ok(xml.includes("<default>['&lt;Super&gt;Right']</default>"));
        assert.ok(xml.includes("<default>['&lt;Super&gt;h', '&lt;Super&gt;Left']</default>"));
        assert.ok(xml.includes("<default>['&lt;Super&gt;&lt;Shift&gt;0x0b']</default>"));
    });
});

describe("canonical chord projection and allowlist", () => {
    it("projects only chords the evidenced Mutter grammar covers", () => {
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+L"), "<Super>l");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Shift+1"), "<Super><Shift>0x0a");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+9"), "<Super>0x12");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+0"), "<Super>0x13");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Ctrl+H"), "<Super><Control>h");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Alt+Shift+Left"), "<Super><Alt><Shift>Left");
        assert.equal(gnomeAcceleratorForCanonicalChord("Ctrl+H"), "<Control>h");
        assert.equal(gnomeAcceleratorForCanonicalChord("Control+H"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Return"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Backspace"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+Minus"), "<Super>minus");
        assert.equal(gnomeAcceleratorForCanonicalChord("Primary+BracketLeft"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("Shift+H"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("H"), null);
        assert.equal(gnomeAcceleratorForCanonicalChord("Bogus+Stuck"), null);
    });

    it("accepts only the native grammar spelling, never alias spellings", () => {
        assert.deepEqual(parseAllowlistedAccelerator("<Super>l"), {
            modifiers: ["Super"],
            key: "l",
            normalized: "<Super>l",
        });
        assert.deepEqual(parseAllowlistedAccelerator("<Super><Shift>0x0b")?.normalized, "<Super><Shift>0x0b");
        assert.deepEqual(parseAllowlistedAccelerator("<Super>0x0a")?.normalized, "<Super>0x0a");
        assert.deepEqual(parseAllowlistedAccelerator("<Super>0x13")?.normalized, "<Super>0x13");
        assert.deepEqual(parseAllowlistedAccelerator("<Control>l")?.normalized, "<Control>l");
        assert.ok(parseAllowlistedAccelerator("<Super>Return") !== null);
        assert.ok(parseAllowlistedAccelerator("<Super>KP_7") !== null);
        assert.ok(parseAllowlistedAccelerator("<Super>XF86AudioRaiseVolume") !== null);
        assert.ok(parseAllowlistedAccelerator("<Super>F35") !== null);
        for (const refused of [
            "<Super>L",
            "<super>l",
            "<Ctrl>l",
            "Super+l",
            "<Super>",
            "l",
            "",
            "<Super>F36",
            "<Super>Minus",
            "<Super>h x",
            "<AltGr>l",
            "<Super><Super>l",
            "<Super>2",
            "<Super>0",
            "<Super>0x09",
            "<Super>0x14",
            "<Super>0x0A",
            "<Super>0X0a",
        ]) {
            assert.equal(parseAllowlistedAccelerator(refused), null, refused);
        }
    });
});

describe("GnomeShortcutBinder binding", () => {
    it("connects every changed handler before the first registration", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const firstAdd = fixture.events.findIndex((event) => event.startsWith("add:"));
        assert.ok(firstAdd >= 71, "all changed handlers precede addKeybinding");
        assert.deepEqual(
            fixture.events.slice(0, 71),
            GNOME_SHORTCUT_TOKENS.map((token) => `connect:${gnomeShortcutKeyForToken(token)}`),
        );
        fixture.binder.dispose();
    });

    it("fires onBindPassComplete once per completed bind pass, including a delayed rebind", () => {
        let passes = 0;
        const fixture = makeBinder({
            held: ["<Super>Left"],
            onBindPassComplete: () => {
                passes += 1;
            },
        });
        fixture.binder.bindAll();
        assert.equal(passes, 1);
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        fixture.display.held.delete("<Super>Left");
        fixture.settings.foreignWrite("shortcut-backend-state", []);
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(passes, 2);
        fixture.binder.dispose();
    });

    it("binds primaries, leaves advanced unbound, and probes before adding", () => {
        const fixture = makeBinder();
        const report = fixture.binder.bindAll();
        assert.equal(report.entries.length, 71);
        for (const entry of report.entries) {
            if (entry.token.startsWith("workspace-stay") || entry.token.startsWith("migrate-workspace") || entry.token.endsWith("-stay")) {
                assert.equal(entry.status, "unbound-empty", entry.token);
            } else {
                assert.equal(entry.status, "bound", entry.token);
            }
        }
        const probeAt = fixture.events.indexOf("probe:<Super>h");
        const addAt = fixture.events.indexOf("add:omnitiler-focus-left");
        assert.ok(probeAt !== -1 && addAt !== -1 && probeAt < addAt, "probe precedes registration");
        assert.equal(fixture.wm.actions.get("omnitiler-focus-left")?.flags, CONSTANTS.keyBindingIgnoreAutorepeat);
        assert.equal(fixture.wm.actions.get("omnitiler-resize-grow-left")?.flags, CONSTANTS.keyBindingFlagsNone);
        assert.equal(fixture.wm.actions.get("omnitiler-focus-left")?.mode, CONSTANTS.actionModeNormal);
        assert.ok(fixture.display.grabFlags.every((flags) => flags === CONSTANTS.keyBindingFlagsNone));
        fixture.binder.dispose();
    });

    it("binds a refused chord once Apply frees it without touching its key", () => {
        const fixture = makeBinder({ held: ["<Super>Left"] });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        fixture.display.held.delete("<Super>Left");
        fixture.events.length = 0;
        fixture.settings.foreignWrite("shortcut-backend-state", []);
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        // Already-bound shortcuts are left alone.
        assert.deepEqual(
            fixture.events.filter((event) => event.startsWith("add:") || event.startsWith("remove:")),
            [`add:${gnomeShortcutKeyForToken("focus-left")}`],
        );
    });

    it("retries a conflict after the foreign grab releases late, with no new settings signal", () => {
        const fixture = makeBinder({
            withConflictRetry: true,
            settings: { "focus-left": ["<Super>z"] },
            held: ["<Super>z"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        // First delayed retry: grab still held, still refused.
        fixture.retryScheduler.flush();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        // The foreign daemon releases its grab afterwards; the
        // next bounded retry binds without any settings write.
        fixture.display.held.delete("<Super>z");
        fixture.retryScheduler.flush();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), true);
        fixture.binder.dispose();
    });

    it("stops conflict retries after the bound, leaving the refusal standing", () => {
        const fixture = makeBinder({
            withConflictRetry: true,
            settings: { "focus-left": ["<Super>z"] },
            held: ["<Super>z"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        for (let attempt = 0; attempt < 6; attempt += 1) {
            fixture.retryScheduler.flush();
        }
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        // Initial pass plus exactly the bounded retries probed
        // the chord; further flushes probe nothing (no polling).
        const probes = fixture.display.probed.filter((chord) => chord === "<Super>z").length;
        assert.equal(probes, 5, "initial pass plus four bounded retries");
        fixture.retryScheduler.flush();
        assert.equal(
            fixture.display.probed.filter((chord) => chord === "<Super>z").length,
            probes,
            "no further probes after the bound",
        );
        fixture.binder.dispose();
    });

    it("cancels a pending conflict retry on dispose (disable)", () => {
        const fixture = makeBinder({
            withConflictRetry: true,
            settings: { "focus-left": ["<Super>z"] },
            held: ["<Super>z"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        const probes = fixture.display.probed.filter((chord) => chord === "<Super>z").length;
        fixture.binder.dispose();
        fixture.display.held.delete("<Super>z");
        fixture.retryScheduler.flush();
        assert.equal(
            fixture.display.probed.filter((chord) => chord === "<Super>z").length,
            probes,
            "disposed binder never re-probes",
        );
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
    });

    it("a newer rebind cancels the pending conflict retry", () => {
        const fixture = makeBinder({
            withConflictRetry: true,
            settings: { "focus-left": ["<Super>z"] },
            held: ["<Super>z"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        const probesAtConflict = fixture.display.probed.filter((chord) => chord === "<Super>z").length;
        // A settings change to an unheld chord supersedes the
        // pending retry: its deferred rebind binds the new chord.
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>w"]);
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        // The cancelled retry never probes the old chord again,
        // even after the old grab releases.
        fixture.display.held.delete("<Super>z");
        fixture.retryScheduler.flush();
        assert.equal(
            fixture.display.probed.filter((chord) => chord === "<Super>z").length,
            probesAtConflict,
            "superseded retry stays cancelled",
        );
        fixture.binder.dispose();
    });

    it("carries another token's pending conflict retry across a partial rebind", () => {
        const fixture = makeBinder({
            withConflictRetry: true,
            settings: { "focus-left": ["<Super>z"], "focus-right": ["<Super>x"] },
            held: ["<Super>z"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        assert.equal(statusOf(fixture, "focus-right"), "bound");
        // A settings change on focus-right only rebinds that one
        // token; it supersedes the pending retry timer but must
        // carry focus-left's still-outstanding conflict into the
        // new chain instead of dropping it.
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-right"), ["<Super>c"]);
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-right"), "bound");
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        // focus-left's foreign grab releases late: the carried
        // retry binds it with no further settings signal.
        fixture.display.held.delete("<Super>z");
        fixture.retryScheduler.flush();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), true);
        fixture.binder.dispose();
    });

    it("refuses the whole action on a probe conflict without registering", () => {
        const fixture = makeBinder({ held: ["<Super>h"] });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-conflict");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
        assert.equal(fixture.events.includes("add:omnitiler-focus-left"), false, "never registers a conflicting chord");
        assert.ok(fixture.events.includes("probe:<Super>h"));
        assert.equal(fixture.display.probed.includes("<Super>Left"), false, "later chords of the action stay unprobed");
        fixture.binder.dispose();
    });

    it("refuses different spellings resolving to the same native key in one registration pass", () => {
        const fixture = makeBinder();
        fixture.display.aliases.set("<Super>0x0a", "<Super>h");
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(statusOf(fixture, "workspace-select-1"), "refused-conflict");
        assert.equal(fixture.wm.actions.has("omnitiler-workspace-select-1"), false);
        assert.equal(fixture.display.grabs.size, 0, "only actual bindings remain registered");
    });

    it("treats a NONE action id after a clear probe as refused-none", () => {
        const fixture = makeBinder({ wmNone: ["focus-down"] });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-down"), "refused-none");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-down"), false);
        fixture.binder.dispose();
    });

    it("refuses the protected lock chord and alias spellings at bind time", () => {
        const fixture = makeBinder({
            settings: {
                "focus-left": ["<Super>l"],
                "focus-down": ["<Super><Shift>l"],
                "focus-up": ["<Super>L"],
            },
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-protected");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
        assert.equal(statusOf(fixture, "focus-down"), "bound", "shifted lock chord is not the protected chord");
        assert.equal(statusOf(fixture, "focus-up"), "refused-invalid");
        fixture.binder.dispose();
    });

    it("refuses invalid vectors whole, including one bad chord among good ones", () => {
        const fixture = makeBinder({
            settings: {
                "focus-up": ["<Super>k", "bogus"],
                "focus-right": ["<Super>h"],
            },
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-up"), "refused-invalid");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-up"), false);
        const right = fixture.binder.snapshotReport().entries.find((row) => row.token === "focus-right");
        assert.equal(right?.status, "refused-duplicate");
        if (right?.status === "refused-duplicate") {
            assert.equal(right.firstAction, "focus-left");
        }
        fixture.binder.dispose();
    });

    it("leaves empty and disabled settings unbound without probing", () => {
        const fixture = makeBinder({
            settings: {
                "focus-left": [],
                "focus-down": ["disabled"],
                "focus-up": [""],
            },
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "unbound-empty");
        assert.equal(statusOf(fixture, "focus-down"), "unbound-empty");
        assert.equal(statusOf(fixture, "focus-up"), "unbound-empty");
        assert.equal(fixture.display.probed.includes("<Super>h"), false);
        fixture.binder.dispose();
    });

    it("removes synchronously and rebinds only after the native reload idle", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const base = fixture.events.length;
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>q"]);
        assert.deepEqual(fixture.events.slice(base), ["remove:omnitiler-focus-left"], "removal is synchronous, rebind is deferred");
        fixture.runNativeIdle();
        assert.deepEqual(fixture.events.slice(base), ["remove:omnitiler-focus-left", "probe:<Super>q", "add:omnitiler-focus-left"]);
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>l"]);
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false, "protected write removes the action first");
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-left"), "refused-protected");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
        fixture.binder.dispose();
    });

    it("pauses by unbinding everything and re-reads settings on resume", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const handler = fixture.wm.actions.get("omnitiler-focus-left")?.handler;
        assert.ok(handler !== undefined);
        fixture.binder.setCapturePaused(true);
        assert.equal(fixture.wm.actions.size, 0);
        assert.equal(statusOf(fixture, "focus-left"), "paused");
        handler();
        assert.equal(fixture.submitted.length, 0, "paused presses never submit");
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>q"]);
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false, "writes during pause do not bind");
        fixture.binder.setCapturePaused(false);
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false, "resume waits for the post-native-update idle");
        fixture.runNativeIdle();
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), true, "resume re-reads live settings");
        assert.ok(fixture.display.probed.includes("<Super>q"));
        fixture.binder.dispose();
    });

    it("refreshes one action and ignores unknown tokens", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        assert.equal(fixture.binder.refreshAction("no-such-action"), null);
        const status = fixture.binder.refreshAction("focus-left");
        assert.equal(status?.status, "bound", "last recorded status until the scheduled rebind lands");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false, "refresh unbinds synchronously");
        fixture.runNativeIdle();
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), true);
        fixture.binder.dispose();
    });

    it("disconnects handlers and unbinds everything on dispose", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const handler = fixture.wm.actions.get("omnitiler-focus-left")?.handler;
        assert.ok(handler !== undefined);
        fixture.binder.dispose();
        assert.equal(fixture.settings.disconnected.length, 72);
        assert.equal(fixture.wm.actions.size, 0);
        handler();
        assert.equal(fixture.submitted.length, 0, "disposed presses never submit");
        assert.equal(fixture.binder.isDisposed, true);
    });
});

describe("delayed rebind after native removal", () => {
    it("never probes against its own stale native entry", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const base = fixture.events.length;
        // Same-value rewrite: an immediate probe would falsely
        // conflict with the stale native entry for these chords.
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>h", "<Super>Left"]);
        assert.deepEqual(fixture.events.slice(base), ["remove:omnitiler-focus-left"], "no probe before the native reload");
        fixture.runNativeIdle();
        assert.deepEqual(fixture.events.slice(base), [
            "remove:omnitiler-focus-left",
            "probe:<Super>h",
            "probe:<Super>Left",
            "add:omnitiler-focus-left",
        ]);
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        fixture.binder.dispose();
    });

    it("coalesces rapid writes to one rebind of the final values", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        const base = fixture.events.length;
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>q"]);
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>w"]);
        fixture.runNativeIdle();
        const window = fixture.events.slice(base);
        assert.equal(window.filter((event) => event === "add:omnitiler-focus-left").length, 1);
        assert.equal(window.includes("probe:<Super>q"), false, "superseded values never probe");
        assert.equal(window.includes("probe:<Super>w"), true);
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        fixture.binder.dispose();
    });

    it("cancels a pending resume when pause lands again in the same burst", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.binder.setCapturePaused(true);
        fixture.binder.setCapturePaused(false);
        fixture.binder.setCapturePaused(true);
        fixture.runNativeIdle();
        assert.equal(fixture.wm.actions.size, 0, "stale scheduled bind never lands");
        assert.equal(statusOf(fixture, "focus-left"), "paused");
        fixture.binder.setCapturePaused(false);
        fixture.runNativeIdle();
        const primaries = GNOME_SHORTCUT_CATALOG.filter((entry) => !entry.advanced).length;
        assert.equal(fixture.wm.actions.size, primaries);
        fixture.binder.dispose();
    });

    it("cancels pending rebinds on dispose", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.settings.foreignWrite(gnomeShortcutKeyForToken("focus-left"), ["<Super>q"]);
        const base = fixture.events.length;
        fixture.binder.dispose();
        fixture.runNativeIdle();
        assert.equal(fixture.events.slice(base).some((event) => event.startsWith("add:")), false);
        assert.equal(fixture.wm.actions.size, 0);
    });
});

describe("probe release failure and duplicate recovery", () => {
    it("binds a later normalized duplicate when the first add returns NONE", () => {
        const fixture = makeBinder({
            settings: { "focus-right": ["<Super>h"] },
            wmNone: ["focus-left"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-none");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
        assert.equal(statusOf(fixture, "focus-right"), "bound");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-right"), true);
        fixture.binder.dispose();
    });

    it("binds a later normalized duplicate when the first add throws", () => {
        const fixture = makeBinder({
            settings: { "focus-right": ["<Super>h"] },
            wmThrows: ["focus-left"],
        });
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-none");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), false);
        assert.equal(statusOf(fixture, "focus-right"), "bound");
        assert.equal(fixture.wm.actions.has("omnitiler-focus-right"), true);
        fixture.binder.dispose();
    });

    it("binds a later alias when the aliased winner's add returns NONE", () => {
        const fixture = makeBinder({ wmNone: ["focus-left"] });
        fixture.display.aliases.set("<Super>0x0a", "<Super>h");
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-none");
        assert.equal(statusOf(fixture, "workspace-select-1"), "bound");
        assert.equal(fixture.wm.actions.has("omnitiler-workspace-select-1"), true);
        fixture.binder.dispose();
    });

    it("releases earlier successful probes even if refusal reporting throws", () => {
        const fixture = makeBinder({
            settings: { "focus-right": ["<Super>h"] },
            onRefused: (status) => {
                if (status.token === "focus-right") {
                    throw new Error("logging failed");
                }
            },
        });
        assert.throws(() => fixture.binder.bindAll(), /logging failed/);
        assert.equal(fixture.wm.actions.has("omnitiler-focus-left"), true);
        assert.equal(fixture.display.grabs.size, 0);
        fixture.binder.dispose();
    });

    it("recovers a throwing ungrab within the bounded immediate cleanup", () => {
        const fixture = makeBinder();
        fixture.display.throwOnUngrabFor("<Super>h", 1);
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(fixture.display.grabs.size, 0);
        assert.deepEqual(fixture.ungrabFailed, []);
        const repeated = fixture.display.ungrabAttempts.filter(
            (id, index, attempts) => attempts.indexOf(id) !== index,
        );
        assert.equal(repeated.length, 1, "exactly one probe needed a second release attempt");
        assert.equal(
            fixture.display.ungrabAttempts.length,
            fixture.display.probed.length + 1,
        );
        fixture.binder.dispose();
    });

    it("retains a throwing ungrab id, blocks its chord, and recovers on pause and resume", () => {
        const fixture = makeBinder({
            settings: { "focus-right": ["<Super>h"] },
            wmNone: ["focus-left"],
        });
        fixture.display.throwOnUngrabFor("<Super>h", 3);
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "refused-none");
        assert.equal(statusOf(fixture, "focus-right"), "refused-conflict");
        assert.equal(
            fixture.display.probed.filter((chord) => chord === "<Super>h").length,
            1,
            "the blocked duplicate never probes",
        );
        const probeId = probeIdFor(fixture, "<Super>h");
        assert.equal(fixture.display.grabs.size, 1);
        assert.deepEqual(fixture.ungrabFailed, [{ actionId: probeId, accelerator: "<Super>h" }]);
        assert.equal(ungrabAttemptsFor(fixture, probeId), 3);

        fixture.binder.setCapturePaused(true);
        assert.equal(fixture.display.grabs.size, 0, "pause retries the retained id");
        assert.equal(ungrabAttemptsFor(fixture, probeId), 4);
        assert.equal(fixture.ungrabFailed.length, 1, "warned once only");

        fixture.binder.setCapturePaused(false);
        fixture.runNativeIdle();
        assert.equal(statusOf(fixture, "focus-right"), "bound", "recovered chord binds on resume");
        assert.equal(ungrabAttemptsFor(fixture, probeId), 4, "resolved ids are never retried");
        fixture.binder.dispose();
    });

    it("clears unknown probe releases on dispose after bounded retry and one warning; the next binder starts clean", () => {
        const fixture = makeBinder();
        fixture.display.throwOnUngrabAlways("<Super>h");
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        const probeId = probeIdFor(fixture, "<Super>h");
        assert.deepEqual(fixture.ungrabFailed, [{ actionId: probeId, accelerator: "<Super>h" }]);
        assert.equal(ungrabAttemptsFor(fixture, probeId), 3, "bounded retries in the bind-pass release");

        fixture.binder.dispose();
        assert.equal(fixture.wm.actions.size, 0);
        assert.equal(fixture.display.grabs.size, 1, "a permanent unknown is not claimed released");
        assert.equal(fixture.ungrabFailed.length, 1, "dispose retry warns no second time for the same id");
        assert.equal(ungrabAttemptsFor(fixture, probeId), 6, "dispose runs one final bounded retry pass");

        // The disposed binder must not leak its retained id into
        // the next binder on the same display (GN5: zero state
        // surviving disable): no retry of the old id, no second
        // warning, and once the native grab itself is gone the
        // chord binds again instead of refusing from a stale
        // registry entry.
        fixture.display.clearUngrabThrows();
        const secondFailed: Array<{ readonly actionId: number; readonly accelerator: string }> = [];
        const second = new GnomeShortcutBinder({
            wm: fixture.wm,
            settings: fixture.settings,
            display: fixture.display,
            constants: CONSTANTS,
            submitCommand: () => true,
            onUngrabFailed: (actionId, accelerator) => {
                secondFailed.push({ actionId, accelerator });
            },
        });
        second.setCapturePaused(true);
        assert.equal(ungrabAttemptsFor(fixture, probeId), 6, "the next binder never retries the disposed binder's id");
        assert.deepEqual(secondFailed, []);
        assert.equal(fixture.display.grabs.size, 1, "the leaked native grab is left untouched and unclaimed");
        fixture.display.grabs.delete(probeId);
        fixture.display.applyNativeReload();
        second.setCapturePaused(false);
        assert.equal(
            second.snapshotReport().entries.find((entry) => entry.token === "focus-left")?.status,
            "bound",
            "no stale registry entry refuses the fresh claim",
        );
        second.dispose();
    });

    it("treats Mutter false (grab already absent) as resolved, with no warning or retry", () => {
        const fixture = makeBinder();
        fixture.wm.onAdd = (name) => {
            if (name !== "omnitiler-focus-left") {
                return;
            }
            const entry = [...fixture.display.grabs.entries()].find(([, chord]) => chord === "<Super>h");
            if (entry !== undefined) {
                fixture.display.grabs.delete(entry[0]);
            }
        };
        fixture.binder.bindAll();
        assert.equal(statusOf(fixture, "focus-left"), "bound");
        assert.equal(fixture.display.grabs.size, 0);
        assert.deepEqual(fixture.ungrabFailed, []);
        const probeId = fixture.display.ungrabAttempts[0];
        assert.ok(probeId !== undefined);
        fixture.binder.dispose();
        assert.equal(ungrabAttemptsFor(fixture, probeId), 1, "a false resolution is not retried");
    });

    it("warns once via console when no ungrab-failure callback is supplied", () => {
        const fixture = makeBinder({ omitUngrabFailedCallback: true });
        const lines: string[] = [];
        const originalWarn = console.warn;
        console.warn = (...args: unknown[]): void => {
            lines.push(args.map(String).join(" "));
        };
        try {
            fixture.display.throwOnUngrabAlways("<Super>h");
            fixture.binder.bindAll();
            assert.equal(lines.length, 1);
            assert.match(lines[0] ?? "", /event=shortcut-probe-release-unknown idx=\d+/);
            assert.equal((lines[0] ?? "").includes("<Super>h"), false, "default warning must not log the chord");
            fixture.binder.setCapturePaused(true);
            assert.equal(lines.length, 1, "pause retry does not warn again");
            fixture.display.clearUngrabThrows();
            fixture.binder.dispose();
        } finally {
            console.warn = originalWarn;
        }
        assert.equal(fixture.display.grabs.size, 0);
    });
});

describe("GnomeShortcutBinder execution", () => {
    it("stamps each press with the callback-entry foreground identity", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.pressStamp = { focusId: "42", known: true, epoch: 3 };
        fixture.wm.press("focus-left");
        fixture.pressStamp = { focusId: "43", known: true, epoch: 4 };
        fixture.wm.press("focus-right");
        fixture.pressStamp = null;
        fixture.wm.press("focus-left");
        assert.deepEqual(fixture.submittedStamps, [
            { focusId: "42", known: true, epoch: 3 },
            { focusId: "43", known: true, epoch: 4 },
            null,
        ]);
        fixture.binder.dispose();
    });

    it("submits the implicit current-focus conversion for directional actions", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.wm.press("focus-left");
        assert.deepEqual(fixture.submitted, [
            { token: "focus-left", command: { op: "focus-directional", win: { currentFocus: true }, direction: "left" } },
        ]);
        fixture.binder.dispose();
    });

    it("counts resize presses per direction/mode and resets on signature change", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.resizeSignature = "sig-a";
        fixture.wm.press("resize-grow-right");
        fixture.wm.press("resize-grow-right");
        fixture.wm.press("resize-grow-left");
        fixture.wm.press("resize-shrink-right");
        fixture.resizeSignature = "sig-b";
        fixture.wm.press("resize-grow-right");
        const presses = fixture.submitted.map((row) => {
            const command = row.command as unknown as Record<string, unknown>;
            return `${row.token}:${String(command["press"])}`;
        });
        assert.deepEqual(presses, [
            "resize-grow-right:0",
            "resize-grow-right:1",
            "resize-grow-left:0",
            "resize-shrink-right:0",
            "resize-grow-right:0",
        ]);
        fixture.binder.dispose();
    });

    it("submits toggle-float with the typed null rect", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.wm.press("toggle-float");
        assert.deepEqual(fixture.submitted, [
            { token: "toggle-float", command: { op: "toggle-float", win: { currentFocus: true }, rect: null } },
        ]);
        fixture.binder.dispose();
    });

    it("refuses workspace tiling without an environment command and submits explicit and implicit arms", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.wm.press("toggle-workspace-tiling");
        assert.equal(fixture.submitted.length, 0);
        assert.deepEqual(fixture.failed, ["toggle-workspace-tiling"]);
        fixture.tilingCommand = { op: "toggle-workspace-tiling", out: "HDMI-A-1", ws: "workspace" };
        fixture.wm.press("toggle-workspace-tiling");
        assert.deepEqual(fixture.submitted, [
            { token: "toggle-workspace-tiling", command: { op: "toggle-workspace-tiling", out: "HDMI-A-1", ws: "workspace" } },
        ]);
        fixture.tilingCommand = { op: "toggle-workspace-tiling" };
        fixture.wm.press("toggle-workspace-tiling");
        assert.deepEqual(fixture.submitted[1], {
            token: "toggle-workspace-tiling",
            command: { op: "toggle-workspace-tiling" },
        });
        fixture.binder.dispose();
    });

    it("submits numbered workspace select and send with implicit subjects", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.wm.press("workspace-select-2");
        fixture.wm.press("workspace-send-2");
        fixture.wm.press("workspace-send-next");
        assert.deepEqual(fixture.submitted[0]?.command, { op: "select-numbered", out: null, index: 2 });
        assert.deepEqual(fixture.submitted[1]?.command, {
            op: "send-numbered",
            win: { currentFocus: true },
            source: { implicit: "home-then-action" },
            index: 2,
            follow: true,
        });
        assert.deepEqual(fixture.submitted[2]?.command, {
            op: "send-relative",
            win: { currentFocus: true },
            source: { implicit: "home-then-action" },
            delta: 1,
            follow: true,
        });
        fixture.binder.dispose();
    });

    it("reports refused and throwing submissions through onFailed only", () => {
        const fixture = makeBinder();
        fixture.binder.bindAll();
        fixture.submitOk = false;
        fixture.wm.press("focus-left");
        fixture.submitOk = true;
        fixture.submitThrows = true;
        fixture.wm.press("focus-left");
        assert.deepEqual(fixture.failed, ["focus-left", "focus-left"]);
        assert.equal(fixture.submitted.length, 0);
        fixture.binder.dispose();
    });
});
