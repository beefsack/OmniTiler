# Windows jank and G3 timing

Track 2C removes blocking or periodic work from Windows actuation and input; it also makes bare keyboard callback cost measurable without identifying keys. This is an adapter change, not a new shortcut, host contract or gaming policy.

- G3: one trace-only, keyless duration distribution for all keyboard-hook callbacks; preserve existing privacy filters and verify the summary can evaluate the G3 thresholds without changing hook behavior or waking the owner for diagnostics.
- Chord lookup: flatten arm/polarity into exact modifier/key dispatch without changing approved chords, one-shot/repeat or release decisions.
- Drag: replace the 100 ms owner deadline with existing event-driven motion and verify progress without periodic wakeups or stale gesture application.
- Geometry: issue independent frame changes with `SWP_ASYNCWINDOWPOS` and settle through `EVENT_OBJECT_LOCATIONCHANGE` plus fresh native observations, not post success.
- Visibility: durably persist workspace recovery obligations as batches before hides and retire them only on positive proof; do not block owner progress on visibility polling.
- Commands: preserve press order through prepared core FIFO ingress and apply the latest world, preserving each command's proof and outcome.

Timing and chord lookup share input code and land in that order. Drag, visibility, frames and command ingress can be investigated separately; agree on existing report/wake interfaces before they integrate. No new lifecycle tracking, timer, contract or behavior without a settled choice. Protect scoped/fullscreen windows and preserve app-specific failure/recovery behavior on every path.

## Windows drag motion — resolved (User 2026-12-17)

The existing location pump reaches the production owner wait and refresh path; the offline sink-to-drain check proved that an emitted `EVENT_OBJECT_LOCATIONCHANGE` can wake an open gesture without an armed deadline. This does not prove coverage: [Windows only emits location notifications for geometry changes](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants). When only a drag outline moves, or the dragged frame is clamped and the pointer still moves, the preview can change without a frame event. Core resolves drop zones within one root, so even an existing FFC root-crossing signal is insufficient. These are source/API findings, not measured physical drag behavior.

- **Location-only:** no new subscription, but loses live preview updates in those cases until another wake or END; do not replace the 100 ms timer with this partial route.
- **Transient Raw Input drag demand (approved, User 2026-12-17):** reuse the [existing off-owner witness](../decisions/windows.md#windows-focus-follows-cursor-motion-source) and its coalescing, with a separate pending drag wake (separate from FFC filtering) while a scoped managed native gesture is open. Register on proved START, retire demand on END, cancellation, lifetime or scope loss, suspension and stop; no registration for drag at idle or while suspended. Keep the FFC filter unchanged. Registration is asynchronous, so START-to-registration motion is not guaranteed; keep current END cursor proof and verify outline, clamp and ordinary moves on a physical host. Approved as a narrow amendment to the decision's allowed registration and wake conditions, not a new v4 lane.
- **Force FFC on while dragging:** incurs the same registration-policy change without covering within-root motion; reject. Keep the 100 ms armed-only timer until physical outline, clamp and ordinary drag moves verify coverage; then remove it. Guarded injected-mouse fixture trials on a physical Windows host satisfy this gate (User 2026-12-18) once the staged drag wake feedback is fixed and, without the timer, a genuinely pinned clamp (pointer delta differs from frame delta) and ordinary and outline drags each show correlated multi-zone preview paint and a committed END. User-operated drag feel stays in the physical 0.1 battery.

The transient demand is implemented on the off-owner witness. A scoped START
must pass the existing preview lifetime and scope proofs before registration
is requested. The pending drag wake is bound to that gesture, separate from
FFC; retirement does not change the END cursor proof. If observation fails
even transiently, Raw Input wakes retire for the rest of that drag so a
delayed producer cannot publish into a rearmed copy of the same gesture.
Location notifications and END remain available. Offline regressions cover
START, pending wake consumption, retirement and FFC independence.

[Native guard-checked drag trials](../live-windows-testing.md#transient-raw-input-drag-demand-2026-12-18)
observed moving previews and committed END with ordinary and outline drags in
both builds. The clamped case did not qualify, and the timer-free trace could
not join a paint acknowledgement for the second zone in either passing
native readback. The 100 ms deadline and its open-gesture wake promotion stay.

## D4.2 asynchronous frame settlement — resolved (User 2026-12-17)

The [approved async API](../decisions/windows.md#windows-async-window-positioning-swp_asyncwindowpos) posts cross-queue `SetWindowPos`; the return does not establish that the target processed it. [`world_diff.rs`](../../crates/tiler-windows/src/tiling_sys/world_diff.rs) currently reads the frame immediately after dispatch, and [`world_frames.rs`](../../crates/tiler-core/src/world_frames.rs) interprets an accepted corroborated mismatch as a clamp and may learn a minimum. With only the flag changed, old frame F0 can be reported as post-write proof and wrongly pin a clamp or minimum. If newer target B equals F0, the no-op gate skips B before queued A arrives; if B differs, it can dispatch before A settles. A location event identifies the changed HWND, not the request. It cannot distinguish a clamped/no-op post, a DPI rebase, or an external move; a clamped or no-op async `SetWindowPos` may emit no `EVENT_OBJECT_LOCATIONCHANGE` at all, so location events alone cannot distinguish still-queued from clamped/refused. The float and membership lanes also rely on same-pass proof; membership can exhaust its write authority before a cross-DPI arrival can prove itself. The flag-only attempt passed existing native unit tests but was withdrawn for these semantic failures.

- **Reuse adapter pending-frame state (approved first step, User 2026-12-17):** admit independent posts together but preserve one in-flight authority per exact lifetime, report only actually observed geometry, and withhold clamp/minimum learning while a post is unproved. First prove retirement on exact readback, destroy/recycle, invalidated scope/basis, refusal, supersession and no proving event. Event plus a general mismatch is not causal evidence. The design needs an agreed truthful degradation on an unprovable or hung target; no implicit retry, invented clamp, or settle sleep.
- **Extend core evidence:** a neutral queued frame disposition could stop false clamp learning, but it supplies no native completion witness. Consider only after proving adapter-local convergence insufficient, with approved contract and synchronized codecs/conformance fixtures.
- **Off-owner acknowledged native actuation:** a synchronous setter on another thread can return a completion boundary without blocking the owner, but a hung app can still strand that worker, and identity, lifetime, ordering and cancellation need explicit design. It would amend D4.2's chosen API, not implement it as written.

Keep the current synchronous lane until the adapter-local lane passes a delayed/mixed-DPI fixture discriminating pending A then B (including B=F0), clamp/no-op, foreign motion, and float/membership; a successful async post is never the oracle. Revisit off-owner actuation or a core queued disposition only if adapter-local proof is insufficient.

## Windows workspace visibility settlement — resolved (User 2026-12-17)

A durable hide claim authorizes recovery; it does not identify the direction or completion of a queued native post. In [`product_hide/sys/mod.rs`](../../crates/tiler-windows/src/product_hide/sys/mod.rs), if an async hide has not landed and a newer target wants the HWND shown, an `AlreadyVisible` read can retire the nonce and ledger note before the old hide lands, leaving no recovery claim. The reverse race is also unsafe: if a queued show has not landed, the new hide can be skipped because the HWND still looks hidden. Neither result can count as proof of the latest target. Never retire a hide claim on `AlreadyVisible` while a hide could still land, and never grant focus before proved arrival. A fresh readback protects focus only if it also excludes conflicting outstanding writes. The [state-centric visibility decision](../decisions/windows.md#state-centric-v4-visibility) still requires truthful per-window facts, arrival before focus, and no automatic retry.

- **Batch durability without changing settlement:** this can remove repeated durable commits, not the owner wait. Preparing an entire hide batch before serial proof waits is unsafe: while an earlier wait pumps messages, a later HWND can recycle, lose eligibility, or change the minimized/maximized state its recovery note would restore. Post-write lifetime proof cannot protect the write. A batch needs fresh per-window admission and durable-preimage validation *before* each post, and recovery-safe retirement of prepared claims that never post. Staged per-window writes do not currently share a commit phase.
- **Nonblocking settlement (approved to prove first, User 2026-12-17):** first check whether the existing per-window visibility attempt lane can retain one outstanding native write per exact lifetime and fence a conflicting target before settlement, without moving policy out of core. Consume fresh evidence on native visibility or lifetime events; keep the recovery obligation through supersession and only retire it when a pending hide cannot land later. Agree on behavior for missing proof, hung applications, scope changes and shutdown before extending the lane. No inferred success, settle sleep or implicit retry.
- **Use post success or a single visibility snapshot as settlement:** reject; neither prevents the opposite-post races above.

Keep the current lane until both opposite-post races and the delayed tail-window discriminator pass. Verify recovery survives uncertain posts and that focus still requires proved arrival. Land ledger commit batching only once serial poll waits are gone (or with fresh per-window admission and show-state preimage validation immediately before posting, with safe retirement of unposted claims). For batching, also mutate a tail window's lifetime or show state while an earlier post is held; verify the tail is not written under stale admission or with a stale recovery preimage.

## Verification

Verify each production path with a focused regression, then Windows package format/strict lint/tests and the anti-cheat scanner. Use owned fixture windows for geometry, visibility and motion evidence; the separate protocol-defined physical G3 pass is not established by fixture or offline results.
