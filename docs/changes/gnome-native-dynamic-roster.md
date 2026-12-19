# GN4: host-owned dynamic native roster

Implement [GN4](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01) for GNOME Wave 3 M0. Bind native roster ownership at handshake, adopt observed native additions and prunes without redundant native mutations when the host owns the roster, and preserve normal core-owned creation and removal otherwise. A toggle requires a fresh handshake. Do not change GN5 lock-screen resume or active decision text.

- Trace native creation, pruning and observation entry points and establish whether GN4 leaves any durable contract choice open.
- Land the contract and reference outcome, all affected codecs, core behaviour and active fixtures as one change. Keep historical fixtures unchanged.
- Verify ownership changes through production reports and handshakes, then run the scoped Rust and TypeScript, fixture, formatting, anti-cheat and applicable report-cost checks.

## Open for review

- Disposition for trailing or Append commands that need backing the host has not created.
- Valid capability combinations, in particular with the core-owned shared-roster slot route.
- Whether to hide a live empty native workspace from logical navigation before the host prunes it.

The typed capability needs an explicit `false` at each exhaustive Windows and macOS constructor; default-based literals inherit false and need no edit. GNOME's live toggle handling and workspace-object liveness checks belong to the planned M2 producer; the M0 test can verify the fresh handshake boundary without that producer.
