// GNOME adapter for the shared intent store (owned mode only):
// promise transport -> callback route, GLib one-shot timers, and
// the bound client generation as store fence. Constructed once at
// enable (owned mode), stopped at teardown.

import GLib from "gi://GLib";
import {
    createWorldIntentStore,
    INTENT_STORE_TIMEOUT_MS,
    type WorldIntentStore,
    type WorldIntentStoreTransport,
} from "../../ts/world-client/src/index";
import { scheduleCaptureWake } from "./capture-loop";
import { PLANNER_INTERFACE, PLANNER_OBJECT, PLANNER_SERVICE } from "./dbus-client";
import { constNumber, type RuntimeState } from "./runtime-state";
import { IntentApplyGate } from "./intent-apply-gate";

export function createGnomeIntentStore(state: RuntimeState): WorldIntentStore | null {
    const transport = state.transport;
    if (transport === null) {
        return null;
    }
    const storeTransport: WorldIntentStoreTransport = {
        route: { service: PLANNER_SERVICE, object: PLANNER_OBJECT, iface: PLANNER_INTERFACE },
        call: (_service, _path, _iface, method, payload, callback): void => {
            if (state.disposed) {
                callback(null);
                return;
            }
            try {
                transport.call(method, payload, { timeoutMs: INTENT_STORE_TIMEOUT_MS }).then(
                    (reply: string): void => { callback(reply); },
                    (): void => { callback(null); },
                );
            } catch (error) {
                void error;
                callback(null);
            }
        },
        scheduleOnce: (delayMs: number, callback: () => void): (() => void) => {
            let id: number | null = null;
            try {
                id = GLib.timeout_add(constNumber(GLib.PRIORITY_DEFAULT, 0), delayMs, (): boolean => {
                    id = null;
                    callback();
                    return false;
                });
            } catch (error) {
                void error;
                id = null;
            }
            return (): void => {
                if (id !== null) {
                    try { GLib.source_remove(id); } catch (error) { void error; }
                    id = null;
                }
            };
        },
        log: (message: string): void => {
            try { state.log.info(message); } catch (error) { void error; }
        },
        isStopped: (): boolean => state.disposed === true,
        getGeneration: (): string | null => state.client?.generation ?? null,
        onHydrated: (): void => {
            try { scheduleCaptureWake(state); } catch (error) { void error; }
        },
        isDebugEnabled: (): boolean => state.debugLoggingEnabled === true,
    };
    try {
        return createWorldIntentStore(storeTransport, true);
    } catch (error) {
        void error;
        return null;
    }
}

export function createGnomeIntentGate(state: RuntimeState, store: WorldIntentStore): IntentApplyGate {
    return new IntentApplyGate({
        store,
        generation: (): string | null => state.client?.generation ?? null,
        recapture: (): void => { scheduleCaptureWake(state); },
        // A capture already owed (capturePending with no flight
        // running) drains now; nothing is forced fresh.
        wakeOwed: (): void => {
            if (state.capturePending && !state.captureInFlight && !state.disposed) {
                scheduleCaptureWake(state);
            }
        },
        log: (message: string): void => {
            try { state.log.warn(message); } catch (error) { void error; }
        },
    });
}
