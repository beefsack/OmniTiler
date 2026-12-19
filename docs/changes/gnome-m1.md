# GNOME M1 vertical slice

Deliver the GNOME 48+ Wayland Shell extension and v4 tiling loop through the shared Linux planner service, with build, offline conformance and scoped fixture iteration. No new contract, Rust policy, native workspace actions, keybindings, overlays, or lock lifecycle wiring.

- Shell bridge: observe native identities and frame state, guard Shell liveness and fixture scope, apply only supported core targets, and report what actually happened.
- Planner binding: reuse the v4 client, pin asynchronous D-Bus work to the observed owner, and bound recovery without periodic idle polling.
- Developer loop: compile an unminified ESM extension and its schema, stage a new live install without replacing an existing install, or launch a private nested session with the host's supported flag. Tentative choice: bake the exact development scope into the staged bundle rather than relying on a persistent setting or the environment of an already running Shell.
- Offline evidence: GNOME Node suite and typecheck pass. The real broker evaluator grants controlled, disjoint frames to two windows under a shared dynamic native roster and reflows the survivor on a positive close. KWin suite and typecheck, Rust format, anti-cheat, schema, targeted development launcher checks, notice freshness and the source archive contract test passed.
- The GNOME 51.1 devkit readiness check aborted in `meta_wayland_compositor_new` before acquiring the Shell bus name or loading the extension. No nested fixture result; the live guide retains the real-session leg.
- The v4 transport's production Gio watch, unique-owner call and string reply worked under headless GJS on a private bus. This verifies the GJS binding, not Shell actuation.
