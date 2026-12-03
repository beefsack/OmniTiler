# D5.2: Primary-only native workspace selector

Added the approved host-owned selector from [workspace scope vocabulary](../../decisions/workspaces.md#workspace-scope-vocabulary) and [host capabilities](../../decisions/contract.md#host-capabilities-and-settings). Only the primary output's native workspace selection can change; initially, each secondary has one static workspace. Coupling changes start a fresh handshake. No new setting or platform-specific core policy was added.

The [tentative decisions](../../decisions.md#tentative-decisions) use `per-output-local` for unsupported `shared` and `global-unique` requests while preserving the saved setting. Static outputs refuse explicit switches, workspace migrations, and sends that would append a row. Ordinary sends to existing rows still work. A follow send to a proven shown row retains member and focus settlement without native view authority; the same projection applies if the target becomes static mid-flight. Hotplug preserves dormant rings, and a primary-role change holds automatic workspace writes for that capture only. Pager presentation, focus/warp behavior, refusal feedback, and final hotplug arrangement remain [TBD](../../spec/reference-outcomes.md#primary-only-native-selector).

The active v4 fixtures cover `primary-only` with non-overlay pager and no detached fullscreen view, warp capability with no pointer activity, and a fresh generation when the selector capability changes. The closed wire token is mirrored in KWin, but no platform advertises it yet. Frozen fixtures are unchanged.

Moved the Wave 1 D5.2 item out of the backlog; the separate post-0.1 GNOME adapter item remains.

The isolated Linux gate passed: formatting, strict workspace Clippy, workspace tests, Linux-filtered macOS tests, KWin tests and typecheck, shell tests, portability, frozen fixture checks, and the report-cost gate.
