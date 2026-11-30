# Core and protocol review 5 fixes

Restore the redundant Desktop selection gate without regressing detached Return;
keep Shared detached selections and cursor guards output-scoped and retire
superseded bindings. Suppress stale fullscreen presentation and drag previews,
and include detached-native fields in v4 report admission sizing.

Scope: core selection (H1/H2), core presentation (M3), protocol sizing (M4),
and their regressions. macOS dispatch, macOS live tooling, and cleanup are out
of scope. Fullscreen windows must not be written; explicit switches remain
available with fullscreen present.

Acceptance: focused regressions reproduce on the base and pass with the fix,
or code evidence disproves the premise. Verify locked core, protocol and macOS
tests, strict all-target Clippy, Rust formatting, and the unchanged KWin tests.

The selection regressions cover host-owned Desktop parity, same-batch
supersession, and per-output detached routing and settlement. The presentation
regressions cover detached-current pager output and an unmanaged fullscreen
foreground. The sizing regression compares the typed estimate against
canonical wire bytes. Run the integrated gates after these regressions pass.

Independent review identified a partial Shared supersession case: an
exact-current output can retire its flight while a read-gap sibling still
needs the earlier binding. Retire the old obligation by its output and
parent operation; leave the live sibling's settlement carrier in place
without treating the read gap or a different detached destination as proof.

## Outcome

- H1/H2: standalone Desktop parity and same-batch return are fixed; a
  proved detached return still dispatches. Shared flight and guard routing
  stay per output. Exact supersession reuses the parent/output retirement
  transition; its external-supersession callers are unchanged. The
  detached selection module passes 38 tests. The guard remains until the
  existing foreground or refusal proof, not physical exactness alone.
- M3: a detached-covered ring emits no miniatures, and a known detached
  frame is not cached. Unmanaged fullscreen prunes only previews targeting
  its output, without terminating the gesture.
- M4: the protocol estimate counts the three detached-native keys and
  their exact value widths, verified against the canonical encoder.
- Locked tests: core 2,886, protocol 401, macOS 2,117 passed (three
  ignored), no failures. KWin: 1,485 passed, one skipped, including
  the unchanged rapid-return journey.
- Strict all-target Clippy passes for core/protocol; the macOS allowlist
  passes with its established dead-code and type-complexity exceptions.
  Workspace formatting still reports pre-existing drift; none was
  introduced by this change.
