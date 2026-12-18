# Windows

### State-centric v4 visibility
- Decision: visibility is per-window desired state (`shown` plus authority) and truthful per-window facts with generic last-write fact. Core owns policy/composition, switch targets, verdicts and completion; correlation only for focus grants. Normative apply is arrive, focus, depart, at most one write per window lifetime/revision/target and no automatic retry. Across outputs, hides wait for outstanding arrival-ready focus from same/earlier revision. v4 carries property-tagged last-write; frame/member attempt lanes migrate separately.
- Why: make core/platform responsibilities intentional and noncompeting.
- Rejected: 2026-10-28 platform-reconciles/model A and 2026-10-29 core-minted work/group IDs and typed lifecycle rows; later focus-failure outcome and other bump-shape decisions stand.
- Assumes / revisit if: follow the [coordinated v4 authority and migration decision](contract.md#contract-authority-and-v4-migration); accepted older protocol details that were superseded do not revive.
- Status: active, 2026-10-30
- Evidence: [direction](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#state-centric-visibility-direction-2026-10-30), [review](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md).

### Record model
- Decision: register entries use topic headings, no dated sections/indexes; each has Decision, Why, Assumes/revisit if, Status (`active`/`tentative`, date), optional Rejected and link-only Evidence, about 3-8 lines. Replacements edit in place and name replaced choice under Rejected. Principles capture trade-off; mechanisms belong contract/spec/decisions. Adapter guide becomes normative contract, register current-state one-entry-per-topic. Principles format is Intent, Rule, Yields to (`absolute` when applicable), optional Example.
- Why: keep project records separated by purpose and current register current.
- Assumes / revisit if: migration sequence was principles, stale decision entries, register restructure, contract, backlog trim; pending migration steps are not new product behavior.
- Status: active, 2026-10-30
- Evidence: [review M1-M7](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md).

### Switch and intent decisions
- Decision: staged switch is a narrow prototype: batch nonactivating arrivals, prove visible, one-shot focus, prove foreground, then hide departures. Arrival-ready authority applies only explicit workspace selection; existing game/fullscreen/unreadable foreground/exact-desktop/final full-view proofs remain, no general bypass. Measure end-to-end and phase latency; regression fails prototype. Failed/unproven staged focus finishes explicitly failed/unproven; account each visibility result, no departure hide under staged authority without foreground proof; only approved fallback hide under fresh gates, else leave visible/blocked. No retry/wait.
- ASSUMPTION: these gates apply to native writes and completion, not command ingress. Explicit workspace selection dispatches even with fullscreen present; it does not grant authority to hide, raise or otherwise change a protected fullscreen window.
- Why: not recorded.
- Assumes / revisit if: R2 authority is only for a still-current explicit intent positively proved never claimed/primed/dispatched; retire old id atomically, at most one dispatch, remint/recheck selection-origin/exact-desktop proof. Use only if visible-proof wait crosses revisions; stop if hard to prove, broader changes needed, or side effects. Unknown-foreground A/B remains deferred pending prototype and physical Alt-Tab SWITCHEND capture.
- Status: active, 2026-10-28
- Evidence: [switch design](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md).

### Windows decision set
- Decision: sticky-off rehomes via core-owned intent resolving output current workspace at execution; explicit `Send` unchanged and KDE/macOS should use same pattern. Synthetic shortcuts for tests require opt-in startup flag and fixture scope; never target non-fixture/agent terminal. Tabbed stacks alone are major Tier 1 feature deferred from 0.1; minimize post-0.1 protocol churn.
- Why: not recorded.
- Assumes / revisit if: compare KDE/macOS sticky path; physical burst baseline follows staged switch. Batch-local selection coalescing dispatches all eligible numbered/trailing/previous/relative commands in order and renders survivor under fresh gates; sends flush selection; superseded catch-up core-only before one dispatch, no render/retry; fail-closed identity binding. Other intake remains per-command.
- Status: active, 2026-10-28
- Evidence: [output targeting](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/output-targeting-race-audit.md#parked-boundary), [coalescing](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#windows-batch-local-coalescing-outcome-2026-10-28).

### Windows 0.1 release gate
- Decision: Streamline 0.1 physical sign-off to the [cross-platform risk-based physical battery](platforms.md#risk-based-physical-acceptance-gate-01) (User 2026-12-02, D8.2, extending KDE's D2.3 pattern): mandatory Gaming Legs G1-G4 (`WGM-04`), sleep/wake/lock (`WLC-02/03`), multi-output/hotplug/mixed-DPI/Explorer restart (`W2M-*`), visual/border/underlay/drag feel, `omnitiler-settings` + physical shortcuts, and installed lifecycle (`WDS-15`: Inno install -> autostart -> in-place upgrade over running daemon -> uninstall+restore). Offline tests and `tiler-live-fixture` cover remaining combinatorics (superseding the full 45 M + WX1-WX8 manual checklist). Only Authentic Win+G/Win+F11 exact-chord containment remains a listed limitation.
- Why: concentrates physical verification on real OS/driver/gaming/lifecycle risk rather than manually repeating combinatorics already covered offline and by fixtures.
- Rejected: requiring all 45 M + WX1-WX8 manual runs before 0.1.
- Assumes / revisit if: offline conformance and fixture suites stay green; Gaming Legs G1-G4 remain `absolute`.
- Status: active, amended User 2026-12-02 (D8.2).
- Evidence: [approved gate](../changes/windows-0.1-gate-proposal.md#user-decisions).

### Windows async window positioning (`SWP_ASYNCWINDOWPOS`)
- Decision: Use `SWP_ASYNCWINDOWPOS` to dispatch all independent window moves in one non-blocking pass on the owner thread, settling final geometry via `EVENT_OBJECT_LOCATIONCHANGE` and the next report.
- Why: eliminates serial synchronous `WM_SIZE` waits and hung-application stalls on the Windows owner thread, matching [Efficiency](../principles.md#efficiency).
- Rejected: serial synchronous `SetWindowPos` loops or `DeferWindowPos` blocking across cross-process HWNDs.
- Assumes / revisit if: `EVENT_OBJECT_LOCATIONCHANGE` reliably reports settled frames; revisit if any app class requires a bounded post-dispatch verification read.
- Status: active, User 2026-12-02 (D4.2).

**Amendment (User 2026-12-19):** The [2026-12-18 settlement](../changes/windows-jank-g3.md#windows-geometry-and-visibility-settlement-user-2026-12-18-option-1) supersedes the async positioning choice above: `SWP_ASYNCWINDOWPOS` lacks a completion witness. Keep synchronous `SetWindowPos`, visibility posts and settlement on the owner thread. Keep 16-33 ms as the responsive target, accept the [optimised release fixture baseline](../changes/windows-jank-g3.md#optimised-release-fixture-results-2026-12-19), and defer off-owner actuation past 0.1. Objectionable paused/hung-target visibility stalls or heavy-app visibility-poll stalls in physical G3 or dogfooding may reopen visibility only, with geometry staying on the owner. A standalone design must first prove cross-report retirement and non-blocking owner input and observation service. Reopen geometry only for objectionable hung-target or multi-setter reflow stalls observed in physical testing. Attribute and fix regressions above the baseline before considering any reopen. See the [settlement amendment](../changes/windows-jank-g3.md#windows-settlement-amendment-user-2026-12-19) for the pre-design requirements.

### Windows spike and legacy harness retirement
- Decision: Delete obsolete spikes and legacy dual harnesses (~5,299 LOC): `winarrow`, `cloak` (including private COM `ffi/cloak.rs`), `tiler-test-window` / `test_window` + `ffi/test_window.rs`, legacy `*-proof` dual paths in `run_loop.rs`, dead `ffi/window.rs` `attach_thread_input`, and obsolete Windows PowerShell proof scripts; migrate any remaining `lifecycle.rs` helper test onto `tiler-live-fixture`, move `ffi/pager_trace.rs` (zero `unsafe`) out of `ffi/`, and gate `fake.rs` under `#[cfg(test)]`.
- Why: follows [Simplicity](../principles.md#simplicity) (keep removing dead code and dual paths) and eliminates unneeded private COM/FFI surface.
- Rejected: retaining unreferenced spikes or maintaining dual `tiler-test-window` and `tiler-live-fixture` harnesses.
- Assumes / revisit if: `tiler-live-fixture` covers all live agent legs cleanly.
- Status: active, User 2026-12-02 (D4.3).

### Windows 0.1 distribution, signing and uninstall revert
- Decision: Ship Windows 11 x64 `v0.1.0` via a per-user Inno Setup `.exe` installer on GitHub Releases (static CRT `+crt-static`, pre-upgrade `omnitiler stop` + `restore`, optional `HKCU\...\Run` autostart, and `[UninstallRun]` automatic `omnitiler restore` revert per D8.4), `winget` (`winget-releaser`), and a portable `.zip` (Scoop-ready). Code signing for `v0.1.0` uses Certum Open Source Code Signing (SimplySign Cloud) in GitHub Actions (with local `SimplySign Desktop` + `signtool.exe` fallback), with SignPath.io OSS as a post-0.1 migration option once an initial public release exists. Defer MSIX and Velopack to post-0.1. Pair with the [opt-out passive update check](platforms.md#passive-update-notification-windows-and-macos) (D7.4).
- Why: per-user Inno + `winget` + portable `.zip` is low-friction, needs no elevation, handles safe upgrade/uninstall restoration cleanly, and avoids MSIX virtualization/hook issues; Certum SimplySign Cloud supports individual open-source developers outside the US/Canada without requiring an existing public release.
- Rejected: MSIX, Velopack, unsigned 0.1 Windows releases, pre-release SignPath.io OSS (requires an existing public release), and Azure Artifact Signing (individual Public Trust restricted to US/Canada).
- Assumes / revisit if: Certum Open Source SimplySign verification succeeds in Wave 4; revisit SignPath.io OSS after `v0.1.0` ships; revisit MSIX/Velopack post-0.1 if demand warrants.
- Status: active, User 2026-12-02 (D7.1, D7.4, D8.4); signing route amended User 2026-12-10.

### Accepted protocol and phase-one fences
- Decision: the coordinated v4 decision governs the exact cutover and prohibits a shim/dual decoder. User decision (2026-11-20): independent per-window suppression is required for hosts without host-owned native desktops. Hosts with host-owned desktops (KDE) use native desktop selection and membership with `windowSuppression:false`, per the contract's [visibility and focus ordering](../porting/world-contract.md#visibility-and-focus-ordering). Core-minted work/group IDs, typed lifecycle rows and native known-state flags were later superseded by state-centric visibility; names may simplify before freeze. Phase 1 reuses existing completeness/unknown holds without protocol flags; inventory readability gates host-owned domains only, preserving native-free birth/close; test oracle uses commanded view during switch. Alt-Tab SWITCH capture is diagnostic-only, off by default, enabled only by existing `--trace`; never feeds focus, memory or attribution.
- Why: not recorded.
- Assumes / revisit if: do not revive superseded v4 shapes; capture remains non-authoritative.
- Status: active, 2026-10-29
- Evidence: [switch record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md), [trace capture](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#trace-only-switch-capture-2026-10-29).

### Pager diagnostics and CLI
- Decision: pager drains at most 128 ordered native events with overflow counts and opaque lifecycle tokens; tick/request/revision identify drain context, not causal attribution. Exact-owner automation CLI forms are test controls, not general end-user CLI; Windows verbs move to shared experimental command names.
- Why: not recorded.
- Assumes / revisit if: stale pager source layout after send-follow reopens only if staleness recurs; prior issue fixed, no new policy.
- Status: active, 2026-10-28
- Evidence: [pager decisions](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-pager-workspace-flicker.md#decisions), [CLI record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-send-follow-stay.md).

### Windows owner-thread architecture
- Decision: selected dedicated input and render pumps for latency, stage 1 complete input pump then stage 2 renderer. Input hook and synchronous classifiers share one dedicated input pump; owner retains observation, Engine, foreign/foreground actuation, rendering/services, Mouse Snap SPI and recovery. Immutable whole snapshots cross bounded ordered handoff; callbacks never wait for owner/locks. Publication/application atomic fence refuses fresh stale-policy consumption but retains press verdicts, consumed pairs/repeats and Win-up obligations; one retry generation. Fixed safety slots preserve clear/invalidation under saturation; overflow clears origins/armed windrag while preserving swallowed Up/Cancel, then forces fresh snapshot. Tagged bounded batches preserve classifier queue/terminal guarantees; atomic Esc sequences preserve START/END order; logs on owner.
- Why: latency; no Win+G/Win+F11 containment claim.
- Assumes / revisit if: creation failure refuses pump before hooks; creator-thread install/retry/unhook/readiness/bounded-stop. Missing/unclean stop retains process reservation, forbids overlapping replacement/new recovery authority.
- Status: active, 2026-10-12
- Evidence: [stage 1](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-input-thread.md), [wake correction](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-input-owner-wake.md), [thread contracts](../research/windows-port/owner-threading.md).

### Windows keyboard hook recovery
- Decision: `WH_KEYBOARD_LL` recovery is transition-only: rebind on power, session, and input-desktop landmarks; no periodic polling/rebind and no injection.
- Why: periodic rebind risks dropping held pairs and adds churn; Windows provides no eviction notification on an unchanged desktop.
- Assumes / revisit if: revisit only if physical dogfooding reproduces silent same-desktop eviction despite passing the G3 callback-latency gate, and only with a passive witness clearing G3/privacy/held-input gates.
- Status: active, User 2026-12-17.

### Renderer and completion
- Decision: dedicated renderer creates/pumps/paints/places/destroys border, underlay and preview carriers; owner retains observation, Engine, actuation, services/recovery; input classifiers stay on input pump. Three bounded latest-wins frame slots carry geometry/lifetime; safety watermarks invalidate old Shows. Renderer rechecks fresh identity/foreground/visibility/band/fullscreen and reports applied pixels/proof or unknown, never desired-as-rendered. Immutable versioned overlay-ID snapshots exclude carriers from observation/WinEvents; tagged identities prove lifetime, untagged targets retain process-fenced unproven race.
- Why: not recorded.
- Assumes / revisit if: owned events/handles across threads; ack-only owner turns service outcomes without frame repost. Readiness requires hidden carrier; clean stop requires creator-side destruction and exited thread; missing completion blocks replacement. Finish requires creator-verified hide before fresh owner revalidation/actuation. Hide proof timeout at 500 ms refuses finish without drop/snap-back writes; overlapping pending finish narrowly refuses.
- Status: active, 2026-10-13
- Evidence: [render thread](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-render-thread.md), [Stage 3 acceptance](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-owner-threading-acceptance.md).

### Windows idle and diagnostics
- Decision: input/render waits event/deadline-driven, no fixed exchange quantum; healthy owner blocks on messages, input/render signals, request/settings changes and async completion, with explicit operation deadlines. Modifier-only and saturated recovery have explicit wakes; hide-before-drop retains 500 ms deadline. Request/stop publication atomic; diagnostics add no deadline/reconcile. Preserve visible-pager 2 s topmost-recovery timer for 0.1; native-event replacement only after complete coverage proof. Clean stop requires hook release and finished thread join; cached terminal wait result; retain reservation on missing/unclean completion. Render stop signals its work event. Routine metrics bounded/aggregated on owner existing turns; safety/proof/visibility transitions and failures remain immediate evidence.
  Accepted keyboard/mouse intent batches signal one auto-reset owner event;
  outer owner wait watches it alongside messages while retaining periodic
  fallback. Diagnostics alone do not wake owner. Focus-settle/proof waits
  remain message-only; pending intents do not trigger recursive dispatch/spin
  during foreground settlement. Shared owned-handle lifetime; creation failure
  refuses input-pump startup before hook install. Input transfers callback work
  before blocking and after return; transient transport contention gets bounded
  retry, occupied outboxes resume on owner-drain notification.
- Why: not recorded.
- Assumes / revisit if: no best-effort timer substitute. Native wait diagnostics trace-only; physical chevron/input/preview/game acceptance pending; trace-on idle CPU is not game-cost acceptance.
- Status: active, 2026-10-19
- Evidence: [owner idle](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-owner-event-idle.md), [pager coverage](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-pager-event-coverage.md), [trace volume](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-trace-volume.md).

### Windows focus-follows-cursor motion source
- Decision: Use one off-owner Raw Input witness for focus-follows-cursor and cursor-warp. Register only when either is enabled and fullscreen suspension is inactive; advance the witness generation on every re-registration so missed motion fails safe by cancelling stale warps. Use the same witness for transient drag demand, separate from FFC filtering: arm only on a proved scoped drag `START`; retire on `END`, cancellation, lifetime or scope loss, suspension, or stop. Treat injected Raw Input as pointer activity; the adapter's own `SetCursorPos` does not produce Raw Input.
- Why: preserve cursor-driven focus without a global low-level mouse hook or per-record owner wakeups. Coalesce native hit tests with leading and trailing samples (~4 ms via wait timeout, no Win32 timer or idle timer). Wake for root crossings or the first movement on an unfocused root after the hovered root or foreground changes; core retains all focus policy. Keep border-jitter wakes uncapped until physical measurement shows jank.
- Rejected: retaining `WH_MOUSE_LL`, owner-thread Raw Input, speculative border-jitter caps, and changing the shared v4 contract.
- Assumes / revisit if: native cursor hits and pending motion deliver the expected crossings and same-window recoupling without perceptible border-jitter jank. Verify on a physical desktop.
- Status: active, User 2026-12-04; amended User 2026-12-17 (transient drag demand).

### Post-0.1 KDE threading exploration
- Decision: Windows pumps materially improved performance; KDE currently has no significant jank and threading is not priority. Later explore moving dynamic drag resizing and drag/move/resize interaction into multithreaded Rust, C++/TypeScript thin shims; first research KWin effect/script threading constraints.
- Why: Windows input/render-thread experience.
- Assumes / revisit if: research may change KWin interaction; linked to Push code down and live sibling reflow backlog.
- Status: active, 2026-10-13
- Evidence: [Layering](../principles.md#layering).

### Rust unsafe guardrail
- Decision: workspace unsafe lint forbids unsafe; FFI crates deny and allow only reviewed boundary roots; CI rejects other allows. Minimal safe FFI module over `windows-sys`, split by native responsibility; safe APIs own buffers/callback state/window-handle lifetimes. Cross-thread state uses safe primitives/owned handles; no unsafe Send/Sync, mutable statics, UnsafeCell or cross-thread pointer dereference. The no-`unsafe impl Send`/`Sync` rule applies workspace-wide (every workspace crate, not only Windows FFI) and is enforced mechanically by `crates/tiler-core/tests/unsafe_guardrail.rs` (`cc78ca6f`).
- Why: not recorded.
- Assumes / revisit if: Rust policy/preference order lives in [Rust and Memory Safety](../principles.md#rust-and-memory-safety). Linux planner, core/protocol roots and tests forbid unsafe; Windows FFI root alone allows; Windows/macOS/KWin effect boundaries allow reviewed roots. No change to existing KWin ABI modules except lint attributes. If a future host FFI type genuinely must cross threads and cannot be wrapped in a safe owned handle (`OwnedHandle`, `Retained`, channel, or thread-owned handle table), revisit by adding a reviewed allowlist entry rather than weakening the gate.
- Status: active, 2026-10-13; amended User 2026-12-17 (workspace-wide Send/Sync ban).
- Evidence: [Windows FFI](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-unsafe-ffi-consolidation.md), [Linux planner](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/linux-planner-unsafe-guardrail.md), [render thread](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-render-thread.md).

### Multi-output foundation
- Decision: pre-v2 candidate-Engine transaction published retained state/membership only after fresh topology, geometry readback and arrival; empty-destination drops also need source reflow; refusal retains logical membership; partial native writes converge by observation, never replay. Current v2 publishes desired mapping/actionable destination before arrival; settlement requires observed receipts (readback, affinity, membership, view/refill), not desired slot/setter success. Verified transfer stands if later foreground actuation fails, reported as focus failure; no workspace switch/hide.
- Why: not recorded.
- Assumes / revisit if: existing shared selection/pointer outcomes authoritative; domain-scoped hover and occupied two-domain drag add no planner wire fields; physical matrix remains pending.
- Status: active, 2026-10-24
- Evidence: [core world model](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/core-world-model-rearchitecture.md#stage-3a-accepted-outcome-2026-10-22), [foundation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-multi-output-foundation.md).

### Windows multi-output refinements
- Decision: migration remaps fullscreen/float nonactivating/move-only; maximized/minimized preserve restore rectangle/show state. DPI transition invalidates adapter placement basis, not physical allocation; fresh insets/rebase once per apply then exact arrival verification, further transitions/refused corrections await native-event reconciliation, not permanent clamp pins. Keep transfer fences and stable-DPI clamp handling. Directional/send-output CLI invoke exact-owner production handlers with proof/safety fences; queue acceptance is not completion/physical proof. Taskbar anchor revalidation event-driven, no secondary timer. Keep disabled fail-closed legacy input-driver stages; containment is not live-fixture proof. T2 staged-clone refusal is adapter-only/test-only/unwired; redo migration under core-owned world model, not narrow migration-authority capability.
- Why: not recorded.
- Assumes / revisit if: real-game incremental cost and native physical topology matrix remain pending.
- Status: active, 2026-10-20
- Evidence: [dual-output follow-up](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-dual-output-live.md#cross-dpi-placement-follow-up-2026-10-20), [taskbar anchor](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-dual-output-live.md#secondary-pager-restart-correction), [T2 proof](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-full-world-state-replies.md#t2-offline-staged-transaction-2026-10-20).

### Accepted v4 port direction
- Decision: Accept T1-T7: fix Windows `SW_HIDE` capture rather than change shared minimized-target ordering; retain fresh, non-held `MemberDisposition::AlreadyAtTarget`; fail closed when the logical view is unknown; use checked native reads for suppressed windows; advertise `above` and `warp` on the proved actuator paths; use typed `WorldEngine` connection calls; and cancel retained warp on a newer focus decision for another lifetime or newer/unknown pointer activity.
- Why: eliminates symptom-patching across core and Windows, keeps capability claims truthful, and avoids wasted churn while finishing the Windows v4 port.
- Rejected: keeping unapproved core minimize-restore ordering to mask a Windows `host_hidden` bug; inventing a second pre-proven receipt type; failing open on unknown logical view; advertising unactuated capabilities.
- Assumes / revisit if: genuine minimized-target restore ordering needs a `reference-outcomes.md` row, or Windows gains a verified producer for a currently unavailable fact. Focus stays snapshot-only (`focusChanges: null`); the current `unavailableFacts` declaration is unchanged.
- Status: active, 2026-11-26
- Evidence: [Accepted T1-T7](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase4-windows-port.md#accepted-decisions-t1t7), [Phase 1 verification](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase4-windows-port.md#phase-1-windows-review-verification), [Task 9 live verification](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase4-windows-port.md#task-9-targeted-live-verification-2026-11-25-final-tree-abovetrue-build).

### Windows multi-output sequencing
- Decision: Unpark multi-output after single-output handoff items 1-4, 6, 7, 9-11, 13, 15, 17, 18, with item 18 before 10/11; then proceed to the foundation and dependent items 5, 12, 14, 16, 19.
- Why: not recorded.
- Assumes / revisit if: implementation order is a backlog handoff, not a change to workspace behavior.
- Status: active, 2026-10-10
- Evidence: [backlog handoff](../backlog.md).
