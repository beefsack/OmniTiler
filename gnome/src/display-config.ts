// DisplayConfig output identity: the wire-shape parse of
// GetCurrentState (connector joined through the backend monitor
// manager in shell-host.ts, never guessed) and the async fetch
// whose completion invalidates into a fresh capture.

import Gio from "gi://Gio";
import { outputIdForConnector, type DisplayConfigState, type OutputIdentityRow } from "./observe";
import {
    DISPLAY_CONFIG_INTERFACE,
    DISPLAY_CONFIG_PATH,
    DISPLAY_CONFIG_SERVICE,
    DISPLAY_CONFIG_TIMEOUT_MS,
    type RuntimeState,
} from "./runtime-state";
import { monitorIndexForConnector } from "./shell-host";
import { noteInvalid } from "./capture-loop";

function boundedIdentityText(value: unknown): string | null {
    if (typeof value !== "string" || value === "") {
        return null;
    }
    let bytes = 0;
    for (const ch of value) {
        const cp = ch.codePointAt(0) ?? 0;
        bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
        if (bytes > 256) {
            return null;
        }
    }
    return value;
}

// Pure wire-shape parse, exported for offline tests: GetCurrentState
// returns (serial, monitors, logical_monitors, properties) where each
// monitor is (spec, modes, properties) and spec is the nested
// [connector, vendor, product, serial] tuple (mutter CONFIG_VARIANT_TYPE
// `(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})`). The
// connector joins through the backend monitor manager only; rows
// whose connector cannot be proved carry monitorIndex null and never
// guess a position.
export function parseDisplayConfigMonitors(
    unpacked: unknown,
    monitorIndexFor: (connector: string) => number,
): OutputIdentityRow[] | null {
    try {
        if (!Array.isArray(unpacked)) {
            return null;
        }
        const monitors = unpacked[1];
        if (!Array.isArray(monitors)) {
            return null;
        }
        const rows: OutputIdentityRow[] = [];
        for (const entry of monitors) {
            if (!Array.isArray(entry)) {
                continue;
            }
            const spec = entry[0];
            if (!Array.isArray(spec)) {
                continue;
            }
            const connector = boundedIdentityText(spec[0]);
            if (connector === null) {
                continue;
            }
            const idx = monitorIndexFor(connector);
            const monitorIndex = Number.isSafeInteger(idx) && idx >= 0 ? idx : null;
            rows.push({
                out: outputIdForConnector(connector, monitorIndex ?? 0),
                connector,
                manufacturer: boundedIdentityText(spec[1]),
                model: boundedIdentityText(spec[2]),
                serial: boundedIdentityText(spec[3]),
                full: null,
                work: null,
                scale: null,
                monitorIndex,
            });
        }
        return rows;
    } catch (error) {
        void error;
        return null;
    }
}

// Topology signature of a DisplayConfig row set: one
// connector:monitorIndex token per physical row, sorted, so
// ordering noise cannot fabricate or hide a delta. Connector
// plus proved logical index is the whole downstream topology
// identity (roster counts and distinct-index freshness proofs
// key on exactly this); vendor, product, serial, geometry and
// scale are not identity and must never fabricate a delta.
// The sleep fence records the held ready signature; the wake
// compares its fresh fetch against it (capture-loop noteInvalid).
export function displayConfigTopologySignature(rows: readonly OutputIdentityRow[]): string {
    return rows
        .map((row) => `${row.connector ?? ""}:${row.monitorIndex ?? ""}`)
        .sort()
        .join("|");
}

// Fresh positive DisplayConfig for a disruptive-edge recovery
// (wake, monitor hotplug): the held result is discarded back to
// pending first, so a stale ready can never authorize the fresh
// handshake, then the current state is fetched. The finish
// (ready or unavailable) re-arms through noteInvalid, which
// clears the recovery debt only on a positive ready result.
// While sleeping no fetch starts: wake calls this on its edge.
// A non-gated recovery fetch (plain wake: no hotplug gate
// standing) whose first callback fails gets exactly one
// immediate retry through this same request path - no timer,
// no poll - before settling unavailable for noteInvalid's
// structural re-arm. Under a standing gate the first failure
// settles unavailable exactly as before, so the gate's expiry
// semantics are unchanged.
export function beginRecoveryDisplayConfig(state: RuntimeState, isRecoveryRetry = false): void {
    state.displayConfig = { kind: "pending" };
    state.awaitingRecoveryDisplayConfig = true;
    if (state.disposed || state.sleeping) {
        return;
    }
    fetchDisplayConfig(state, isRecoveryRetry);
}

export function fetchDisplayConfig(state: RuntimeState, isRecoveryRetry = false): void {
    if (state.disposed) {
        return;
    }
    const epoch = ++state.displayConfigEpoch;
    try {
        state.displayConfigCancellable?.cancel();
    } catch (error) {
        void error;
    }
    state.displayConfigCancellable = null;
    let cancellable: InstanceType<typeof Gio.Cancellable> | null = null;
    try {
        cancellable = new Gio.Cancellable();
    } catch (error) {
        void error;
        cancellable = null;
    }
    state.displayConfigCancellable = cancellable;
    const isCurrent = (): boolean => !state.disposed && epoch === state.displayConfigEpoch;
    const finish = (config: DisplayConfigState): void => {
        state.displayConfigCancellable = null;
        if (state.sleeping) {
            // Fence the stale completion whole: rows landing
            // across the sleep edge must not overwrite the held
            // pre-sleep topology the wake baseline was latched
            // from (nor the last-ready signature). The wake
            // refetches under recovery regardless, so nothing
            // is lost by dropping this answer.
            return;
        }
        state.displayConfig = config;
        if (config.kind === "ready") {
            state.lastReadyTopologySignature = displayConfigTopologySignature(config.rows);
        }
        state.log.debug(`event=displayconfig kind=${config.kind}`);
        if (config.kind === "unavailable" && !isRecoveryRetry
            && state.awaitingRecoveryDisplayConfig && !state.hotplugPaused) {
            // One bounded immediate retry, then the debt stands
            // as unavailable. A synchronous throw on the retry
            // re-enters finish once with isRecoveryRetry set and
            // settles there: depth is bounded at this one retry.
            beginRecoveryDisplayConfig(state, true);
            return;
        }
        noteInvalid(state);
    };
    try {
        Gio.DBus.session.call(
            DISPLAY_CONFIG_SERVICE,
            DISPLAY_CONFIG_PATH,
            DISPLAY_CONFIG_INTERFACE,
            "GetCurrentState",
            null,
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            DISPLAY_CONFIG_TIMEOUT_MS,
            cancellable,
            (_connection: unknown, res: unknown): void => {
                if (!isCurrent()) {
                    return;
                }
                let rows: OutputIdentityRow[] | null = null;
                try {
                    const variant = Gio.DBus.session.call_finish(res);
                    const unpacked = variant !== null && typeof variant === "object"
                        && "deep_unpack" in variant && typeof variant.deep_unpack === "function"
                        ? variant.deep_unpack()
                        : variant;
                    rows = parseDisplayConfigMonitors(unpacked, monitorIndexForConnector);
                } catch (error) {
                    void error;
                }
                finish(rows === null ? { kind: "unavailable" } : { kind: "ready", rows });
            },
        );
    } catch (error) {
        void error;
        if (isCurrent()) {
            finish({ kind: "unavailable" });
        }
    }
}
