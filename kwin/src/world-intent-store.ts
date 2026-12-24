// KWin adapter over the shared intent store controller
// (ts/world-client/src/intent-store). Keeps the historical KWin
// port shape (`callDbus`) and exported names/types; every member
// is mapped explicitly (no spread) and read live, so hosts backed
// by getters keep their original behaviour.
import {
    createWorldIntentStore as createSharedWorldIntentStore,
    INTENT_MAX_DATA_BYTES,
    INTENT_MAX_RECORDS,
    INTENT_READ_METHOD,
    INTENT_STORE_TIMEOUT_MS,
    INTENT_STORE_VERSION,
    INTENT_WRITE_METHOD,
} from "../../ts/world-client/src/intent-store";
import type {
    WorldIntentRecord,
    WorldIntentStore,
    WorldIntentStoreRoute,
} from "../../ts/world-client/src/intent-store";

export {
    INTENT_MAX_DATA_BYTES,
    INTENT_MAX_RECORDS,
    INTENT_READ_METHOD,
    INTENT_STORE_TIMEOUT_MS,
    INTENT_STORE_VERSION,
    INTENT_WRITE_METHOD,
};
export type { WorldIntentRecord, WorldIntentStore, WorldIntentStoreRoute };

export interface WorldIntentStoreTransport {
    readonly route: WorldIntentStoreRoute;
    readonly callDbus: (
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void;
    readonly scheduleOnce: (delayMs: number, callback: () => void) => () => void;
    readonly log: (message: string) => void;
    readonly isStopped: () => boolean;
    readonly getGeneration: () => string | null;
    // Single kick when a seed round settles (imported or degraded): the entry
    // redispatches once, never a poll or a retry.
    readonly onHydrated: () => void;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    readonly isDebugEnabled?: () => boolean;
}

export function createWorldIntentStore(transport: WorldIntentStoreTransport, enabled: boolean): WorldIntentStore {
    return createSharedWorldIntentStore(
        {
            route: {
                get service(): string {
                    return transport.route.service;
                },
                get object(): string {
                    return transport.route.object;
                },
                get iface(): string {
                    return transport.route.iface;
                },
            },
            call: (service, path, iface, method, payload, callback): void => {
                transport.callDbus(service, path, iface, method, payload, callback);
            },
            scheduleOnce: (delayMs, callback) => transport.scheduleOnce(delayMs, callback),
            log: (message): void => {
                transport.log(message);
            },
            isStopped: () => transport.isStopped(),
            getGeneration: () => transport.getGeneration(),
            onHydrated: (): void => {
                transport.onHydrated();
            },
            isDebugEnabled: () => transport.isDebugEnabled?.() ?? true,
        },
        enabled,
    );
}
