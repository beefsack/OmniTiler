# Windows jank and G3 timing

Track 2C removes blocking or periodic work from Windows actuation and input; it also makes bare keyboard callback cost measurable without identifying keys. This is an adapter change, not a new shortcut, host contract or gaming policy.

- G3: one trace-only, keyless duration distribution for all keyboard-hook callbacks; preserve existing privacy filters and verify the summary can evaluate the G3 thresholds without changing hook behavior or waking the owner for diagnostics.
- Chord lookup: flatten arm/polarity into exact modifier/key dispatch without changing approved chords, one-shot/repeat or release decisions.
- Drag: replace the 100 ms owner deadline with existing event-driven motion and verify progress without periodic wakeups or stale gesture application.
- Geometry: issue independent frame changes with `SWP_ASYNCWINDOWPOS` and settle through `EVENT_OBJECT_LOCATIONCHANGE` plus fresh native observations, not post success.
- Visibility: durably persist workspace recovery obligations as batches before hides and retire them only on positive proof; do not block owner progress on visibility polling.
- Commands: preserve press order through prepared core FIFO ingress and apply the latest world, preserving each command's proof and outcome.

Timing and chord lookup share input code and land in that order. Drag, visibility, frames and command ingress can be investigated separately; agree on existing report/wake interfaces before they integrate. No new lifecycle tracking, timer, contract or behavior without a settled choice. Protect scoped/fullscreen windows and preserve app-specific failure/recovery behavior on every path.

## Windows press-order FIFO — pending decision

[Ordered core commands](../decisions/commands.md#ordered-core-commands-and-latest-world-application) requires press order and independence from native application. Today [`run_loop_intake.rs`](../../crates/tiler-windows/src/tiling_sys/run_loop_intake.rs) partitions the hook FIFO into six buckets; [`run_loop_tick.rs`](../../crates/tiler-windows/src/tiling_sys/run_loop_tick.rs) dispatches those lanes in category order. [`world_sequencer.rs`](../../crates/tiler-windows/src/tiling_sys/world_sequencer.rs) sends one inline command and an empty queued slice. The existing checked prepared ingress in [`tiler-protocol`](../../crates/tiler-protocol/src/world_admission.rs) already accepts queued typed commands; no new ingress or protocol shape is needed to file a batch.

Three cases disambiguate choices:

- With A, B and C arranged left to right, two Right presses stamped on A currently can advance to C: Windows permits continuation only after proving an owned native focus advance ([`resolve_origin`](../../crates/tiler-windows/src/snapkey/queue.rs), [`keyboard_directional.rs`](../../crates/tiler-windows/src/tiling_sys/keyboard_directional.rs)). Preparing both as explicit A before one apply resolves both moves of focus from A, landing on B.
- Given a follow/select that focuses B, a subsequent Move still stamped on A is not automatically allowed to move B. Unconditional `CurrentFocus` can move B where Windows' native origin fence would refuse. Distinguish a proved, unchanged native cut (logical continuation is intentional) from an external foreground transition or a capture gap (never retarget).
- After `[Select workspace B, ToggleWorkspaceTiling]` with A visible at capture, choosing A at the press cut differs from choosing B at execution. The current [`workspace_mode.rs`](../../crates/tiler-windows/src/tiling_sys/workspace_mode.rs) resolves a concrete workspace before sending the [typed toggle](../../crates/tiler-core/src/world_report/commands.rs). Existing queued toggles compose on that explicit workspace; there is no implicit current-workspace selector for this command.

| Option | Consequence and impact |
| --- | --- |
| Prepare all with literal subjects | Adapter-only, but collapses chained directions and can select the wrong workspace; reject. |
| Unconditionally use `CurrentFocus` for implicit presses | Existing vocabulary handles directional chaining without native apply, but loses the origin boundary on stale/external focus. Still does not resolve workspace tiling at execution; reject. |
| Split at native application boundaries | Preserves today's native proof and selected targets where needed, but sequential host apply remains a command dependency, contrary to the ordered-core decision if used as the general mechanism. |
| Share the KDE coherent-cut semantics when Windows can prove the cut | Use existing `CurrentFocus` for implicit commands within each proved cut; retain explicit IDs and lifetime checks for explicit callers. Split on native foreground or selector transitions and gaps, without waiting to collect input. Never substitute a newer observation on retry. Requires a Windows capture/prepare design, not a new command transport. For workspace tiling, binding the cut's explicit workspace is adapter-only but changes select-then-toggle; execution-time workspace needs a neutral core subject and approved contract, codec and fixture cutover under [Layering](../principles.md#layering). |

Recommendation: adopt the [KDE rapid-input precedent](../decisions/commands.md#kde-rapid-input) for coherent implicit cuts, subject to proving continuous capture on Windows. Prefer execution-time active-workspace targeting if the select-then-toggle discriminator confirms it; first demonstrate why an existing typed target or adapter-local convergence cannot preserve it. Resolve retry ownership for non-admitted cuts, host-only launcher placement, and reporting of executed-but-not-natively-applied intermediate outcomes in the same design. Test intermediate command dispositions separately from the single latest native application.

## Windows drag motion — pending decision

The existing location pump reaches the production owner wait and refresh path; the offline sink-to-drain check proved that an emitted `EVENT_OBJECT_LOCATIONCHANGE` can wake an open gesture without an armed deadline. This does not prove coverage: [Windows only emits location notifications for geometry changes](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants). When only a drag outline moves, or the dragged frame is clamped and the pointer still moves, the preview can change without a frame event. Core resolves drop zones within one root, so even an existing FFC root-crossing signal is insufficient. These are source/API findings, not measured physical drag behavior.

- **Location-only:** no new subscription, but loses live preview updates in those cases until another wake or END; do not replace the 100 ms timer with this partial route.
- **Transient Raw Input drag demand (recommended):** reuse the [existing off-owner witness](../decisions/windows.md#windows-focus-follows-cursor-motion-source) and its coalescing, with a separate pending drag wake while a scoped managed native gesture is open. Register on proved START, retire demand on END, cancellation, lifetime or scope loss, suspension and stop; no registration for drag at idle or while suspended. Keep the FFC filter unchanged. Registration is asynchronous, so START-to-registration motion is not guaranteed; keep current END cursor proof and verify outline, clamp and ordinary moves on a physical host. Requires approving an amendment to the decision's allowed registration and wake conditions, not a new v4 lane.
- **Force FFC on while dragging:** incurs the same registration-policy change without covering within-root motion; reject. Retain the current armed-only timer until a complete event source is approved.

## D4.2 asynchronous frame settlement — pending decision

The [approved async API](../decisions/windows.md#windows-async-window-positioning-swp_asyncwindowpos) posts cross-queue `SetWindowPos`; the return does not establish that the target processed it. [`world_diff.rs`](../../crates/tiler-windows/src/tiling_sys/world_diff.rs) currently reads the frame immediately after dispatch, and [`world_frames.rs`](../../crates/tiler-core/src/world_frames.rs) interprets an accepted corroborated mismatch as a clamp and may learn a minimum. With only the flag changed, old frame F0 can be reported as post-write proof and wrongly pin a clamp or minimum. If newer target B equals F0, the no-op gate skips B before queued A arrives; if B differs, it can dispatch before A settles. A location event identifies the changed HWND, not the request. It cannot distinguish a clamped/no-op post, a DPI rebase, or an external move. The float and membership lanes also rely on same-pass proof; membership can exhaust its write authority before a cross-DPI arrival can prove itself. The flag-only attempt passed existing native unit tests but was withdrawn for these semantic failures.

- **Reuse adapter pending-frame state (investigate first):** admit independent posts together but preserve one in-flight authority per lifetime, and report only actually observed geometry. First prove retirement on exact readback, destroy/recycle, invalidated scope/basis, refusal, supersession and no proving event. Event plus a general mismatch is not causal evidence. The design needs an agreed truthful degradation on an unprovable or hung target; no implicit retry, invented clamp, or settle sleep.
- **Extend core evidence:** a neutral queued frame disposition could stop false clamp learning, but it supplies no native completion witness. Consider only after proving adapter-local convergence insufficient, with approved contract and synchronized codecs/conformance fixtures.
- **Off-owner acknowledged native actuation:** a synchronous setter on another thread can return a completion boundary without blocking the owner, but a hung app can still strand that worker, and identity, lifetime, ordering and cancellation need explicit design. It would amend D4.2's chosen API, not implement it as written.

Keep the current synchronous lane pending a proof/retirement design. A delayed/mixed-DPI fixture must discriminate pending A then B (including B=F0), clamping/no-op, and foreign motion; a successful async post is never the oracle.

## Windows workspace visibility settlement — pending decision

A durable hide claim authorizes recovery; it does not identify the direction or completion of a queued native post. If an async hide has not landed and a newer target wants the HWND shown, an `AlreadyVisible` read can retire the nonce and ledger note before the old hide lands, leaving no recovery claim. The reverse race is also unsafe: if a queued show has not landed, the new hide can be skipped because the HWND still looks hidden. Neither result can count as proof of the latest target. A fresh readback protects focus only if it also excludes conflicting outstanding writes.

- **Batch durability without changing settlement:** combine writes to the recovery ledger within an existing actuation phase, while retaining current proof and opposite-target behavior. Preserve fresh per-window admission at posting, durable commit before the first hide, and recovery of each successful partial post. This can remove repeated durable commits, not the owner wait.
- **Nonblocking settlement (recommended design to prove):** first check whether the existing per-window visibility attempt lane can retain one outstanding native write per exact lifetime and fence a conflicting target before settlement, without moving policy out of core. Consume fresh evidence on native visibility or lifetime events; keep the recovery obligation through supersession and only retire it when a pending hide cannot land later. Agree on behavior for missing proof, hung applications, scope changes and shutdown before extending the lane. No inferred success, settle sleep or implicit retry.
- **Use post success or a single visibility snapshot as settlement:** reject; neither prevents the opposite-post races above.

Keep the current lane until the new one can discriminate both opposite directions on a delayed fixture. Verify recovery survives uncertain posts and that focus still requires proved arrival.

## Verification

Verify each production path with a focused regression, then Windows package format/strict lint/tests and the anti-cheat scanner. Use owned fixture windows for geometry, visibility and motion evidence; the separate protocol-defined physical G3 pass is not established by fixture or offline results.
