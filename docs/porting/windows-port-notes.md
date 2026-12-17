# Windows port notes (world contract v4)

Status (2026-12-02): the Windows adapter (`crates/tiler-windows`) runs on the
normative [v4 world contract](world-contract.md) on `main` (typed in-process
route, `warp: true`, `sharedNativeRoster: false`). Remaining pre-0.1 work
(`WM_INPUT`/`OpenProcess` gaming P0, `SendInput(0xE8)` policy alignment,
`SWP_ASYNCWINDOWPOS` non-blocking moves, spike/legacy harness deletion, unified
`omnitiler-settings`, sleep/wake/lock recovery, Inno/`winget`/SignPath
packaging, and the risk-based physical + gaming battery) is tracked in
[backlog.md](../backlog.md) and [Windows decisions](../decisions/windows.md).
The pre-port inventory below is retained as native Win32 API and handshake
reference only.

## V4 native coordinate normalization

- PMv2 reads use native physical pixels. Windows reports each output's
  effective DPI / 96; core applies the scale once, then rounds nearest,
  halves toward positive infinity. See the
  [scale rule](world-contract.md#scale-and-rounding).
- The owner thread maintains an invisible, nonactivating PMv2 observer
  on each output, even without application windows. It resamples after
  DPI, display or settings change notifications.

## Handshake (exact v4 declaration)

- Fixed source-fit values (shape approved 2026-11-02; gates remain):
  `hostOwned`/`equalCount`/`birthClear` = `false` (G2 retirement and
  native-creation correlation inapplicable); `nativeSelectorScope` =
  `per-output`, ignored without `hostOwned`; `windowSuppression` =
  `true` (durable hide/reveal plus watcher; per-window gates can
  refuse); `maximize`/`fullscreen`/`above`/`warp` = `true` (mechanisms
  exist, not per-window authorization or completed R12 recovery);
  `nativeSticky` = `false` (W3: no native sticky; logical sticky
  composes through suppression); `tiledFloatTransfer` = `false`
  (correct polarity for the no-remap route).
- Required `sharedNativeRoster:false` (User 2026-11-11): Windows uses the
  tiler-owned workspace route, not a shared native identity roster. Include the
  key in the v4 port's exact handshake and update strict readers; old readers
  reject amended handshakes until updated. The field is independent of
  `equalCount` and `nativeSelectorScope`. Current connection vectors live in
  `test-fixtures/world-wire/v4-active`; historical bytes remain unchanged.
- `unavailableFacts`, in `FactName` catalog order
  ([catalog](world-contract.md#neutral-classification-vocabulary-and-applicability)):
  `managed,acceptsInput,transient,modal,below,role,appId,title,activationPolicy,layer`.
  No producer on the reviewed production route; `appId`/`title` are
  listed until readers exist (W4 supplies `executable` separately). `class`
  is read; `processId` has a producer. Supported-but-unreadable stays
  `null`, never a permanent unavailable declaration.
- `applicationIdentity` must carry separate nullable own
  `appId/executable/processId`, with executable normalized by slash
  replacement plus ASCII lowercase (`lifecycle.rs`, `native.rs`).
  Window process IDs need lifetime-bound wire tokens, not raw PID reuse.
  Same executable in another process does not exclude its windows.

## Current Windows inventory (port or delete)

- `tiling_sys/world_capture.rs`, `tiling_sys/observe.rs`: keep capture
  (DWM extended frame, iconic/zoom/cloak, captionless full-monitor
  coverage, style/exstyle, bounded `WM_GETMINMAXINFO` hints);
  re-target to v4 raw facts. Drop projected negatives
  (elevated-filter `elevated:false`, unchecked style reads,
  `HWND_BOTTOM`-as-below, `GetParent`-as-parent).
- `tiling_sys/world_native_ops.rs`, `tiling_sys/world_native_frame.rs`: apply
  core-decided booleans with raw immediate pre/post; delete
  toggle/continuation verdicts and local logical-view membership
  (replaced by visibility authority).
- `tiling_sys/world_sequencer.rs`: handshake lifetime/gen, move
  settings/capabilities out of reports. Cursor, hit-test, close and
  gesture sources stay separate from command selection.
- `tiling/classification.rs`, `tiling_sys/shell.rs`: delete
  adapter-side policy (dialog/shell gates, owned-dialog exemptions).
  Settings is ordinary; only native process identity excludes
  own-process UI
  ([amendment](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#own-process-identity-amendment)).
- `product_hide/sys/`: keep hide-commit-before-`ShowWindowAsync` plus
  dead-owner ledger; v4 needs a new executor (batched nonactivating
  shows, one-shot focus, cross-output hide barrier, `LastWrite`).

## Report rows and raw facts

- `WindowFact`: `win/out/rect/fullscreen/maximized/minimized/hints`
  fit sources; `hostHidden` reads cloak; `type` maps `#32770` to
  dialog. Available neutral inputs: token integrity (`privileged`),
  `WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW`, `GW_OWNER` (bound only to
  verified lifetimes), `WS_THICKFRAME`, `WS_EX_TOPMOST`. `GW_OWNER`
  never proves `transient`/`modal`; `IsWindowEnabled` never proves
  keyboard preference.
- `focused`/`foregroundOut`: v4 needs independently captured neutral
  foreground facts/output incl. unmanaged subjects; token-resolved
  `focused` infers false on filtered subjects.
- `screens`: PMv2 full/work, `complete`, per-output scale, one optional
  report-level `primary` (primary-first order). `identity` is nullable
  QDC/SetupAPI metadata (see below).
- Envelope: `obs` advances synchronously on every invalidating event;
  `reqSeq` monotonic per lifetime; readiness latches only after
  accepted initial settings plus a complete usable report.

## Desired-row application lanes

- Frame/member/clear lanes fit mechanically; keep separate, drop local
  view-attempt/member receipt producers (`applied_homing` is the
  adapter's own association, not native evidence).
- `visibility`: executor retains spent lifetime/`visibility.rev`/
  target; fallback hides only on core `visibility.fallback:true`.
- `state`: core booleans with `StateAttempt` pre/post; sticky emits no
  native target/attempt/fact (W3). `warpRequest`: core retains one
  bounded request; `SetCursorPos`, raw-input pointer-activity witness,
  and `warpSpent` reporting remain adapter work, with `warp:false` today
  so a non-null request must never reach Windows.
- No `switch-view`/`operation` wrappers or nested drag/pointer routes.
  `RendererInput` carries the exact drawn row; core judges staleness.

## Visibility and arrival (W2)

- Shape approved 2026-11-02: exclusive native/output `ArrivalBracket`
  arms. Without `hostOwned`, core compares retained logical home plus
  bracketed observed output/frame/visibility/lifetime/tag evidence to
  the frozen target; `null` is well-shaped but never proves readiness.
- Source-reading: hidden windows stay readable after exact-claim proof
  (`tiling_sys/observe.rs`, `product_hide/sys/mod.rs`);
  hide commits before native calls, so the route fits suppression.
  Production cross-output arrival is unverified.
- Measured (standalone, not product acceptance): one hidden move
  `(+60,+40)` px without reveal, then fresh-recoverer restore
  ([hide-loss](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#5-hide-cloak-and-hidden-arrival-w2)).
- Measured with qualifications: [cross-output hidden move/reveal and
  fresh crash recovery](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#follow-up-w2-cross-output-hidden-arrival-2026-11-03).
  Hidden B read DPI 96 and normal reveal stayed on B; recovery restored
  A's saved preimage, not B's frozen target. The probe compared outer
  geometry, not the production DWM frame; its local comparator and
  single visible B read are not an ArrivalBracket. Full B bracketing,
  per-stage evidence, hidden DPI-message timing and recovery safety
  gaps remain unverified. Do not replay the parked harness as accepted
  recovery tooling.

## State and persistent above (W1, K3)

- V4 floating-workspace rows publish `floating:true` with empty `float_origin`,
  no tile allocation and unchanged authority/holds. Audit these existing
  `crates/tiler-windows/src/tiling_sys/` readers during the port:
  - `world_reads.rs:218` float-token classification and `admission.rs:35` D2
    ordinary/tiled pin: scope classification must not become retained explicit
    float intent or reclassify retained admission on retile.
  - `world_native_ops.rs` (`migration_arrival_proven`) arrival proof and
    `directional_resolution.rs:85,101`: the float branch skips tiled frame
    checks; preserve output/home evidence and use v4 arrival brackets, never
    treat the bit or untouched authority as proof or frame-write permission.
  - `world_sequencer.rs:946` cross-output float transfer gate and the float
    consumers in `capacity_floats.rs`/`world_tick.rs`: verify scope-only and
    placement-bearing floats, minimized recovery and toggle-back to tiled
    without retaining a false per-window override.
  Adapter changes and native verification remain port work;
  [decision](../decisions/workspaces.md#per-workspace-tiling-floating-and-bindings).
- Approved 2026-11-02, option c (union) plus capacity: every float
  (automatic, explicit float/sticky, capacity, workspace-mode even
  with no tiles) acquires supported persistent above under one
  core-owned latch; durable preimages required; preowned above/below
  untouched; fullscreen-game safety wins.
- Source-reading: explicit tiled-to-float acquires `TOPMOST`
  nonactivating unless preowned (`tiling_sys/float_toggle.rs`); release lowers
  only owned bands under fresh identity gates. Automatic/capacity and
  sticky-on-float do no topmost work today.
- Measured (standalone): forced-loss topmost/hide preimages survived
  real writer loss, restored by a fresh recoverer; preowned zero-write
  and external-clear marker-only restore observed
  ([W1/R12](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#2-topmost-after-owner-loss-w1r12)).

## Recoverable preimages and storage (R12)

- Rule ([recovery](world-contract.md#freshness-and-recovery)): persist
  original native state atomically before hide/chrome/topmost/sticky
  writes, in a lifetime-bound slot outliving the tiler; restore only
  verified leftovers. Failed preimage disables only that property.
- Source-reading: hide ledger stores identity plus show preimage;
  watcher binds the exact owner (`product_hide/sys/watcher.rs`).
  Fullscreen already stores inert style/max/frame (`tiling_sys/fullscreen.rs`),
  but the watcher does not consume them; float topmost preimage is
  runtime-only (`tiling_sys/run_loop.rs`). Recovery and chrome adoption are port
  gates.
- Measured: inert scalar survival; 422 HWNDs created/closed, zero
  full-value repeats (not a no-reuse proof); changed-HWND stale-record
  refusal. Publication interruption, opaque atomicity and product
  restart adoption stay open. See [storage results](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#3-hwnd-reuse-and-restart-surviving-storage).

## Fullscreen baseline (R14)

- Rule ([state](world-contract.md#window-state-policy)): neutral exit
  needs known exitability; unknown stays untouched; app-owned exits
  refused per baseline case. No `Alt+Enter` synthesis.
- Windows records an exact-lifetime adoption baseline for ordinary
  windowed members. It is evidence independent of the project-owned
  marker and the R12 write preimage. Project-owned exit requires
  chrome, show state and settled outer geometry before retirement.
- The fixture exercises normal decorated floating restore and confirms
  app-owned refusal without a native write. App-owned, already
  fullscreen at adoption, and exclusive cases remain refused. The
  [real-app restoration matrix](../changes/windows-fullscreen-exit-baseline.md#per-case-live-check-matrix)
  is user-owned.

## Opaque intent records and storage

- Core defines/decides; adapter stores/returns `data` (<=1024 bytes)
  unchanged in a lifetime-bound slot, atomically before dependent
  writes, with restart-verifiable binding
  ([rule](world-contract.md#opaque-intent-storage)).
- Windows stores the two independent `IntentData` v1 choices in one packed
  `OmniTiler.IntentSlot.v2` property. Each choice is `null`, `false`, or `true`;
  all nine states round-trip, with both choices absent represented by no
  property. Reads and writes prove the HWND's PID, process creation and
  stored member tag; legacy per-choice properties are not read.
- If `IntentData` expands beyond v1, replace the packed representation with
  an adapter-owned atomic external slot keyed by the same exact lifetime.
  Store and return the opaque string unchanged, bounded to 1024 UTF-8 bytes.
  Never key by title or PID alone or store a pointer into the exiting process.

## Output identity matching

- The core prefers the manufacturer/model/serial triple and uses the
  connector for unreadable or duplicated triples; ambiguity holds
  ([rule](world-contract.md#screenreport)). Windows supplies a normalized
  monitor device instance ID from QDC target discovery and SetupAPI,
  not the volatile adapter LUID or runtime display index.
- Offline cases cover identical serial-less monitors, normalization
  across spelling changes and ambiguity. The fixture-only
  `scripts/windows-output-dpi-proof.ps1 -Live` compares accepted output
  rows at empty startup against independent PMv2 reads; it does not
  change scale or disconnect a display. Physical scale changes,
  identical-monitor reconnect and port moves remain user-owned. See
  [prior standalone measurements](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#physical-check-series-closing-summary).

## Border and K5 witness

- Rule ([presentation](world-contract.md#presentation-and-renderer-input)):
  apply the accepted descriptor to the live frame through native frame
  events. `FrameWitness` must join subject to the
  capture/invalidation chain; unknown/stale suppresses paint narrowly.
  Delay/coincidence/event names are not witnesses. K5 keeps its
  phase-2 proof gate.
- Source-reading: WinEvents cover show/hide/location/move-size edges;
  current border posts absolute geometry with tag/PID/creation. The
  capture-obs/event/render join is not implemented; callbacks bump
  only a visibility generation, not world `obs`
  (`tiling_sys/observe.rs`, `tiling_sys/world_capture.rs`,
  `tiling_sys/render_bridge.rs`, `render_handoff.rs`, `render_pump/render_core.rs`).
- Measured (standalone): synthetic drag changed the DWM frame; one
  inward resize shrank outer/DWM 160x100 px; transitions bracketed at
  150 ms tolerance. No witness join or physical-drag acceptance. See
  [K5 results](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#4-border-tracking-and-winevent-coverage-k5).

### Operator-run drag preview

Build the Windows owner and live fixture, then run from the repository root:

```powershell
pwsh -NoProfile -File scripts/windows-phase2-drag-preview-proof.ps1 -Live
```

Follow the two prompts to drag the fixture window by its title bar over
the other fixture. The harness joins the live gesture ID to the preview
and renderer acknowledgement, checks that the preview stays hidden during
owner suspension, and checks for a fresh gesture ID after resume.
It does not synthesize input. The specific
`presentation.suspended_output` reply-field gate is covered by
`suspended_output_hides_preview_without_painting`; owner suspend/resume
alone does not prove that reply-field path.

## Phase-4 port gates

- Keep the eight original scenario gates distinct from the native
  legs proven in the [Phase 2 review](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase4-windows-port.md#phase-2-windows-review-verification).
  Fixture runs cover crash recovery, next-start adoption, empty-output
  scale readback and exact decorated fullscreen restore. K5 causal
  witness and eligibility-event coverage, actual HWND reuse, physical
  identical-monitor reconnect, live scale changes and real-app fullscreen
  exits remain separate gates.
- `hostOwned:false` exempts native removal/creation gates;
  core `exist:false` is sole removal authority.
- Conformance: exact v4 fixtures in `test-fixtures/world-wire/v4/`;
  codec/generator comparison and adapter acceptance must agree before
  merge. Static checks are not native/recovery/renderer acceptance.

## Additional unverified implementation obligations

- Untagged foreground capture must not mint continuity from HWND/PID
  alone. Unknown/unbound lifetime stays empty or nullable as specified;
  do not synthesize negative foreground facts from admission filtering.
- Elevated-denial measurements discarded DWM failure HRESULTs and did
  not prove independent restoration. Keep those [gaps](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-v4-native-evidence.md#elevated-fixed-harness-matrix-measured-with-acceptance-limitations)
  open; per-window denial never adds an `unavailableFacts` entry.
- Non-normal show-state suppression recovery remains unmeasured.
  Per-window recoverability gates must refuse unsupported cases, not
  change the lifetime's hard capability declaration.

## Build, check and gate commands

- Toolchain per [windows-dev-environment](../windows-dev-environment.md);
  CLI/Rust via root `mise.toml`; user owns installs. Run
  `cargo test -p tiler-windows --lib`, `cargo test -p tiler-windows --tests
  --no-fail-fast`, `cargo test -p tiler-live-fixture` and
  `cargo clippy -p tiler-windows -p tiler-live-fixture --all-targets --no-deps -- -D warnings`.
- Live work under [live-windows-testing](../live-windows-testing.md),
  fixture-first, scoped fixture only. No production tiler,
  registry/policy, interception or crash probes in this note.
- Core-only gates stay host-independent; settlement/recovery/paint
  evidence is separate from codec acceptance.

## Windows Settings

Settings is an ordinary resizable application window. Its native sizing
tracks are not pinned; the tab and controls follow the resized client area.
`scripts/windows-settings-resize-proof.ps1 -Live` checks distinct native
tracks, outer and tab geometry after a programmatic resize, and unchanged
settings bytes after closing the owned process.

## Fixture controls

- All Windows command-file receivers cap reads at 64 KiB. Typed request
  bodies reject unknown fields, and all receivers reject oversized or
  non-UTF-8 bodies without logging them. These checks do not change the
  same-user endpoint or exact-owner model.
- On Windows, fixture `send` and the native probe take the per-run scope
  nonce from `TILER_LIVE_FIXTURE_NONCE`. Do not repeat it in payloads on
  the command line.

## Diagnostics

Routine appends to an owner run log stop at 16 MiB. Oversized rows
are replaced with a bounded omission marker; a final cap marker
preserves line offsets without rotating the log. Sanitized panic rows
have a separate lock-free append lane with a per-write headroom check.
Detailed accepted-apply and native correlation rows remain trace-gated.

## Material rough edges (no behavior change selected)

- Projected `WindowFact`s, not raw safety facts; `#32770`-to-dialog
  normalization stays adapter mechanics; shell/XAML checks stay core
  policy, not fact verdicts.
- Synthetic drag/resize never substitutes for physical input, focus
  arrival or shell acceptance.
