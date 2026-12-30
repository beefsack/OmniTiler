// logind PrepareForSleep lifecycle: a cancellable ASYNC system-bus
// acquisition (never bus_get_sync), one owned signal subscription
// per enable, and a name-owner watch on the same connection.
// Real Gio signal_subscribe callbacks always receive the sender's
// UNIQUE name (never the well-known name the subscription matched
// on), so authentication tracks the current unique logind owner
// via bus_watch_name_on_connection and fails closed while that
// owner is unknown or the sender differs. If the authenticated
// owner vanishes while a sleep episode stands, its matching
// false can never arrive, so the disappearance ends the episode
// through the same wake path (the replacement owner's later
// true/false pair runs normally; duplicates coalesce). A
// disappearance while awake only clears the owner. PrepareForSleep(true)
// is a confirmed disruptive edge. In native mode the binding is
// retained across it: capture-loop's sleep fence synchronously
// drops in-flight/queued motion and nothing binds, captures,
// waits or actuates while sleeping. The matching false starts
// a fresh DisplayConfig fetch; only its positive ready result
// releases the owed capture (same generation, through the
// monitors gate when displays changed during sleep) via
// noteInvalid. Owned mode instead retires authority on both
// edges and rebinds by fresh handshake, as before. An enable can
// also land between the two edges (lock lifecycle), so the first
// positively authenticated false with no preceding true fences
// and recovers the same way; subsequent duplicates coalesce
// until the next true. Fail-open throughout: an unavailable
// system bus, unknown owner, or malformed signal fences nothing
// and the extension runs exactly as before. No polling, no
// timers. Teardown releases the owner watch and subscription and
// cancels a pending acquisition; every callback re-checks
// liveness, so no stale callback can fire after disable, and a
// re-enable subscribes afresh owing nothing to a previous sleep.

import Gio from "gi://Gio";
import type { DBusConnectionLike } from "gi://Gio";
import { applyCapturePauseLane, clearHotplugGate, fenceForSleep, pauseHotplug, retireAuthority } from "./capture-loop";
import { beginRecoveryDisplayConfig } from "./display-config";
import type { RuntimeState } from "./runtime-state";

export const LOGIND_SERVICE = "org.freedesktop.login1";
export const LOGIND_PATH = "/org/freedesktop/login1";
export const LOGIND_INTERFACE = "org.freedesktop.login1.Manager";
export const LOGIND_PREPARE_FOR_SLEEP = "PrepareForSleep";

// The PrepareForSleep payload is one boolean (`(b)`): true while
// the system is entering sleep. Refuse anything that is not
// exactly one boolean (a malformed delivery fences nothing).
function boolFromParameters(parameters: unknown): boolean | null {
    try {
        const holder = parameters as {
            deep_unpack?: unknown;
            get_child_value?: unknown;
        } | null;
        if (holder !== null && typeof holder === "object" && typeof holder.deep_unpack === "function") {
            const unpacked = (holder.deep_unpack as () => unknown)();
            if (Array.isArray(unpacked) && unpacked.length === 1 && typeof unpacked[0] === "boolean") {
                return unpacked[0] as boolean;
            }
            return null;
        }
        if (holder !== null && typeof holder === "object" && typeof holder.get_child_value === "function") {
            const child = (holder.get_child_value as (index: number) => { unpack?: unknown } | null)(0) as { unpack?: unknown } | null;
            if (child !== null && typeof child === "object" && typeof child.unpack === "function") {
                const value = (child.unpack as () => unknown)();
                return typeof value === "boolean" ? value : null;
            }
        }
    } catch (error) {
        void error;
    }
    return null;
}


// Subscribe for this enable. Returns an idempotent unsubscribe
// that cancels a still-pending async bus acquisition and drops
// the signal subscription; after it runs no callback can move
// state (the liveness flag plus the disposed check fence both
// the acquisition callback and late signal deliveries).
export function watchPrepareForSleep(state: RuntimeState): () => void {
    let live = true;
    let cancellable: InstanceType<typeof Gio.Cancellable> | null = null;
    let connection: DBusConnectionLike | null = null;
    let subscriptionId: number | null = null;
    let ownerWatchId: number | null = null;
    // Current unique logind owner from the name watch; null while
    // unknown (not yet appeared, vanished, or no watch). Signals
    // authenticate only against a non-null current owner.
    let currentOwner: string | null = null;
    // One wake is consumed per sleep episode. A first positively
    // authenticated false (enable landed between the edges) is
    // not a duplicate: it consumes here and recovers; further
    // falses coalesce until the next true.
    let wakeConsumed = false;
    const isLive = (): boolean => live && !state.disposed;
    // Native mode retains its binding across sleep: the client
    // session and settings generation stand, only motion is
    // fenced (fenceForSleep), and the wake captures the same
    // generation once a fresh DisplayConfig proves the roster
    // (through the hotplug gate instead when displays changed
    // during sleep). Owned (per-display) mode is unchanged:
    // both edges retire authority and the wake rebinds by
    // fresh handshake onto stored homes.
    const noteSleepStart = (): void => {
        wakeConsumed = false;
        if (state.disposed || state.sleeping) {
            return;
        }
        state.sleeping = true;
        // Sleep supersedes any hotplug gate: the wake runs the
        // plain baseline (or re-arms the gate from the latched
        // monitors-changed-during-sleep instead).
        clearHotplugGate(state);
        if (state.ownedMode === true) {
            retireAuthority(state, "prepare-for-sleep", { awaitFreshDisplayConfig: true });
        } else {
            fenceForSleep(state);
        }
    };
    const noteSleepEnd = (): void => {
        if (state.disposed || wakeConsumed) {
            return;
        }
        wakeConsumed = true;
        const wasSleeping = state.sleeping;
        state.sleeping = false;
        const monitorsChanged = state.monitorsChangedWhileAsleep;
        state.monitorsChangedWhileAsleep = false;
        if (!wasSleeping) {
            // First authenticated wake with no preceding true in
            // this enable: anything bound from pre-sleep facts is
            // stale. Native mode fences flights the same way
            // (retaining the binding); owned mode retires here
            // exactly like the sleep-start edge, before the
            // fresh DisplayConfig fetch.
            clearHotplugGate(state);
            if (state.ownedMode === true) {
                retireAuthority(state, "prepare-for-sleep-wake", { awaitFreshDisplayConfig: true });
            } else {
                fenceForSleep(state);
            }
        } else if (state.ownedMode !== true) {
            // Drop anything recorded while asleep (gesture rows
            // above all) so the wake capture presents only
            // post-wake facts on the retained generation. The
            // topology baseline latched at sleep start is
            // preserved verbatim across this re-fence.
            fenceForSleep(state, { preserveTopologyBaseline: true });
        }
        if (wasSleeping && monitorsChanged && state.ownedMode !== true) {
            // Displays changed during sleep: the existing
            // monitors path gates, fences and re-fetches; its
            // fresh accepted capture lifts the gate in place
            // on the same generation.
            pauseHotplug(state);
        } else {
            beginRecoveryDisplayConfig(state);
        }
        // Recovery still owes a positive config: the shortcut
        // lane stays paused until its finish clears the debt
        // through noteInvalid.
        applyCapturePauseLane(state);
    };
    try {
        cancellable = new Gio.Cancellable();
    } catch (error) {
        void error;
        return (): void => {
            live = false;
        };
    }
    try {
        Gio.bus_get(Gio.BusType.SYSTEM, cancellable, (_sourceObject: unknown, res: unknown): void => {
            if (!isLive()) {
                return;
            }
            let conn: DBusConnectionLike;
            try {
                conn = Gio.bus_get_finish(res);
            } catch (error) {
                void error;
                return;
            }
            if (!isLive() || conn === null || typeof conn !== "object" || typeof conn.signal_subscribe !== "function") {
                return;
            }
            connection = conn;
            // Track the current UNIQUE logind owner before
            // subscribing: the signal callback's senderName is
            // always that unique name, never the well-known name
            // matched here. Event-driven only (no polling); a
            // failed/absent watch leaves the owner unknown and
            // every signal fails closed.
            try {
                ownerWatchId = Gio.bus_watch_name_on_connection(
                    conn,
                    LOGIND_SERVICE,
                    Gio.BusNameWatcherFlags.NONE,
                    (_connectionShape: unknown, _name: string, owner: string): void => {
                        if (!isLive()) {
                            return;
                        }
                        if (typeof owner === "string" && owner !== "") {
                            currentOwner = owner;
                        }
                    },
                    (_connectionShape: unknown, _name: string): void => {
                        if (!isLive()) {
                            return;
                        }
                        const wasAuthenticated = currentOwner !== null;
                        currentOwner = null;
                        // The authenticated owner vanished: no
                        // matching false can arrive from it, so a
                        // standing sleep episode ends here through
                        // the existing wake path (wakeConsumed still
                        // coalesces duplicates). Awake, this is just
                        // the owner going unknown.
                        if (wasAuthenticated && state.sleeping) {
                            noteSleepEnd();
                        }
                    },
                );
            } catch (error) {
                void error;
                ownerWatchId = null;
            }
            try {
                subscriptionId = conn.signal_subscribe(
                    LOGIND_SERVICE,
                    LOGIND_INTERFACE,
                    LOGIND_PREPARE_FOR_SLEEP,
                    LOGIND_PATH,
                    null,
                    0,
                    (_connection, senderName, _path, iface, member, parameters): void => {
                        if (!isLive() || currentOwner === null || senderName !== currentOwner
                            || iface !== LOGIND_INTERFACE || member !== LOGIND_PREPARE_FOR_SLEEP) {
                            return;
                        }
                        const asleep = boolFromParameters(parameters);
                        if (asleep === null) {
                            return;
                        }
                        if (asleep) {
                            noteSleepStart();
                        } else {
                            noteSleepEnd();
                        }
                    },
                );
            } catch (error) {
                void error;
                subscriptionId = null;
                if (ownerWatchId !== null) {
                    try {
                        Gio.bus_unwatch_name(ownerWatchId);
                    } catch (unwatchError) {
                        void unwatchError;
                    }
                    ownerWatchId = null;
                }
                currentOwner = null;
                connection = null;
            }
        });
    } catch (error) {
        void error;
        live = false;
    }
    return (): void => {
        if (!live) {
            return;
        }
        live = false;
        currentOwner = null;
        if (ownerWatchId !== null && connection !== null) {
            try {
                Gio.bus_unwatch_name(ownerWatchId);
            } catch (error) {
                void error;
            }
            ownerWatchId = null;
        }
        if (subscriptionId !== null && connection !== null) {
            try {
                connection.signal_unsubscribe?.(subscriptionId);
            } catch (error) {
                void error;
            }
            subscriptionId = null;
        }
        connection = null;
        try {
            cancellable?.cancel();
        } catch (error) {
            void error;
        }
    };
}
