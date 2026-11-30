# macOS live harness cleanup — review 5

Retire the superseded macOS 27 swipe probe while preserving its evidence. Tighten the detached-entry proof and make forward poll waits interruptible without compromising cleanup. Consolidate duplicated fixture orchestration and recovery paths without weakening ownership or restoration checks. Reconcile the decision index and native outcome rows with the accepted policies and evidence.

Keep the multi-surface fixture, fullscreen return/flicker behavior, input eligibility, and unrelated lifetime tests outside this change. Product code must never write a fullscreen window or expose fault-injection hooks.

This is an offline cleanup. Existing native results are historical evidence, not a new live run.

## Outcome

- Removed all three swipe-probe CLI arms and their private gesture and goto wrappers. The supported product route and the historical measurements remain.
- The detached-entry oracle rejects invalidation after the retained proof, and requires an exact foreground, close and hold evidence, a joined apply, and an indicator render after the report for the live-member branch. Malformed complete indicator records and conflicting logical homes fail immediately. Incomplete evidence remains pending.
- Forward polls stop on a latched interrupt. Custody reads can still register an already-published process identity and detached recovery can still prove exact restoration after the interrupt. Removal still reuses the dispatch snapshot and preserves the receipt, Finder layer, and emptiness checks.
- Shared log slicing and terminal waits, spawn/placement readback, display joins, directory custody and stop mechanics replace duplicated paths. The three size targets were guidance, not limits for these existing arms. Exact recovery branches and captured tests remain rather than being deleted or moved to reach a count.

| File | Before | After |
| --- | ---: | ---: |
| `fixture_swipe_27.rs` | 675 | 0 |
| `fixture_detached_away.rs` | 4,522 | 4,719 |
| `live_leg.rs` | 4,753 | 4,648 |
| `owned_recovery.rs` | 962 | 922 |

The detached fixture grew overall: the proof, cancellation boundaries, and regression cases outweigh the removed duplication.

## Formatter baseline

The same stable rustfmt (`1.10.0-stable`, compiler `1.99.0`, `b940084d7e`) reformats no files at `abb31e92`, but reports 14 entries at `5093459b` and 600 at committed `e82f8aaf`. The first persistent group in that range appeared in `de681e19` (7); major jumps include `95f8d452` (14 to 54), `dc6bed10` (95 to 174), `d087c10b` (293 to 394), and `862f67e9` (511 to 600). The snapshots use the same Rust edition and formatter configuration. The one manifest delta is a CoreGraphics feature, not a formatting setting. The baseline drift accumulated with source changes, not a formatter switch. Fix it in a separate format-only change rather than mixing it into behavior work.

## Offline verification

- Locked `tiler-macos`: 2,133 passed (1,980 library and 153 integration), 3 ignored, and 0 failed. This includes 31 detached-fixture tests, 19 owned-Space recovery tests, and the retired-arm regression.
- Strict package Clippy on all targets: only the existing `type_complexity` error at `fixture_restart/tests.rs:819`, plus nine unchanged dependency warnings. Clippy checked all targets after the unreachable probe wrappers were removed.
- Workspace `cargo fmt --all -- --check` remains nonzero: 559 entries across 81 files. Comparing the 19 assigned Rust files to their pre-cleanup versions found no new drift.
