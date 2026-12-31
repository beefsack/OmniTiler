# Current Decisions

Each current decision lives exactly once in its topic file under `docs/decisions/`. Add new decisions to their topic and update them in place under the [record rule](principles.md#project-records). Historical evidence belongs in linked records; tentative entries are not approved policy. Git holds the history, including the [dated index kept here until 2026-12-29](https://github.com/beefsack/OmniTiler/blob/426a709282e5e82edaac25637d399281fb3a30e4/docs/decisions.md#dated-decisions).

## Tentative decisions

- macOS preview presets and remaining native shortcut ownership remain tentative until macOS adopts unified `tiler-core::shortcuts` profiles in Wave 2; explicit Apply only is active ([shortcuts](decisions/reference-and-shortcuts.md#macos-preview-presets-and-native-shortcut-ownership)).
- Post-0.1 tabbed-group close selection (`positional-next`, clamped at end) remains provisional until tabbed-stack work confirms Tier 1 behavior ([visuals](decisions/visuals.md#tabbed-groups-and-post-0-1-gate)).

## Topics

- [Activation requests](decisions/activation-requests.md): activation intent, urgency (product mark/clear deferred beyond 0.1) and host-specific exceptions.
- [Commands](decisions/commands.md): workspace-tiling intent, undelayed command dispatch and the single ordered report ingress.
- [Contract](decisions/contract.md): shared core/platform contract, capabilities, persistence and cross-platform wire decisions. <a id="contract"></a>
- [Development](decisions/development.md): project identity, licensing, tooling and development entry points.
- [Engine](decisions/engine.md): portable world ownership, convergence, shared Linux broker, operation policy and KDE route boundaries.
- [Focus](decisions/focus.md): automatic-focus guards, the retained focus request, the empty execution subject, workspace memory, directional focus and the post-0.1 cycle and container-focus scope.
- [Gaming](decisions/gaming.md): fullscreen membership, anti-cheat limits and pause/release policy. <a id="anti-cheat-mechanism-limits"></a>
- [GNOME](decisions/gnome.md): GNOME 48+ Wayland support floor, native Mutter workspaces (`PrimaryOnly` + `AllOutputs`), tiler-owned per-display workspaces on by default on GNOME 50 and later, Flatpak PID handling, shared broker and EGO delivery.
- [KDE](decisions/kde.md): KDE support, 4-package Linux split, safe-Rust reconciler, Planner lifecycle and streamlined acceptance gate.
- [Layout and admission](decisions/layout-and-admission.md): placement, admission (including inactive-destination admission without focus steal), movement, output selection and native workspace adoption; post-0.1 preselected-split, optional-verb and scrollable-column scope, and parked second-layout selection.
- [macOS](decisions/macos.md): native Spaces, input, presentation, lifecycle and macOS 0.1 scope.
- [Observability](decisions/observability.md): logging, tracing, identity and privacy boundaries.
- [Pauses and waits](decisions/pauses-and-waits.md): maintained list of every pause and wait, the platform shortcoming behind it and what would let us remove it; add a row whenever one is added.
- [Persistence](decisions/persistence.md): restart adoption and durable user intent.
- [Platforms](decisions/platforms.md): supported platform scope, safety and release gates.
- [Reference and shortcuts](decisions/reference-and-shortcuts.md): reference authority, shortcut ownership, conflicts and presets. <a id="reference-tiers"></a>
- [Settings](decisions/settings.md): shared settings model, platform ownership and UI behavior.
- [Visuals](decisions/visuals.md): borders, underlays, pointer presentation and group visuals. <a id="anchored-active-border-v4-r20"></a>
- [Tier 1 divergences](decisions/tier1-divergences.md): maintained list of departures from the Tier 1 majority, even-split assumptions and recorded host exceptions; add a row whenever such a decision is recorded.
- [Window state](decisions/window-state.md): floating (including utility/splash floats and fact-based picture-in-picture admission), sticky, maximize, fullscreen (including workspace and layout actions) and lifecycle transitions.
- [Windows](decisions/windows.md): Windows owner, input, workspace and safety decisions. <a id="rust-unsafe-guardrail"></a>
- [Workspaces](decisions/workspaces.md): workspace authority, views, sends, lifecycle, history and post-0.1 product shell-switcher scope.
- [World rendering](decisions/world-rendering.md): latest-world rendering, freshness, presentation and stress acceptance.

## Compatibility aliases

The following link-only aliases preserve existing principle anchors. They add no policy text.

<a id="priorities"></a> [Priorities](decisions/contract.md).
<a id="gaming-compatibility"></a> [Gaming Compatibility](decisions/gaming.md#anti-cheat-mechanism-limits).
<a id="simplicity"></a> [Simplicity](decisions/engine.md).
<a id="focus-and-return-on-investment"></a> [Focus and Return on Investment](decisions/focus.md#workspace-active-window-memory).
<a id="consistency"></a> [Consistency](decisions/reference-and-shortcuts.md).
<a id="layering"></a> [Layering](decisions/engine.md#core-owned-world-and-platform-boundary).
<a id="ordering-and-races"></a> [Ordering and Races](decisions/contract.md#transient-side-effects).
<a id="resilience"></a> [Resilience](decisions/engine.md#world-transport-authority-and-boundedness).
<a id="efficiency"></a> [Efficiency](decisions/observability.md#cross-component-diagnostics).
<a id="host-integration"></a> [Host Integration](decisions/platforms.md#platform-scope).
<a id="observability"></a> [Observability](decisions/observability.md#cross-component-diagnostics).
<a id="testing"></a> [Testing](decisions/reference-and-shortcuts.md#functional-specification-and-unresolved-work).
<a id="rust-and-memory-safety"></a> [Rust and Memory Safety](decisions/windows.md#rust-unsafe-guardrail).
<a id="file-size"></a> [File Size](decisions/development.md#development-environment-tools).
<a id="cross-output-focus-edge-policy"></a> [Cross-output directional focus](decisions/focus.md#cross-output-directional-focus).
