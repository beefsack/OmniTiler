# Consolidated detached fullscreen fixture

Replace the main-only and non-main detached shortcuts with one signed `fixture-leg` chord, `detached-fullscreen`. On two separate displays, exercise focused Entry, Redundant, Away and Return on both display roles using the same oracle, including exact Return focus without activation and pager evidence at every phase. Exercise exact trailing Desktop reuse on each display once, in the non-main case. Fence fullscreen member writes through product EOF, retire the owned surface and prove exact restoration before proceeding to another case. Do not change product behavior, the multi-surface fixture or the formatting baseline.

1. Replace the branch-specific arm with one parameterized composition over native staging, proof and recovery primitives; preserve exact entry evidence and the staged-current exit ladder.
2. Run the two cases serially through independently finished ownership lifetimes, with no second case after any failure. Retire both old chord spellings and update the fixture run procedure.
3. Migrate captured offline regressions and verify display roles, trailing reuse, audit, recovery and restoration offline. The first signed run must prove the merged route natively; do not infer native acceptance from offline results.

## First signed attempt

The main case proved native fullscreen entry, exact direct focus and
retained-absence context. It then refused at the foreground proof: the
product published a complete foreground observation and matching detached
apply, but did not emit the windowed Hold record needed to independently
bind the native home Desktop to `proof_home`. Both predecessors depended
on the timing of incomplete coverage to publish that windowed Hold. Do
not infer the expected logical home from `proof_home` itself.

No measured selection ran, and the non-main case did not start. The main
case's audit found no member writes through product exit. It retired the
owned fullscreen Space and proved exact original Space order, currents and
pointer position. The receipt and evidence were archived after diagnosing
the failure, with the receipt moved last.

## Diagnostic correction

The opt-in applied observation trace now publishes the output's existing
native-to-logical pager binding even without a Hold. The harness derives
the expected home only from a windowed apply on that exact native Desktop
and refuses conflicting mappings. The detached foreground proof still
requires exact `proof_sid`, `proof_home`, and same-member evidence.

## Signed retry

The main case passed native Entry, the pager oracles, and Redundant →
Away → Return with dispatch counts 0/1/1 and independent focus on the
original member. Retirement and exact restoration passed, so its receipt
cleared and the non-main case began. Signed artifact SHA-256:

- Product: `024075642836e59890b84e8daa6952cdc66d727caedc926fc7bc6c40613eec24`
- Fixture: `f8b97c419fb8981500da06fba768ee187785dc2e0cd47840ba7d8755fc15d735`

The non-main refusal exposed a product defect. After the fullscreen
request and before the first proved native entry, the product reported
the exact member as AX-absent but CG-owned (`covering=1`, `detached=0`,
`retained=not-attempted`). The product was still applying the
windowed Desktop on that output. This order concerns recorded proofs,
not the unobserved instant of the native transition.

`runtime_native.rs` emits the absence report before applying the
observation; it reports a detached SID only when the fresh singleton
is recognized by the current context. `native_tile_backend.rs`
initializes retained proof to `NotAttempted`. Without detached proof
or a valid hidden Desktop home, `runtime_core.rs` drops stale homing
while retaining the CG-owned lifetime. Both outputs held and the pager
went from two occupied Desktops to zero occupied and nine unknown.
The product queued zero frames or operations and issued no focus
change. A later complete exact-member observation identified the
detached surface and recovered the same logical Home.

Why Main avoided this ordering is still open. The later apply cannot
erase the early report under the strict whole-tail M1 context rule.
Non-main acceptance is blocked on the product fix; no non-main selection
or trailing reuse ran. Both cases proved zero member writes through
clean shutdown, retired their fullscreen Space, and restored the
original ordered Space rows, currents, and pointer. The non-main
receipt was archived with its evidence: the cause was diagnosed, but the
transition defect remains open.
