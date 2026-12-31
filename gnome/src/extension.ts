// GNOME Shell extension entry (GNOME 48-51, Wayland only):
// enable/disable lifecycle, the observe -> capture -> apply loop over
// the shared v4 client, DisplayConfig output identity, native drag /
// focus-follows-cursor ingress, broker-gated shortcut binding, and
// fail-open teardown. No layout policy lives here: the broker/core
// owns every decision; this module only moves native facts up and
// core targets down, and every failure path hides nothing and closes
// nothing (windows stay visible and usable when disabled). Recovery
// is owned here (event-driven bindAndPump); the client stays
// primitive-only.

import Gio from "gi://Gio";
import GLib from "gi://GLib";
import Meta from "gi://Meta";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import { Extension } from "resource:///org/gnome/shell/extensions/extension.js";
import { GnomeWorldClient } from "./world-client";
import { createGioDbusTransport } from "./dbus-client";
import { GnomeTopBarPager, type PagerWorkspaceSelectionEntry } from "./pager";
import { GnomePagerStrip } from "./pager-strip";
import type { AppMenuHostState } from "./app-menu";
import { GnomePresentationAdapter } from "./presentation";
import { compatIsWaylandCompositor } from "./compat";
import { normalizeScopeClassList, readBakedScopeClass } from "./observe";
import { createOmnitilerLogger } from "./log";
import { createStateActivation } from "./activation";
import {
    MUTTER_SCHEMA,
    OWNED_DEV_ENV_KEY,
    PER_DISPLAY_WORKSPACES_KEY,
    armOwnedVisibility,
    cancelShowSettleWait,
    clearRetained,
    createState,
    disconnectDebugLoggingGate,
    extensionBoolTriIn,
    gnomeCapabilities,
    gnomeIdentity,
    gnomeOwnedCapabilities,
    ownedDevSwitchRequested,
    ownedModeSource,
    readExtensionBool,
    readWorkspaceGates,
    resolveOwnedMode,
    refreshStateAppearance,
    updateFullscreenSuspension,
    writeWorkspaceDefaultTiled,
    wireDebugLoggingGate,
    type RuntimeState,
} from "./runtime-state";
import { boundLogicalWorkspaceId, isProvedStaticSecondaryRow } from "./workspace-bindings";
import {
    buildLiveIndex,
    cancelCaptureWake,
    clearHotplugGate,
    fenceLocalAuthority,
    readGnomeAppMenuState,
    requestBind,
    setCapturePausedLane,
    submitMenuToggleWorkspaceTiling,
    submitPagerWorkspaceSelection,
    unwireWindow,
} from "./capture-loop";
import { createPresentationPort, liveStaticProof, pagerStripHost } from "./shell-host";
import { createInputTracker, unsubscribeCursorTracking } from "./grab-input";
import { createShortcutBinder } from "./shortcut-wiring";
import { fetchDisplayConfig } from "./display-config";
import { watchPrepareForSleep } from "./logind";
import { cancelLedgerDrain, wireSignals } from "./signal-wiring";
import { createStateVisibility } from "./visibility";
import { createGnomeIntentGate, createGnomeIntentStore } from "./world-intent";
import type { WorldIntentStore } from "../../ts/world-client/src/index";
import { INTERFACE_ACCENT_KEY, INTERFACE_ACCENT_SCHEMA } from "./appearance";

export default class OmnitilerExtension extends Extension {
    private _state: RuntimeState | null = null;

    enable(): void {
        if (this._state !== null) {
            const prior = this._state;
            this._state = null;
            this.teardown(prior);
        }
        // Fresh state per enable: callbacks from a previous enable
        // close over the old state object, see it disposed, and can
        // never revive it.
        const state = createState();
        this._state = state;
        try {
            state.debugSettings = this.getSettings();
        } catch (error) {
            void error;
            state.debugSettings = null;
        }
        // Shell calls no disable() after a throwing enable(), so
        // everything from the debug gate onward runs under one
        // abort guard: a failure tears the enable down and
        // rethrows the original instead of stranding partial
        // ownership in _state. Refusal returns keep their own
        // cleanup and return through the guard untouched.
        try {
            wireDebugLoggingGate(state);
            state.log = createOmnitilerLogger({
                debugLogging: (): boolean => state.debugLoggingEnabled === true,
            });
            // Visibility ledger for this enable, constructed before
            // every early return below so the section 7 enable sweep
            // (counts a previous enable may have leaked) runs first.
            // Native mode never arms it: sweep and hide stay inert.
            state.visibility = createStateVisibility(state);
            // Owned-mode resolution before the sweep (section 7):
            // the probe verdict is recorded and, in owned mode, the
            // ledger arms here - before the enable sweep and
            // independent of whether settings are readable below.
            // Requested: user key OR developer switch (env var the
            // private-devkit launcher sets and strips everywhere
            // else); an unreadable key reads off for its source.
            let devSwitch = false;
            try {
                devSwitch = ownedDevSwitchRequested(GLib.getenv(OWNED_DEV_ENV_KEY));
            } catch (error) {
                void error;
            }
            state.ownedDevSwitch = devSwitch;
            const keySource = ownedModeSource(
                extensionBoolTriIn(state.debugSettings, PER_DISPLAY_WORKSPACES_KEY),
                devSwitch,
            );
            state.ownedMode = resolveOwnedMode(keySource !== null, state.visibility.available);
            armOwnedVisibility(state);
            if (state.ownedMode === true) {
                state.activation = createStateActivation(state);
            }
            if (state.ownedMode) {
                state.log.info(`event=owned-mode-on source=${keySource}`);
            } else if (keySource !== null) {
                const detail = `source=${keySource} reason=visibility-unavailable needs=GNOME-50+ fallback=native`;
                if (devSwitch) {
                    state.log.warn(`event=owned-mode-refused ${detail}`);
                } else {
                    state.log.info(`event=owned-mode-unavailable ${detail}`);
                }
            }
            try {
                state.visibility.releaseAllAndSweep("enable");
            } catch (error) {
                void error;
            }
            // Meta 51 leaves is_wayland_compositor explicitly undefined at
            // runtime; missing means the supported Wayland-only branch.
            const wayland = compatIsWaylandCompositor(Meta);
            if (!wayland) {
                state.log.warn("event=wayland-required-enable-refused");
                disconnectDebugLoggingGate(state);
                state.disposed = true;
                this._state = null;
                return;
            }
            try {
                state.mutterSettings = new Gio.Settings({ schema_id: MUTTER_SCHEMA });
            } catch (error) {
                void error;
                state.mutterSettings = null;
            }
            // M1: unreadable workspace gates withhold authority - refuse
            // to enable (connecting nothing) rather than declaring a
            // guessed static/dynamic or primary-only capability.
            const gates = readWorkspaceGates(state);
            if (gates === null) {
                state.log.warn("event=workspace-settings-unreadable-enable-refused");
                disconnectDebugLoggingGate(state);
                state.disposed = true;
                this._state = null;
                return;
            }
            const baked = readBakedScopeClass() ?? "";
            const normalized = normalizeScopeClassList(baked);
            if (normalized === null) {
                state.log.warn("event=scope-malformed-start-refused");
                disconnectDebugLoggingGate(state);
                state.disposed = true;
                this._state = null;
                return;
            }
            state.scope = normalized;
            // Bundled symbolic icon for the pager button; absent dir
            // keeps the pager's themed symbolic fallback.
            let pagerIconPath: string | undefined;
            try {
                const dirPath = this.dir.get_path();
                if (typeof dirPath === "string" && dirPath.length > 0) {
                    pagerIconPath = `${dirPath}/icons/omnitiler-symbolic.svg`;
                }
            } catch (error) {
                void error;
            }
            // The extension's own settings object serves shortcut strvs
            // and the focus-follows-cursor gate; no foreign settings
            // object is ever written or read for shortcuts.
            state.extensionSettings = state.debugSettings;
            // Read-only system accent gate for theme surfaces: the
            // interface schema is probed for its symbolic token and
            // never written. Absent/unreadable means configured
            // colours win (conservative fallback). Construction is
            // blocking-safe only after proof: GLib aborts (g_error)
            // on an unprobed/missing schema, and key reads on a
            // missing key emit uncapturable criticals, so settings
            // are built solely from a schema object that Settings-
            // SchemaSource lookup returned AND that proves it holds
            // the accent key. No lookup, no has_key, or either
            // throwing means no construction at all.
            try {
                const source = Gio.SettingsSchemaSource?.get_default?.() ?? null;
                const schema = source !== null && typeof source.lookup === "function"
                    ? source.lookup(INTERFACE_ACCENT_SCHEMA, true)
                    : null;
                if (schema !== null
                    && typeof schema.has_key === "function"
                    && schema.has_key(INTERFACE_ACCENT_KEY)) {
                    state.interfaceSettings = new Gio.Settings({ settings_schema: schema });
                }
            } catch (error) {
                void error;
                state.interfaceSettings = null;
            }
            // Seed the resolved host-local appearance before the
            // pager/adapter exist so the first paint uses the stored
            // values, not the defaults.
            refreshStateAppearance(state);
            // Probe + attach both top-bar pager surfaces BEFORE the
            // client is constructed: the declared nonOverlayPager
            // capability is the either-surface mount verdict for the
            // whole enable (see completeEnable). Both surfaces share
            // the one stamp proof (the accepted-reply binding
            // snapshot) and the one submit sink (the bounded inline
            // FIFO); neither resolves a press any other way.
            const pagerWorkspaceBound = (out: string, wsId: string): boolean => {
                try {
                    if (state.disposed || state.workspaceBindingsGeneration !== state.settingsGeneration) {
                        return false;
                    }
                    if (boundLogicalWorkspaceId(state, out, wsId) === wsId) {
                        return true;
                    }
                    // An empty static secondary is born unbound (observe
                    // leaves its native facts empty), so the binding
                    // snapshot proves nothing for it. Its single row is
                    // actionable only on the live output-identity proof:
                    // proved PrimaryOnly, proved primary, proved
                    // non-primary output, exactly one live row there.
                    return isProvedStaticSecondaryRow(state, out, wsId, liveStaticProof(state));
                } catch (error) {
                    void error;
                    return false;
                }
            };
            const pagerOnWorkspaceActivate = (entry: PagerWorkspaceSelectionEntry): boolean =>
                submitPagerWorkspaceSelection(state, entry);
            // Rendered-row generation fence: a broker/settings
            // generation change retires stamps drawn before it,
            // even if the replacement generation rebinds the same
            // logical id on the same output.
            const pagerGeneration = (): number => state.settingsGeneration;
            // One strip host for both pager surfaces: its geometry
            // and proved primary read the held output rows, so the
            // menu adds no capture and no probe of its own.
            const stripHost = pagerStripHost(state);
            const topBarPager = new GnomeTopBarPager({
                logger: state.log,
                workspaceBound: pagerWorkspaceBound,
                onWorkspaceActivate: pagerOnWorkspaceActivate,
                generation: pagerGeneration,
                outputGeometries: stripHost.outputGeometries,
                primaryOutput: stripHost.primaryOutput,
                // Shared app-menu host facts and presses: status,
                // conflict, current and default tiling read live at
                // every render; the toggle press re-enters the
                // shortcut toggle path and the default radios write
                // the existing workspace-default-tiled key, whose
                // changed signal drives the next capture dispatch.
                menuState: (): AppMenuHostState => readGnomeAppMenuState(state),
                onToggleCurrentWorkspace: (): boolean => submitMenuToggleWorkspaceTiling(state),
                onSetDefaultTiled: (tiled: boolean): boolean => writeWorkspaceDefaultTiled(state, tiled),
                ...(pagerIconPath !== undefined ? { iconPath: pagerIconPath } : {}),
            });
            // Binder/capture lanes refresh the menu in place after
            // their transitions (pause lease, completed bind pass);
            // installed before attach so the skeleton render and
            // every later rebuild share one entry point.
            state.menuRefresh = (): void => {
                try {
                    topBarPager.refreshMenu();
                } catch (error) {
                    void error;
                }
            };
            // Own-settings visibility preferences (schema defaults
            // true): an unreadable read keeps the shipped default
            // rather than hiding the strip on a settings hiccup.
            const readPagerPreference = (key: string): boolean =>
                extensionBoolTriIn(state.extensionSettings, key) ?? true;
            const pagerStrip = new GnomePagerStrip({
                logger: state.log,
                enabled: readPagerPreference("top-bar-pager"),
                replaceActivities: readPagerPreference("replace-activities-button"),
                workspaceBound: pagerWorkspaceBound,
                onWorkspaceActivate: pagerOnWorkspaceActivate,
                generation: pagerGeneration,
                outputGeometries: stripHost.outputGeometries,
                primaryOutput: stripHost.primaryOutput,
                iconAppForWindow: stripHost.iconAppForWindow,
                onTrackedWindowsChanged: stripHost.onTrackedWindowsChanged,
            });
            // Live visibility lane, installed before attach: the
            // changed-signal handlers (and the read-after-wiring
            // re-read below) re-read both keys from the same settings
            // object and apply synchronously. Host-local only: the
            // app menu surface is never touched here.
            state.pagerVisibilityRefresh = (): void => {
                try {
                    pagerStrip.setVisibility(
                        readPagerPreference("top-bar-pager"),
                        readPagerPreference("replace-activities-button"),
                    );
                } catch (error) {
                    void error;
                }
            };
            state.stripTeardown = (): void => {
                try {
                    pagerStrip.dispose();
                } catch (error) {
                    void error;
                }
            };
            // Independent attach attempts: either surface may fail
            // without taking the other down, and both are disposed
            // on every teardown path below.
            try {
                topBarPager.attach();
            } catch (error) {
                void error;
            }
            let stripReady = false;
            try {
                pagerStrip.attach();
                stripReady = pagerStrip.ready;
            } catch (error) {
                void error;
                stripReady = false;
            }
            this.completeEnable(state, gates, stripReady, topBarPager, pagerStrip);
        } catch (error) {
            const failed = this._state;
            this._state = null;
            if (failed !== null) {
                try {
                    this.teardown(failed);
                } catch (teardownError) {
                    void teardownError;
                }
            }
            throw error;
        }
    }

    // Everything past pager attach: presentation, binder,
    // client, tracker, signal wiring, liveness, the display
    // fetch and the initial bind. Runs inside enable()'s abort
    // guard above, so any failure here tears the whole enable
    // down synchronously and rethrows the original failure.
    private completeEnable(
        state: RuntimeState,
        gates: readonly [primaryOnly: boolean, dynamic: boolean],
        stripReady: boolean,
        topBarPager: GnomeTopBarPager,
        pagerStrip: GnomePagerStrip,
    ): void {
        // nonOverlayPager rides either successfully mounted
        // OS-chrome surface: the strip or the menu button alone
        // suffices, because core only needs one non-overlay
        // surface that can keep a covered output's ring
        // addressable. Readiness is judged once, here, after
        // both attach attempts; the surfaces have no mid-enable
        // attach/detach lane (visibility and mapped edges keep
        // the mount, dispose is teardown), so the verdict is
        // fixed for the enable exactly like the gates beside it.
        let pagerReady = stripReady || topBarPager.ready;
        try {
            state.presentation = new GnomePresentationAdapter(createPresentationPort(state), topBarPager, {
                strip: pagerStrip,
            });
        } catch (error) {
            void error;
            state.presentation = null;
            state.pagerVisibilityRefresh = null;
            state.stripTeardown = null;
            try {
                topBarPager.dispose();
            } catch (disposeError) {
                void disposeError;
            }
            try {
                pagerStrip.dispose();
            } catch (disposeError) {
                void disposeError;
            }
            pagerReady = false;
        }
        if (state.presentation !== null) {
            try {
                state.presentation.restyleAppearance();
            } catch (error) {
                void error;
            }
        }
        state.pagerReady = pagerReady;
        const identity = gnomeIdentity();
        const capabilities = state.ownedMode
            ? gnomeOwnedCapabilities(pagerReady)
            : gnomeCapabilities(gates[0], gates[1], pagerReady);
        state.workspaceGates = gates;
        state.focusFollowsCursor = readExtensionBool(state, "focus-follows-cursor");
        try {
            state.transport = createGioDbusTransport({ gio: Gio, glib: GLib });
        } catch (error) {
            void error;
            state.log.warn("event=planner-client-unavailable");
            state.transport = null;
        }
        // Binder and capture-pause subscription BEFORE the client
        // is constructed: a watcher may deliver synchronously
        // (appearance replay inside construction) before any
        // handshake can start, and both the pause lane and the
        // signal filter must already be live to receive it. The
        // binder starts fail-closed paused; the subscription
        // also installs the transport's exact-owner filter the
        // moment an owner is vouched for, still before any
        // appeared subscriber can send DiscoverWorld.
        state.shortcutBinder = createShortcutBinder(state);
        if (state.transport !== null) {
            try {
                state.unwatchCapturePause = state.transport.watchCapturePause((paused: boolean): void => {
                    if (state.disposed) {
                        return;
                    }
                    state.log.debug(`event=capture-pause state=${paused ? "paused" : "running"}`);
                    setCapturePausedLane(state, paused);
                });
            } catch (error) {
                void error;
                state.unwatchCapturePause = null;
            }
        }
        if (state.transport !== null) {
            const transport = state.transport;
            try {
                state.client = new GnomeWorldClient({
                    transport,
                    identity,
                    capabilities,
                    adapterIdProvider: (): string => {
                        try {
                            return GLib.uuid_string_random();
                        } catch (error) {
                            void error;
                            state.adapterCounter += 1;
                            return `gnome-${state.adapterCounter}`;
                        }
                    },
                    // onBound fires inside handshake(), before settings are
                    // sent; bindAndPump is the single sequencer that
                    // captures and parks only after handshake+settings.
                    onBound: (): void => {
                        state.log.info("event=planner-bound");
                    },
                    onSessionLost: (reason: string): void => {
                        state.log.warn("event=session-lost");
                        // Shared local fence: waits stand down,
                        // retained lanes/commands discard, overlays
                        // hide, owned shortcuts release through the
                        // pause, and lease proof is dropped until
                        // the next owner's bootstrap re-proves it.
                        // The reset reason selects the section 7
                        // visibility release class inside the fence.
                        fenceLocalAuthority(state, reason);
                    },
                    onTransportFailure: (method: string, kind: string): void => {
                        // Hung broker (section 7): a timeout or
                        // transport failure on any request releases
                        // every hidden window and rebinds, through
                        // the existing binder. Armed only, so
                        // native handling of the same failures is
                        // unchanged; superseded or disposed calls
                        // never reach here (client-side guard).
                        if (state.disposed || state.visibilityArmed !== true) {
                            return;
                        }
                        state.log.warn(`event=broker-transport-failure method=${method} kind=${kind}`);
                        try {
                            state.visibility?.releaseAll("broker-transport-failure");
                        } catch (error) {
                            void error;
                        }
                        // Always release, but never queue a rebind
                        // behind a flight already running: a
                        // handshake failure notifies from inside
                        // that flight, and queueing would rerun it
                        // while still unbound, forever. The flight
                        // itself is the bounded retry.
                        if (!state.bindInFlight) {
                            requestBind(state);
                        }
                    },
                    onPlannerAppeared: (): void => {
                        // Owner change invalidates any in-flight/current
                        // settings acceptance; the serialized binder
                        // rebinds under the new generation. Queued
                        // commands and lease proof belong to the old
                        // owner and never carry over.
                        state.commandQueue = [];
                        setCapturePausedLane(state, true);
                        state.settingsGeneration += 1;
                        requestBind(state);
                    },
                });
            } catch (error) {
                void error;
                state.log.warn("event=planner-client-unavailable");
                state.client = null;
            }
        }
        // Intent store + apply gate, constructed in owned mode
        // only. The retry closure is installed unconditionally so
        // a live toggle into owned mode constructs through the
        // same lane.
        {
            const tryConstructIntent = (): boolean => {
                if (state.intentStore !== null && state.intentGate !== null) {
                    return true;
                }
                if (state.transport === null || state.client === null) {
                    return false;
                }
                let created: WorldIntentStore | null = null;
                try {
                    created = createGnomeIntentStore(state);
                    if (created === null) {
                        return false;
                    }
                    const gate = createGnomeIntentGate(state, created);
                    state.intentStore = created;
                    state.intentGate = gate;
                    return true;
                } catch (error) {
                    void error;
                    // A gate construction that threw after the
                    // store was created must not strand it live:
                    // stop the orphan before failing closed.
                    try {
                        created?.stop();
                    } catch (stopError) {
                        void stopError;
                    }
                    state.intentStore = null;
                    state.intentGate = null;
                    return false;
                }
            };
            state.intentRetry = tryConstructIntent;
            if (state.ownedMode && !tryConstructIntent()) {
                // Fail closed until a retry lands on a bind
                // event: binder/capture guards refuse all owned
                // traffic meanwhile. Native mode is untouched.
                state.log.warn("event=intent-store-unavailable owned-fail-closed");
            }
        }
        state.inputTracker = createInputTracker(state);
        updateFullscreenSuspension(state);
        wireSignals(state);
        // Read-after-connect: the appearance handlers are live
        // now, so re-resolve once to close the window between
        // the enable-time seed and wiring; a stored change in
        // that window is picked up here, and any later change
        // arrives through the connected handlers.
        if (refreshStateAppearance(state)) {
            state.presentation?.restyleAppearance();
        }
        // Read-after-connect for pager visibility, same race as
        // appearance above: a change landing between the
        // enable-time seed and wiring is picked up here, and any
        // later change arrives through the connected handlers.
        state.pagerVisibilityRefresh?.();
        // Owned logind PrepareForSleep subscription, live before
        // the initial bind can race a sleep edge. Async system-bus
        // acquisition only; failure is fail-open (no subscription,
        // extension otherwise unchanged). Teardown unsubscribes
        // first, so a sleep crossing a lock disable leaves no
        // adapter state behind and re-enable subscribes afresh.
        try {
            state.unwatchPrepareForSleep = watchPrepareForSleep(state);
        } catch (error) {
            void error;
            state.unwatchPrepareForSleep = null;
        }
        buildLiveIndex(state);
        fetchDisplayConfig(state);
        // Defer the initial bind until the transport vouches for
        // a planner owner: with no owner, onPlannerAppeared is
        // the re-arm and no attempts burn against an absent
        // planner. JS is single-threaded, so an appearance
        // cannot slip between this check and the call; a
        // synchronous replay during construction already landed
        // above and leaves ready true here.
        if (state.transport !== null && state.transport.ready) {
            requestBind(state);
        }
        state.log.info(`event=enabled scope=${state.scope.length === 0 ? "unscoped" : "scoped"} count=${state.scope.length}`);
    }

    private teardown(state: RuntimeState): void {
        state.disposed = true;
        // A pending hidden-window activation must not submit
        // or release after teardown begins: cancel its deferred
        // pick and fallback before the ledger release below.
        try {
            state.activation?.dispose();
        } catch (error) {
            void error;
        }
        cancelLedgerDrain(state);
        // A pending owned phase 2 must not write after the
        // release below: cancel its redraw later first (the
        // disposed/epoch rechecks are the second fence).
        const ownedPhase2Cancel = state.ownedPhase2Cancel;
        state.ownedPhase2Cancel = null;
        try {
            ownedPhase2Cancel?.();
        } catch (error) {
            void error;
        }
        // Section 7 disable row, first: release the visibility
        // ledger and sweep anything still inhibited, then dispose
        // the module so late callbacks (deadline, transport
        // failure, focus) do nothing. The release never throws,
        // so it cannot strand the strip restore below ahead of it.
        try {
            state.visibility?.releaseAllAndSweep("disable");
            state.visibility?.dispose();
        } catch (error) {
            void error;
        }
        try {
            state.intentGate?.dispose();
            state.intentStore?.stop();
        } catch (error) {
            void error;
        }
        state.intentGate = null;
        state.intentStore = null;
        state.intentRetry = null;
        // Strip first: its disposal restores Activities, so no
        // later teardown throw (however guarded the steps below
        // are) can strand it hidden ahead of presentation
        // disposal. Presentation disposal re-calls strip.dispose,
        // which is a no-op by then.
        const stripTeardown = state.stripTeardown;
        state.stripTeardown = null;
        try {
            stripTeardown?.();
        } catch (error) {
            void error;
        }
        state.menuRefresh = null;
        state.pagerVisibilityRefresh = null;
        disconnectDebugLoggingGate(state);
        // Logind first: cancelling a pending acquisition and
        // unsubscribing fences every stale callback before any
        // other teardown step can interleave.
        try {
            state.unwatchPrepareForSleep?.();
        } catch (error) {
            void error;
        }
        state.unwatchPrepareForSleep = null;
        state.sleeping = false;
        state.displayConfigEpoch += 1;
        try {
            state.displayConfigCancellable?.cancel();
        } catch (error) {
            void error;
        }
        state.displayConfigCancellable = null;
        // Every disconnect runs even if one throws; the first
        // thrown value propagates only after the remaining
        // teardown below (window unwiring, binder/client
        // disposal, hints) has run, so none of it is skipped.
        let firstThrown: { readonly value: unknown } | null = null;
        for (const disconnect of [...state.signalIds].reverse()) {
            try {
                disconnect();
            } catch (error) {
                if (firstThrown === null) {
                    firstThrown = { value: error };
                }
            }
        }
        state.signalIds = [];
        for (const win of [...state.windowWiring.keys()]) {
            unwireWindow(state, win);
        }
        cancelCaptureWake(state);
        clearHotplugGate(state);
        cancelShowSettleWait(state);
        try {
            state.shortcutBinder?.dispose();
        } catch (error) {
            void error;
        }
        state.shortcutBinder = null;
        try {
            state.inputTracker?.dispose();
        } catch (error) {
            void error;
        }
        state.inputTracker = null;
        try {
            state.presentation?.dispose();
        } catch (error) {
            void error;
        }
        state.presentation = null;
        unsubscribeCursorTracking(state);
        try {
            state.unwatchCapturePause?.();
        } catch (error) {
            void error;
        }
        state.unwatchCapturePause = null;
        state.grabWindow = null;
        state.grabUnmanaging = false;
        // GN5 lifecycle hint, fired after local fencing (signals,
        // binder, tracker and presentation are down) but before
        // client disposal, which would null the bound generation
        // the hint must name: strict current lock evidence
        // (`isLocked === true` at this disable) suspends for
        // retained resume; anything else (false, unreadable,
        // non-boolean) resets. Sleeping is never a lock proxy:
        // an ordinary unlocked disable during sleep resets, so
        // manual disable cannot retain broker state across it.
        // Fire-and-forget: local authority
        // is already retired above and never waits on the reply;
        // the client snapshots adapter/generation synchronously
        // and sends only while bound.
        let lockState: boolean | null = null;
        try {
            const locked = Main.sessionMode?.isLocked;
            lockState = locked === true ? true : locked === false ? false : null;
        } catch (error) {
            void error;
            lockState = null;
        }
        if (state.client !== null) {
            try {
                void state.client.lifecycleHint(lockState === true ? "suspend-for-lock" : "reset").then(
                    (): void => undefined,
                    (): void => {
                        state.log.debug("event=lifecycle-hint-refused");
                    },
                );
            } catch (error) {
                void error;
            }
        }
        // Positively-unlocked disable asks the broker to restore
        // recorded shortcut preimages (GN2): fire-and-forget only,
        // because Shell disable() is synchronous; the transport
        // directs it at the watcher-pinned owner with NO_AUTO_START
        // and issues no call at all without one. Locked and
        // unknown alike keep bindings untouched: only a proved
        // `isLocked === false` permits the restore, so a throwing
        // or non-boolean lock read fails closed. Requested before
        // client dispose, which disposes the transport underneath.
        const unlocked = lockState === false;
        if (unlocked && state.transport !== null) {
            try {
                void state.transport.restoreShortcutPreimage().then(
                    (): void => undefined,
                    (): void => {
                        state.log.debug("event=shortcut-preimage-restore-refused");
                    },
                );
            } catch (error) {
                void error;
            }
        }
        try {
            state.client?.dispose();
        } catch (error) {
            void error;
        }
        state.client = null;
        clearRetained(state);
        state.liveIndex.clear();
        state.liveSet.clear();
        state.liveRosterIds.clear();
        state.unmanagedIds.clear();
        state.lastEmittedIds = [];
        if (firstThrown !== null) {
            throw firstThrown.value;
        }
        state.log.info("event=disabled");
    }

    disable(): void {
        const state = this._state;
        this._state = null;
        if (state !== null) {
            this.teardown(state);
        }
    }
}
