# world-wire v4-active family

Active handshake/scenario family carrying the required `sharedNativeRoster`
capability. Frozen `../v4` is read-only history; this family is the current
conformance target.

- Source of truth: `manifest.json` in this directory. Unchanged vectors are
  referenced by relative `../v4/...` paths, not copied.
- Current `WorldReport` vectors and the evaluator transcript carry
  `focusChanges:null`: these profiles are snapshot-only. Accepted canonical
  vectors were recorded through the strict report encoder. Reject vectors
  retain the manifest's counterfactual mutation and verdict.
- `messages/report-primary-only.json` is the D5.2 primary-only canonical
  snapshot: primary `out-a` carries two distinguishable native rows while
  static secondary `out-b` carries one stable native row, `pointerActivity`
  is `null`, and the vector carries no command. Pair it with
  `handshake-primary-only` (`nonOverlayPager:true`,
  `detachedFullscreenView:false`, `warp:true`).
- Changed bytes (generated with the real strict `encode_handshake_request`
  from typed requests, never string-patched):
  - `messages/handshake-*.json` (9 valid requests). `sharedNativeRoster`
    is explicit fixture data, not an implication of `hostOwned`.
    `handshake-native` (true) and `handshake-emulated` (false) cover both
    values. `handshake-primary-only` covers the D5.2 selector with
    `nonOverlayPager:true`, `detachedFullscreenView:false`, and `warp:true`.
  - `messages/invalid-handshake-shared-roster-{missing,type,unknown}.json`
    (reject-wire negatives for the new key: shape on omission, type on
    wrong-type string, shape on unknown extra key alongside a valid new key).
  - `scenarios/raw-attempt-settlement.json`,
    `scenarios/bootstrap-settings.json`, `scenarios/raw-fact-availability.json`,
    `scenarios/executable-identity.json`, `scenarios/native-domain.json`,
    `scenarios/window-state.json`, `scenarios/linked-selectors-warp.json`,
    `scenarios/persistent-above.json`,
    `scenarios/visibility-order-failure.json` and
    `scenarios/visibility-cross-output-supersession.json`: handshake inputs
    regenerated via the encoder with explicit `sharedNativeRoster: false`.
    These are generic pre-amendment host profiles (including `hostOwned: true`
    vectors in `native-domain` and `linked-selectors-warp`), so `false`
    preserves their authored independent-roster semantics; none of them
    targets the shared roster, and no outcome assertion changes. Every step
    assertion is unchanged (each scenario diff is only the inserted key
    lines, one per handshake). Capability values are explicit fixture data,
    never inferred from `hostOwned` (macOS `hostOwned` output-local Spaces
    vectors are `sharedNativeRoster: false`; only the KDE shared-native
    message profiles listed above carry `true`).
- Historical frozen v4 handshakes (no `sharedNativeRoster`) explicitly reject
  under the new strict shape; see the frozen-rejection test in
  `crates/tiler-protocol/src/connection_protocol/tests.rs`.
- Settings witnesses and inputs (anchor-fallback and no-space-result removal): five standalone
  messages (`messages/settings-defaults.json`,
  `messages/settings-alternatives.json`, `messages/settings-third-arms.json`,
  `messages/settings-invalid-fields.json`, `messages/settings-restart-only.json`),
  the Settings steps in the ten `scenarios/*.json` files, and the
  `DiscoverWorld` Settings lines in
  `crates/tiler-protocol/tests/data/world_eval_v4.jsonl` are recorded from
  explicit typed `SettingsRequest` cases through `encode_settings` (never
  read from old bytes or key-patched). `manifest.json` points those five
  active witnesses to `messages/settings-*.json` instead of frozen `../v4`
  (frozen `../v4` is untouched). Reproduction route:
  `crates/tiler-protocol/tests/connection_settings_v4_record.rs` asserts exact byte
  equality in normal mode and re-records under
  `UPDATE_SETTINGS_V4_FIXTURES=1`.
- Reply witnesses (100 WorldReply: 75 valid-wire, 25 reject-wire) are
  typed schema witnesses (not engine-produced behavioral evidence) recorded
  from explicit typed Rust values through the genuine strict reply encoder
  (`encode_reply_v4`, never decoded from old fixture replies or string-patched):
  - The 75 valid-wire witnesses plus the 5 handshake-contextual rejects
    (`invalid-above-unsupported`, `invalid-warp-unsupported`,
    `invalid-sticky-native-free-target`, `invalid-pager-detached-unsupported`,
    `invalid-focus-clear-unsupported`) start as explicit typed
    `DecodedReplyV4` values in
    `crates/tiler-protocol/tests/active_reply_v4_record/valid_cases.rs`
    and round-trip strictly through `decode_reply_v4`.
  - The 20 context-free rejects are deliberate mutations of freshly encoded
    typed witnesses at the manifest `invalid.pointer` in
    `crates/tiler-protocol/tests/active_reply_v4_record/invalid_cases.rs`,
    preserving the manifest exact kind/message and single-pointer
    counterfactual-repair oracle (copying the source witness value at that
    pointer back restores the source and decodes).
    `invalid-above-unsupported` shares wire bytes with `reply-above-true`
    (contextual only); the warp, sticky and clear-focus rejects decode
    context-free and refuse only under their declared handshake capabilities.
  - Under the in-place `dragPreview` / `result`-removal amendment,
    `WorldReplyV4` carries required nullable `dragPreview` (`DragPreviewV4`)
    and removes `result` (and `CommandResult::DragPreview`). Compared to the
    untouched frozen `../v4` census (138 WorldReply: 113 valid-wire, 25
    reject-wire), 44 `result`-only/legacy witnesses are retired from the
    active census (16 directional outcomes + 5 causes + 17 rejected + 2
    result-only + 4 invalid, plus 3 redundant `dragPreview`-null spot checks
    dropped with retired files), while the row witnesses
    `reply-result-float-placed` and `reply-result-maximize` remain. Requester
    typed outcomes and strict `dragPreview` tests remain; scenario exact
    rejection proof is in
    `crates/tiler-protocol/tests/raw_attempt_settlement_v4.rs`
    (`window_state_preserves_exact_issuing_settlement_rejections`).
  - Reproduction route: `crates/tiler-protocol/tests/active_reply_v4_record.rs`
    verifies committed `messages/*.json` bytes against the same typed
    producers in normal mode, and writes only local active `WorldReply`
    messages under `UPDATE_ACTIVE_REPLY_V4_FIXTURES=1 cargo test -q -p tiler-core -p tiler-protocol -p tiler-broker -- --skip workspace_unsafe_posture`.
    Combined active-reply, visibility, retained-intent, and settings recording runs with:
    `UPDATE_ACTIVE_REPLY_V4_FIXTURES=1 UPDATE_VISIBILITY_V4_FIXTURES=1 UPDATE_INTENT_RETAINED_FIXTURE=1 UPDATE_SETTINGS_V4_FIXTURES=1 cargo test -q -p tiler-core -p tiler-protocol -p tiler-broker -- --skip workspace_unsafe_posture`
    (existing visibility (`visibility_engine_record.rs`, shared real-engine
    producer) and intent (`intent_retained_record.rs`) recorders remain
    separate genuine `WorldEngine` producers; update-enabled reuse in
    `raw_attempt` consumer avoids ordering).
  - Frozen `../v4` reply bytes are untouched history. The retired
    `raise`/`stack` effect shapes refuse as unknown values; their former
    valid-wire witnesses and effect-lane reject derivatives are retired
    from the active census (negative coverage for the retired kinds is
    pinned by the codec unit test).
- Visibility adapter replies (the four `visibility-order-failure` adapter
  steps and the six `visibility-cross-output-supersession` adapter steps)
  are genuine `WorldEngine` products: each step input is the scenario base
  report driven through `handle_report_v4_for_test` with the scripted
  command series, then encoded with the genuine strict reply codec
  (`decode_reply_v4` then `encode_reply_v4`, never string-patched).
  Reproduction route: `crates/tiler-protocol/tests/visibility_engine_record.rs`
  reads the scenario base inputs manifest-relative and asserts the fresh
  engine bytes equal the committed step messages, with the scripted
  focus/visibility oracles held. The scenario chains use commandless and
  selection dummy requests plus view flip-flops to advance visibility
  revisions; only the final reply per adapter step is kept. Selection-backed focuses
  carry a real `afterShown` dependency; focuses minted on the
  already-selected view are genuinely bare (`afterShown` null) and stay
  gated on the explicit-cause plus command-sequence coupling, output-arm
  arrival brackets and foreground equality. The `fallback: true` hide path
  is pinned by the `visibility_driver_fallback_true_consumer_edge` unit
  test (genuine codec round-trip of the no-focus hide reply) rather than
  by scenario bytes.
  Opt-in re-recording replaces those adapter messages from fresh engine
  products, preserving the scenario inputs and assertions:
  `UPDATE_VISIBILITY_V4_FIXTURES=1 cargo test -q -p tiler-core -p tiler-protocol -p tiler-broker -- --skip workspace_unsafe_posture`.
  Normal mode verifies the committed messages against the same producers.
- Retained intent-desire amendment: the required `intentWrites` lane is now
  `intentDesired` (typed `IntentDesire`, unique by `win`, opaque canonical
  string or null, no alias). The 97 active reply witnesses are recorded by
  the typed schema recorder (`active_reply_v4_record.rs`), while the ten
  embedded scenario adapter replies are recorded by the genuine engine
  visibility producer (`visibility_engine_record.rs`). Scenario jq assertions
  now read `.output.message.intentDesired`. Frozen `../v4` bytes are untouched.
- Retained intent journey (`scenarios/intent-retained-journey.json`): the
  save, two skipped commandless retained publications, proven-refusal null
  clear and retained clear are genuine `WorldEngine` products: each step
  input is a v4 report driven through `handle_report` on
  `WorldEngine::new_test_bound` (native sticky setup, base v4
  `report-intent-float` rebound to `adapter-1`/`gen-1`), then encoded with
  the genuine strict reply codec (`decode_reply_v4` then `encode_reply_v4`,
  never string-patched). The refused proof stamps the genuine save reply's
  own `state_revision`. Reproduction route:
  `crates/tiler-protocol/tests/intent_retained_record.rs` replays the
  recorded report wires on a fresh engine and asserts the fresh bytes equal
  the committed reply bytes exactly, with the retained-map oracles held
  (publication never drains, clear retained again after rollback, typed
  core rows unique by `win` with no aliases).
  Normal tests require the committed file and never create it. Explicit
  re-recording uses `UPDATE_INTENT_RETAINED_FIXTURE=1` with the full permitted
  Rust suite; its producer validates the same transition and byte-count oracles
  before writing.
- Renderer proof (`scenarios/renderer-proof.json`): host-neutral broker-lane
  conformance for the optional per-command `rendererInput` proof on both the
  inline and queued command lanes. Each lane carries three entries with
  distinct actions: a valid publication proof, no proof, and a
  future-revision proof (`999999999`, deliberately unattainable). Live proof
  references (publication presentation revision, window home `out`/`ws`)
  resolve from the latest actually published broker reply, never from
  invented state; frozen files are untouched. Reproduction route:
  `kwin/tests/world-renderer-proof-conformance.test.ts` drives the case
  through the shared TS request builders (`buildQueueRequest`,
  `encodeInlineCommands`, capture/handshake/settings builders) and the
  genuine Rust `broker_world_eval` lane, asserting the stale proof refuses
  only its own entry/position (`stale-render-target`) while the valid and
  proofless entries perform their writes (maximize result, retained
  `focusRequest`). Broker conformance only; no native behavior is claimed.
