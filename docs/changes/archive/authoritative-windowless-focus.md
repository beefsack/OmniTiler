# REQ-FOC-05: Authoritative windowless directional focus

Directional `CurrentFocus` should use the existing `NoFocus` path only when the core has no logical focus cursor, no batch focus, no pending retained focus, no globally focused window, and complete inventory. An empty global focus id is proof only with `foreground_known`; an empty id on an unknown foreground read is not proof. Preserve explicit `NoFocus`, all other command subjects, workspace arrival, and host-caused focus loss behavior. Wire and native shortcut delivery are out of scope.

The gap was at command resolution: explicit `NoFocus` already reached shared cross-output selection, but an unresolved `CurrentFocus` was always rejected as `focus-unknown`. The core now carries the existing foreground provenance into its staged observation and resolves only directional commands for a proven windowless subject. In the pre-fix regression, the proven-windowless crossing was rejected as `focus-unknown`.

The regression table isolates the logical cursor, same-batch focus, pending focus, global focus, foreground provenance, and inventory. The implicit and explicit routes share the same assertions for occupied and empty origins, a single-output no-op, floating-workspace refusal, and unreadable-source refusal. The isolated Linux gate passed: formatting, strict Clippy, workspace tests, macOS library and Linux-filtered integration tests, KWin tests, native-effect shell checks, and portable core. No wire or adapter change; native shortcut proof remains pending.

Removed only the Wave 1 REQ-FOC-05 backlog entry.
