// Real shortcut-wiring schedulers (createShortcutBinder's GLib idle
// and timeout ports) against the fake GLib glue queue. Ownership
// rule under test: a cancel handle may only remove the source it
// scheduled, and only while that source is still pending. Once a
// source has fired, its id may be recycled for an unrelated source;
// a stale (or repeated) cancel must not remove the new source.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { __flushGlue, __pendingGlue, __setTimeoutFailure } from "./gjs/GLib";
import { gjsFake } from "./gjs/state";
import { __resetMain } from "./gjs/main";
import { createShortcutBinder } from "../src/shortcut-wiring";
import { createState, type RuntimeState } from "../src/runtime-state";
import {
    GNOME_SHORTCUT_CATALOG,
    gnomeShortcutKeyForToken,
    type GnomeShortcutBinder,
} from "../src/shortcuts";
import { FakeDisplay, FakeManager } from "./support/shell-fakes";
import { cleanGlobal, installFakeGlobal, shortcutSettings } from "./support/shell-harness";

// The binder's cancel handles are its only retained references to
// the wiring ports' cancel closures; capturing one here models a
// holder that retained the handle across firing (the wiring port
// contract is that the returned function cancels its own pending
// callback, never a later source).
type BinderInternals = {
    scheduledCancel: (() => void) | null;
    conflictRetryCancel: (() => void) | null;
};

function binderInternals(binder: GnomeShortcutBinder): BinderInternals {
    return binder as unknown as BinderInternals;
}

interface WiringFixture {
    readonly binder: GnomeShortcutBinder;
    readonly display: FakeDisplay;
    readonly cleanup: () => void;
}

function makeWiringBinder(overrides: Record<string, string[]> = {}): WiringFixture {
    gjsFake.reset();
    __resetMain();
    __setTimeoutFailure(false);
    const manager = new FakeManager(2);
    const display = new FakeDisplay(manager, [], null);
    const scope = installFakeGlobal(display, manager);
    const state: RuntimeState = createState();
    state.extensionSettings = shortcutSettings(overrides);
    const binder = createShortcutBinder(state);
    assert.ok(binder !== null, "expected the real wiring to construct a binder");
    return {
        binder,
        display,
        cleanup: () => {
            binder.dispose();
            cleanGlobal(scope);
            __setTimeoutFailure(false);
        },
    };
}

function statusOf(binder: GnomeShortcutBinder, token: string): string {
    const entry = binder.snapshotReport().entries.find((row) => row.token === token);
    assert.ok(entry !== undefined, `missing status for ${token}`);
    return entry.status;
}

// Every token except the target reads an empty strv (unbound-empty,
// never probed), so display probe recordings belong to the target.
function singleTokenOverrides(target: string): Record<string, string[]> {
    const overrides: Record<string, string[]> = {};
    for (const entry of GNOME_SHORTCUT_CATALOG) {
        if (entry.token !== target) {
            overrides[entry.token] = [];
        }
    }
    return overrides;
}

describe("GNOME shortcut wiring schedulers", () => {
    it("stale idle cancel after firing does not remove a recycled source", () => {
        const { binder, cleanup } = makeWiringBinder();
        try {
            // Real binder lane: unpause schedules the deferred rebind
            // through the wiring idle port.
            binder.setCapturePaused(false);
            assert.equal(__pendingGlue(), 1, "one idle rebind source queued");
            const firedId = gjsFake.glueQueue[0]?.id;
            assert.ok(firedId !== undefined);
            const staleCancel = binderInternals(binder).scheduledCancel;
            assert.ok(staleCancel !== null, "binder retains the idle cancel");

            __flushGlue();
            assert.equal(statusOf(binder, "toggle-fullscreen"), "bound");
            assert.equal(__pendingGlue(), 0, "fired idle source is gone");

            // Deterministic ID reuse: the next GLib source reuses the
            // fired source's numeric id, as a recycling main context
            // would. A rebind scheduled now owns that id.
            gjsFake.glueCounter = firedId - 1;
            binder.refreshAction("toggle-fullscreen");
            assert.equal(gjsFake.glueQueue.length, 1, "rebind idle queued");
            assert.equal(gjsFake.glueQueue[0]?.id, firedId, "new source recycled the fired id");
            assert.equal(gjsFake.glueQueue[0]?.kind, "idle");

            // The fired source's retained cancel (invoked twice: a
            // stale cancel and a double-remove) must not cancel the
            // unrelated pending source that now owns the id.
            staleCancel();
            staleCancel();
            assert.equal(gjsFake.glueQueue.length, 1, "stale cancel must not remove the recycled source");

            __flushGlue();
            assert.equal(statusOf(binder, "toggle-fullscreen"), "bound", "deferred rebind still ran");
            assert.equal(
                gjsFake.wmBindings.has(gnomeShortcutKeyForToken("toggle-fullscreen")),
                true,
                "rebound action registered",
            );
        } finally {
            cleanup();
        }
    });

    it("stale conflict-retry cancel after firing does not remove a recycled source", () => {
        const target = "toggle-fullscreen";
        const { binder, display, cleanup } = makeWiringBinder(singleTokenOverrides(target));
        try {
            binder.setCapturePaused(false);
            __flushGlue();
            assert.equal(statusOf(binder, target), "bound");
            const probedChords = [...display.acceleratorChords];
            assert.ok(probedChords.length >= 1, "target chord was probed on the successful bind");
            for (const chord of probedChords) {
                display.acceleratorConflicts.add(chord);
            }

            // Rebind now refuses-conflict, arming the wiring timeout port.
            binder.refreshAction(target);
            __flushGlue();
            assert.equal(statusOf(binder, target), "refused-conflict");
            const timeouts = gjsFake.glueQueue.filter((entry) => entry.kind === "timeout");
            assert.equal(timeouts.length, 1, "one conflict-retry timeout queued");
            const firedId = timeouts[0]?.id;
            assert.ok(firedId !== undefined);
            const staleCancel = binderInternals(binder).conflictRetryCancel;
            assert.ok(staleCancel !== null, "binder retains the retry cancel");

            // Clear the conflict so the retry finishes bound and
            // reschedules nothing: its source is released only when
            // dispatch completes, so reuse the id only after that.
            display.acceleratorConflicts.clear();
            __flushGlue();
            assert.equal(statusOf(binder, target), "bound", "retry rebound once the conflict cleared");
            assert.equal(__pendingGlue(), 0, "retry source released, nothing rescheduled");

            gjsFake.glueCounter = firedId - 1;
            binder.refreshAction(target);
            assert.equal(gjsFake.glueQueue.length, 1, "unrelated idle rebind queued");
            assert.equal(gjsFake.glueQueue[0]?.id, firedId, "new source recycled the released id");
            assert.equal(gjsFake.glueQueue[0]?.kind, "idle");

            staleCancel();
            staleCancel();
            assert.equal(gjsFake.glueQueue.length, 1, "stale cancel must not remove the recycled source");

            __flushGlue();
            assert.equal(statusOf(binder, target), "bound", "deferred rebind still ran");
            assert.equal(
                gjsFake.wmBindings.has(gnomeShortcutKeyForToken(target)),
                true,
                "rebound action registered",
            );
        } finally {
            cleanup();
        }
    });

    it("pending idle cancel still removes its source and is idempotent", () => {
        const { binder, cleanup } = makeWiringBinder();
        try {
            binder.setCapturePaused(false);
            assert.equal(__pendingGlue(), 1, "idle rebind queued");
            const cancel = binderInternals(binder).scheduledCancel;
            assert.ok(cancel !== null, "binder retains the idle cancel");
            cancel();
            assert.equal(__pendingGlue(), 0, "pending source removed by its own cancel");
            cancel();
            assert.equal(__pendingGlue(), 0, "repeated cancel is a no-op");
            __flushGlue();
            assert.equal(statusOf(binder, "toggle-fullscreen"), "paused", "cancelled rebind never ran");
        } finally {
            cleanup();
        }
    });

    it("timeout_add failure fallback stays bounded instead of spinning", () => {
        const target = "toggle-fullscreen";
        const { binder, display, cleanup } = makeWiringBinder(singleTokenOverrides(target));
        try {
            binder.setCapturePaused(false);
            __flushGlue();
            assert.equal(statusOf(binder, target), "bound");
            for (const chord of display.acceleratorChords) {
                display.acceleratorConflicts.add(chord);
            }

            // timeout_add throws: the wiring port runs the retry
            // callback synchronously. The binder's bounded attempts
            // (initial pass plus at most four retries) must terminate
            // the chain rather than recurse/spin forever.
            __setTimeoutFailure(true);
            const probesBefore = display.acceleratorChords.length;
            binder.refreshAction(target);
            __flushGlue();
            assert.equal(statusOf(binder, target), "refused-conflict");
            const fallbackProbes = display.acceleratorChords.length - probesBefore;
            assert.ok(fallbackProbes >= 1, "conflict was probed");
            assert.ok(fallbackProbes <= 5, `fallback chain terminated after ${fallbackProbes} probes (bounded)`);
            assert.equal(
                gjsFake.glueQueue.some((entry) => entry.kind === "timeout"),
                false,
                "no timeout source left queued by the failed arm",
            );
        } finally {
            cleanup();
        }
    });
});
