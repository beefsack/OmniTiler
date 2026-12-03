# D5.3: Absent or sandboxed process IDs

A supported but unreadable window PID must continue to hold when the connection has a known own PID. A PID known to be absent or incomparable because it is sandboxed must not match own identity or hold by itself. Hosts declaring ProcessId unavailable continue to skip the rule. Core does not infer process identity from other facts or use host-specific conditions.

KWin previously mapped native zero and unreadable inputs to null; broker intake preserved that value, and core held it on PID-capable connections. The tentative window-only `pid-absent` token in the existing nullable Id field preserves the difference without guessing from other metadata. Only exact native zero maps to the token in KWin. The own-identity grammar refuses the token in typed and wire handshakes, and ordinary grading still rejects a non-null PID from a host that declares ProcessId unavailable. No broker-specific translation was necessary.

Targeted checks passed for classification, unavailable grading, typed and wire handshake refusal, report codec round-trip, and KWin mapping and serialization. The isolated Linux gate passed: Rust formatting and strict Clippy, workspace tests (4,614), macOS library (1,983) and Linux-filtered integration tests (119), KWin tests (1,499) and typecheck, native-effect shell assertions (204), and the portable core check. Frozen fixture hashes matched. Live native acceptance remains TBD; see the [reference outcomes](../../spec/reference-outcomes.md#v4-broker-connection-discriminator).

Removed the completed Wave 1 D5.3 backlog entry.
