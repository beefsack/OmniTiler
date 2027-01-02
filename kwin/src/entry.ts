import { startWorldAdapterEntry, mintAdapterIncarnation } from "./world-entry";
import { readBakedScopeClass } from "./scope-class";
import { readDebugLoggingValue } from "./world-settings-live";
import { KWIN_TRACE_ENABLED } from "./trace";
import { TrayPublisher } from "./tray-publisher";

// Production entry: the single world-state adapter owns all KWin observation
// and actuation over DiscoverWorld/DescribeWorld. Only normal windows are
// observed with stable opaque ids, frame rectangles, output, workspace, and
// focus; Rust owns every tiling, order, membership, and rejection decision
// through the full world report/reply boundary and the adapter applies the
// complete desired snapshot per property in the shared canonical order.
// Directional focus/move and direction-plus-mode resize shortcuts issue
// parameterized world operation commands, workspace selection/send/migration
// shortcuts issue Planner-resolved world commands, and window/scope signals
// feed one debounced fresh-snapshot resync. The legacy plan route is
// removed; only the world route exists on this path.

// The world adapter owns no tiling state locally; the tray snapshot projects
// the live scope from the latest accepted Planner mapping. The tray queues
// its explicit toggle itself over the planner command path (not the Meta+Y
// shortcut); the menu waits for the next published state.
const trayHolder: { current: TrayPublisher | null } = { current: null };
// Runtime debug-logging gate for tray diagnostics: same R1 route as the
// world entry (readConfig("debugLogging"), startup cache, re-read only on
// the configChanged edge that already drives tray resync). Trace builds
// count as debug on; a failed re-read reads as off.
const traceBuildEnabled = KWIN_TRACE_ENABLED;
let trayDebugLogging = traceBuildEnabled || readDebugLoggingValue();
const refreshTrayDebugLogging = (): void => {
    try {
        trayDebugLogging = traceBuildEnabled || readDebugLoggingValue();
    } catch (error) {
        void error;
        trayDebugLogging = traceBuildEnabled;
    }
};
// Baked dev/test scope (`OMNITILER_SCOPE_CLASS` at build time): absent in
// manual builds without the esbuild define, when the entry falls back to
// the `scopeClass` script config, else whole world.
const bakedScopeClass = readBakedScopeClass();
const planHandle = startWorldAdapterEntry({
    owner: "kwin-world-adapter",
    // Fresh incarnation per evaluation: reset counters open a fresh sequence
    // namespace against the retained Planner instead of fencing as
    // superseded/consumed. The owner stays stable so sessions survive.
    adapter: mintAdapterIncarnation(),
    // Native effect presentation-facts lane (Stage 3 ingress, read-only):
    // the held WaitPresentationFacts call on the effect's well-known
    // object, same callDBus shape as every other route.
    effectCallDbus: (service, path, iface, method, payload, callback) => {
        try {
            callDBus(service, path, iface, method, payload, callback);
        } catch (error) {
            void error;
        }
    },
    // Native effect gesture-facts lane (read-only): the held WaitGesture
    // call on the gesture effect's well-known object, same callDBus shape
    // as every other route.
    gestureCallDbus: (service, path, iface, method, payload, callback) => {
        try {
            callDBus(service, path, iface, method, payload, callback);
        } catch (error) {
            void error;
        }
    },
    // Development scope baked by the launcher build (`OMNITILER_SCOPE_CLASS`
    // env at `npm run build` time, "" when unset): exact `resourceClass`
    // filter, validated once at startup. Undefined (manual builds without
    // the define) falls back to the `scopeClass` script config, else whole
    // world.
    ...(bakedScopeClass !== undefined ? { scopeClass: bakedScopeClass } : {}),
    // Accepted and ignored: the core generation binds through authenticated
    // discovery, and float membership rides the full observation.
    generation: "world-1",
    floatIntent: true,
    onWorkspaceTilingChanged: (snapshot) => {
        try {
            trayHolder.current?.notifyWorkspaceChanged({
                currentOutput: snapshot.out,
                currentScope: snapshot.scope,
                tiled: snapshot.tiled,
                defaultTiled: snapshot.defaultTiled,
            });
        } catch (error) {
            void error;
        }
    },
    // Tray seeding events only: KWin configChanged (fired by the tray's one
    // startup reconfigure) and changed planner generations. Never wired to
    // ordinary applied replies.
    onTraySnapshotResync: () => {
        refreshTrayDebugLogging();
        try {
            trayHolder.current?.resync();
        } catch (error) {
            void error;
        }
    },
});

const trayPublisher = new TrayPublisher({
    isEnabled: () => true,
    log: (message) => console.log(message),
    isDebugEnabled: () => trayDebugLogging,
    getWorkspaceState: () => {
        const snapshot = planHandle?.getWorkspaceTilingSnapshot();
        return {
            currentOutput: snapshot?.out ?? "",
            currentScope: snapshot?.scope ?? "",
            tiled: snapshot?.tiled ?? true,
            defaultTiled: snapshot?.defaultTiled ?? true,
        };
    },
    getMenuSnapshot: () => planHandle?.getTrayMenuSnapshot() ?? null,
    publishSnapshot: (schema, generation, revision, enabled, currentOutput, currentScope, tiled, defaultTiled, menuJson) => {
        callDBus(
            "com.omnitiler.Tray",
            "/com/omnitiler/Tray",
            "com.omnitiler.Tray1",
            "PublishSnapshot",
            schema,
            generation,
            revision,
            enabled,
            currentOutput,
            currentScope,
            tiled,
            defaultTiled,
            menuJson,
        );
    },
});

trayPublisher.start();
trayHolder.current = trayPublisher;

void planHandle;
