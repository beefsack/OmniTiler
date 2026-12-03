# Shared Linux broker extraction (D5.1 item 1)

Extract the safe-Rust Linux world broker and planner D-Bus service into `tiler-broker`; keep shipping a single `omnitiler` binary. Select the trusted compositor name with `planner-service --host auto|kde|gnome` without changing the KDE D-Bus or v4 wire contract. GNOME selects only the owner name; GNOME integration, auth caching, summary/logging/control, inline commands and session resume are out of scope.

1. Migrate broker code, fixtures and evaluator. KDE-only gesture normalization remains in the broker's KDE host module and is not entered for GNOME. Omitted host selection is equivalent to `auto`; KDE or Plasma wins over GNOME in `XDG_CURRENT_DESKTOP`, with a logged KDE fallback when no token matches.
2. Update crate consumers, source packaging, release tooling and current documentation; independently review the owner authorization and KDE compatibility.
3. Run the Linux gate and a fixture-scoped live KDE smoke; confirm the six Linux CI jobs on the published revision.

The extraction moves the planner service, world service and broker, intent and preimage stores, and evaluator. `omnitiler` remains the Linux binary and KDE tray owner. The independent review found no blocking differences in the D-Bus surface, KDE wire literals, authorization roles or persistence formats. A missing selected compositor owner still returns `namespace-unavailable`; same-UID commands and presentation retain their existing access rules. The tentative host rule will be revisited when the Wave 3 GNOME launch environment is defined.

Offline checks passed: formatting, strict workspace Clippy, Linux workspace tests, macOS library and Linux-filtered integration tests, KWin tests and typecheck, native-effect shell checks, portable core, frozen hashes, anti-cheat, notices and dependency policies. The macOS integration suite did not need a flake retry.

Real Plasma session, isolated fixture scope: the new planner started with `omnitiler:planner-host host=kde reason=auto`. The scoped KWin controller discovered it and dispatched a capture accepted at `rev=4`; `ReadWorldPresentation` contained the fixture window joined to its native PID/title/UUID, and KWin logged `omnitiler:world:applied rev=4 geom=1`. The run unloaded its controller, closed the fixture and removed its appended desktop; `just dev-status` reported `dev mode: DOWN`.
