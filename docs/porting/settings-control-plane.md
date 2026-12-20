# Settings control-plane v1

User 2026-12-11, [S1](../decisions/settings.md#unified-settings-app-and-save-model). This control surface is independent of the world protocol and the Settings window's single-instance IPC. The shared Rust client and codec live in `tiler-settings`; transport adapters enforce peer identity.

## JSON lines

Windows uses an owner-restricted named pipe (user-SID DACL). The Windows endpoint is per user SID and session: `\\.\pipe\omnitiler-control-<sid>-<session>` (User 2026-12-17). macOS uses an owner-only `control.sock` (mode `0600`, same-UID peer credentials). Each frame is one UTF-8 JSON object followed by LF; no BOM. The payload is at most 4 MiB, excluding LF. Request IDs are nonzero unsigned 32-bit integers, unique among outstanding requests on that connection. A reply or error echoes the request ID. An unsolicited recording event has no request ID and is accepted only for the corresponding active lease on that connection. All integer fields are JSON integers decoded exactly, including unsigned 64-bit revisions and lease IDs.

```jsonl
{"version":1,"id":1,"request":"set-log-level","level":"debug"}
{"version":1,"id":1,"reply":"set-log-level","level":"debug"}
{"version":1,"id":1,"error":"invalid-argument"}
{"version":1,"event":"recorded-key","lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":true,"ctrl":false,"alt_or_opt":false,"shift":false},"base_char":"a"}}
```

Fields are case-sensitive. Reject unknown or duplicate fields, unknown operation tags, and invalid argument values. Decode directly into typed structures, not a JSON map that can discard duplicate keys. On refusal, only trust a valid, unambiguous `{version,id}` from a minimal envelope parse. With a readable v1 envelope, send `invalid-argument` for an invalid request; with a readable unsupported version, send a v1 `unsupported-version` error with the echoed ID and close. Close on unparseable JSON, invalid UTF-8, oversized or unterminated input, or an unreadable envelope. Clients fail pending calls on an unsupported reply version. If the encoded world-summary reply would exceed the line limit, return `unavailable` instead of sending a partial summary.

Closed error kinds: `unsupported-version`, `invalid-argument`, `unauthorized`, `unsupported-operation`, `unavailable`, `stale-lease`, `busy`, `internal`. An error carries no free-form host text.

| `request` / `reply` tag | Request payload | Reply payload |
| --- | --- | --- |
| `get-health-snapshot` | none | `health`: health object below |
| `notify-settings-changed` | `revision`: u64 | none |
| `begin-capture-pause` | `client_pid`: u32, `lease_id`: nonzero u64, `ttl_ms`: u32 in `1..=10000` | `mode`: `direct` or `relayed` |
| `renew-capture-pause` | `lease_id`: nonzero u64, `ttl_ms`: u32 in `1..=10000` | none |
| `end-capture-pause` | `lease_id`: nonzero u64 | none |
| `set-log-level` | `level`: `info` or `debug` | `level`: applied `info` or `debug` |
| `get-sanitized-world-summary` | none | `summary`: JSON **string** carrying the same v1 summary text as the Linux D-Bus `s` |
| `restore-shortcut-preimage` | none | none (GNOME only; preserving later user edits is not an error) |

The health object reports `daemon_version` (string), `active_log_level` (`info` or `debug`), and `active_host_preimages` (u32). Optional fields are `compositor_version` (string), `workspace_mode` (`per-output-local`, `global-unique`, or `shared`, reflecting the daemon's active startup scope), `compositor_connected` and `capture_armed` (bool), and `host` (object tagged by `platform`). Unavailable optional values are omitted. An unreachable daemon is a client error, not a health object.

| `host.platform` | Optional boolean fields |
| --- | --- |
| `linux-kde` | `effect_abi_compatible`, `per_output_virtual_desktops` |
| `linux-gnome` | `workspaces_only_on_primary` |
| `windows` | `game_bar_registered`, `gaming_home_app_enabled` (warnings require positive evidence) |
| `macos` | `accessibility_trusted`, `displays_have_separate_spaces`, `mru_spaces`, `stage_manager`, `native_spaces_available` |

A `recorded-key` event on a relayed lease carries the nonzero `lease_id` and one key press. Its `key` has `source`, four boolean `modifiers` (`super_or_cmd`, `ctrl`, `alt_or_opt`, `shift`), and `base_char` (one Unicode scalar, omitted for absent/dead keys). `windows` adds `scan_code` and `vk_code` (u32) and `extended` (bool); layout translation happens off-hook. `macos` adds `cg_keycode` (u16); raw event flags stay inside the adapter. Recording events are delivered only to the lease peer and never logged. See the [fail-open lease lifecycle](../changes/omnitiler-settings-architecture.md#31-fail-open-capture-pause-handshake-capturepauselease).

## Linux session D-Bus

Use bus name `com.omnitiler.Planner`, object `/com/omnitiler/Planner`, interface `com.omnitiler.Planner1`, with fail-closed same-UID authentication. D-Bus correlates method calls by serial; there is no generic JSON-lines tunnel. `NotifySettingsChanged` is not exposed, and the Linux client reports unsupported operation: KDE and GNOME use their native settings notifications.

| Method | Signature and interpretation |
| --- | --- |
| `GetHealthSnapshot` | `() -> s`, JSON `{ "schema_version": 1, "health": { ... } }` |
| `BeginCapturePause` | `(u:client_pid,t:lease_id,u:ttl_ms) -> s`, mode `direct` or `relayed` |
| `RenewCapturePause` | `(t:lease_id,u:ttl_ms) -> ()` |
| `EndCapturePause` | `(t:lease_id) -> ()` |
| `SetLogLevel` | `(s:level) -> s`, unchanged |
| `GetSanitizedWorldSummary` | `() -> s`, unchanged |
| `RestoreShortcutPreimage` | `() -> ()`, GNOME only; additionally require the current selected GNOME Shell owner |

For Begin, compare `client_pid` with `GetConnectionUnixProcessID` and bind the lease to the authenticated sender. PID verification assumes a shared PID namespace (as in the supported Linux packages). Linux capture is direct: there is no D-Bus recorded-key stream. GNOME's `CapturePauseChanged(b)` is a separate adapter signal.

The GNOME client must subscribe to `CapturePauseChanged` before calling `DiscoverWorld`: the broker seeds the joining or resuming client's current pause state on that signal (User 2026-12-20).

Map `invalid-argument` to `org.freedesktop.DBus.Error.InvalidArgs`; the other applicable errors are `com.omnitiler.Planner1.{Unauthorized,Unavailable,StaleLease,Busy,UnsupportedOperation,Internal}`. The [existing diagnostics contract](world-contract.md#linux-planner-diagnostics-control), including its exact signatures, authorization, errors, and sanitized v1 world-summary schema, remains unchanged.
