//! Commandless born maximize-clear settlement (N6): one outstanding
//! authorized clear per born window, keyed by a stable core-minted
//! operation identity (`op-born-<n>`), never a command sequence.
//!
//! Split from [`crate::world_settle`]: same `impl WorldEngine` ownership,
//! only relocated for source size. Owns the born binding lifecycle: minting
//! from first-seen maximized/fullscreen facts through the shared stateless
//! [`crate::window_policy`] predicates (never reimplemented inline),
//! publishing the one-shot automatic `maximized: false` state desire, and
//! settling over the shared engine's canonical state-attempt evidence plus the
//! staged observation. No behavior change to the directional lane in
//! [`crate::world_clear`].
//!
//! Two lanes, one binding shape:
//! - Born lane: a post-startup first-seen maximized, non-fullscreen window on a
//!   tiled/controlled scope clears once under `tile-on-launch`. The
//!   keep-overlay decision latches per lifetime at tiled-first evaluation
//!   ([`born_keep_latch`](crate::window_policy::born_keep_latch)), so a
//!   later setting flip never reclears a previously kept lifetime.
//! - Held-fullscreen exit lane: a first-seen fullscreen birth whose
//!   fullscreen first exits while still maximized clears once under BOTH
//!   modes, unless the exit reads fixed (then it floats automatic, like a
//!   fixed birth). Later fullscreen on admitted tiles never enters the held
//!   set, and floating-first windows never clear through either lane.
//!
//! Startup fact/held identities keep native maximize through delayed admission;
//! their existing floating/fixed-size and fullscreen gates still take precedence.
//! For later arrivals, birth identity is first evaluable sighting, not session
//! pre-membership:
//! arrivals that cannot be evaluated yet (unhomed, held/unreadable scope,
//! minimized, unreadable rect) mark nothing and decide on the first report
//! that proves scope, so late admission is never defeated by an earlier
//! non-decision. Fixed-size births float untouched; a birth that reads fixed
//! only after minting abandons with no retry. Gaps never gate the decision
//! (matching the retired adapter path, which decided on every accepted
//! reply): settlement and publish still withhold while gapped. A refused
//! setter still records the attempt (no repeats). Never assumes a setter
//! `accepted` means synchronous completion: the correlated pending attempt
//! survives unknown/unchanged reads and only unmaximized facts plus an
//! accepted attempt prove the clear.
//!
//! Boundedness: every lifetime set is pruned on explicit close and on
//! authoritative complete-inventory departure (absent from a complete
//! inventory with no close pending; never incomplete absence, never
//! minimized omission, both of which keep the lifetime homed). A returning
//! or replacement lifetime therefore re-evaluates as first-seen.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::WindowId;
use crate::session::DomainKey;
use crate::size_hints::is_fixed_size_with;
use crate::window_policy::{
    FirstExitDisposition, born_keep_latch, classify_born_fullscreen_exit,
    should_clear_maximize_at_admission_with_born_mode, should_hold_born_fullscreen,
};
use crate::world_attempts::{PropertyAttempt, clear_accepted, clear_refused};
use crate::world_report::{AttemptOutcome, OperationOutcome, StateProperty, TilingMode};
use crate::world_state::{
    BornClearMeta, ClearProvenance, RetainedStateBinding, RetainedStateTarget, StateBindingMeta,
};

impl WorldTransaction<'_> {
    /// Next born operation identity. Monotonic within the generation, never
    /// reset on adapter-incarnation rotation (like `native_creation_seq`):
    /// the adapter's at-most-once spent map is generation-scoped, so a
    /// reused id could read as already dispatched. Fails closed (`None`) on
    /// exhaustion without wrapping or reissuing.
    pub(crate) fn mint_born_operation_id(&mut self) -> Option<String> {
        let next = self.world.settlement.born_seq.checked_add(1)?;
        self.world.settlement.born_seq = next;
        Some(format!("op-born-{next}"))
    }

    pub(crate) fn retire_superseded_born_clear(
        &mut self,
        window: &WindowId,
        previous: Option<RetainedStateBinding>,
    ) {
        if let Some(RetainedStateBinding {
            meta: StateBindingMeta::Clear(ClearProvenance::Born(born)),
            ..
        }) = previous
        {
            self.world.settlement.born_attempted.insert(window.clone());
            self.emit_operation(
                born.operation_id,
                window.clone(),
                OperationOutcome::ClearSuperseded,
                None,
            );
        }
    }

    /// Whether the window's own birth facts authorize a maximize-clear
    /// mode transition on its home domain (N6 tentative property
    /// authority): readable staged capture, tiled scope, and the shared
    /// `window_policy` birth gates proven per window (checked by the
    /// caller). Sweep geometry holds (overlap `Unreadable`, constraint
    /// clamp) do NOT veto: a maximized birth's frames stay
    /// host-controlled until the clear lands, so requiring converged
    /// geometry deadlocks the cohort. Safety still vetoes: game lane
    /// (`presentation.paused`), gesture barrier, unreadable/minimized
    /// per-window facts, sticky/floating/fullscreen flips, fixed facts,
    /// explicit session float intent (ToggleFloat placement, same-report
    /// included), floating or untiled scope, host-owned unknown
    /// membership (unknown native receipt or order conflict), and
    /// migration-gap scopes. Those reuse existing trusted roster/scope
    /// facts; no `SafetyFacts` are invented. KWin lifecycle normalization
    /// closes deleted windows and omits application-handled windows before
    /// they become WindowFacts; no new core controllability field is used.
    pub(crate) fn born_clear_authorized(
        &self,
        presentation_paused: bool,
        window: &WindowId,
        home: &DomainKey,
    ) -> bool {
        if presentation_paused || self.world.staged.gesture_barrier {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        let derived = self.derived_for(window);
        // Safety exclusions and held classifications never authorize a
        // born clear: no membership, no geometry.
        if derived.excluded || derived.own_excluded || derived.hold || derived.hidden {
            return false;
        }
        if fact.rect.is_none() {
            return false;
        }
        // A sticky, floating, or fullscreen flip ends automatic birth
        // authority: sticky lifetimes keep their overlay, floats ride
        // session intent, and fullscreen re-arms the held lane through
        // settlement. Fixed births float beneath their overlay. All are
        // existing trusted per-window facts, re-proven every report so a
        // retained desire never outlives its authority. Raw null overlays
        // already hold above via `derived.hold`.
        if derived.sticky || derived.floating || derived.overlay_fullscreen {
            return false;
        }
        if derived.fixed_auto
            || derived.fixed_suppress
            || fact.hints.is_some_and(|hints| {
                is_fixed_size_with(hints, self.connection.fixed_size_predicate_setting())
            })
        {
            return false;
        }
        // Explicit session float intent supersedes the automatic birth:
        // the user chose float (same-report ToggleFloat included). A
        // held-fullscreen exit carries no such intent, so the legitimate
        // exception-lane exit still passes here.
        if self
            .world
            .settlement
            .retained_floats
            .iter()
            .any(|held| held.window == *window)
        {
            return false;
        }
        let readable = self
            .world
            .staged
            .domains
            .iter()
            .find(|domain| domain.key == *home)
            .is_some_and(|domain| domain.readable);
        if !readable {
            return false;
        }
        if self.world.floating_scopes.contains(home) {
            return false;
        }
        if self.logical_tiling(&home.output.0, &home.workspace.0) != TilingMode::Tiled {
            return false;
        }
        // Host-owned safety: unknown native membership never proves a
        // home, and an order-conflicting projection holds every scope.
        // This mirrors the accept-time fence without consulting the
        // conflated sweep-hold set. Unknown output never authorizes.
        if self.connection.host_owned_workspace_domains() {
            if self.native_order_conflict() {
                return false;
            }
            let authoritative = match fact.output.as_ref() {
                Some(_) => self.native_authoritative(),
                None => true,
            };
            if authoritative && self.effective_logical_receipt(fact).is_none() {
                return false;
            }
        }
        // Migration-gap safety: incomplete inventory with an outstanding
        // migration touching home holds, mirroring the sweep gap fence.
        self.world.staged.observation.inventory_complete
            || !self.world.settlement.retained.iter().any(|r| {
                matches!(&r.target.kind, crate::world_report::TransferKind::Migration)
                    && (DomainKey {
                        output: r.source_output.clone(),
                        workspace: crate::directional::WorkspaceId(r.source_workspace.clone()),
                    } == *home
                        || DomainKey {
                            output: r.target.target_output.clone(),
                            workspace: crate::directional::WorkspaceId(
                                r.target.target_workspace.clone(),
                            ),
                        } == *home)
            })
    }

    /// Report-independent born-clear minting for the parallel v4 accepted
    /// run: the same sweep-time admission pass with no game-lane pause (v4
    /// carries no paused lane).
    pub(crate) fn mint_born_clears_v4(
        &mut self,
        pre_known: &BTreeSet<WindowId>,
        pre_slotted: &BTreeSet<WindowId>,
    ) {
        self.mint_born_clears_inner(false, pre_known, pre_slotted);
    }

    fn mint_born_clears_inner(
        &mut self,
        presentation_paused: bool,
        pre_known: &BTreeSet<WindowId>,
        pre_slotted: &BTreeSet<WindowId>,
    ) {
        // Neutral opt-in: without the automatic birth-clear capability no
        // birth behavior mints, tracks, or publishes. Outstanding bindings
        // and lifetime marks drop outright so a rebind or an opt-out report
        // can never leave a publishable token behind; a later opt-in
        // re-evaluates admitted windows as known (never a re-clear). The
        // explicit directional clear lane is untouched (separate retained
        // lane, separate settlement).
        if !self.connection.birth_clear() {
            self.world.settlement.retained_states.retain(|_, binding| {
                !matches!(binding.clear_meta(), Some(ClearProvenance::Born(_)))
            });
            self.world.settlement.born_attempted.clear();
            self.world.settlement.born_held_fullscreen.clear();
            self.world.settlement.born_floating_first.clear();
            self.world.settlement.born_seen_nonfullscreen.clear();
            self.world.settlement.born_keep_overlay.clear();
            return;
        }
        // Startup adoption: on the first accepted usable complete inventory
        // (`!self.world.placement_bootstrapped`), seed `born_keep_overlay` with all
        // fact and held identities so pre-existing maximized windows retain
        // their native maximize overlay (and reserved tile slot) even when
        // admission is delayed through held/minimized/unreadable/unhomed
        // states. Fullscreen-born windows still enter `born_held_fullscreen`
        // and clear on first exit (checked before `born_keep_overlay` below).
        if !self.world.placement_bootstrapped {
            for window in self.world.staged.facts.keys() {
                self.world
                    .settlement
                    .born_keep_overlay
                    .insert(window.clone());
            }
            for held in &self.world.staged.held_windows {
                self.world
                    .settlement
                    .born_keep_overlay
                    .insert(held.window.clone());
            }
        }
        // Explicit closes prune every born lifetime set, so id reuse after
        // a close starts a fresh lifetime that may clear again.
        for closed in self.world.staged.closes.clone() {
            self.prune_born_lifetime(&closed);
            self.world
                .settlement
                .retained_states
                .retain(|(w, _), binding| {
                    !(w == &closed
                        && matches!(binding.clear_meta(), Some(ClearProvenance::Born(_))))
                });
        }
        // Complete-inventory departures prune every born lifetime set (the
        // same authoritative implicit-close signal the session converge
        // uses: absent from a complete inventory with no close pending;
        // never incomplete absence, never minimized omission, both of which
        // keep the lifetime homed). Narrowly held rows are live presence,
        // never a departure; excluded windows never reset identity (only
        // an explicit native close does). A returning lifetime therefore
        // re-evaluates as first-seen. Gapped reports prune nothing.
        if self.world.staged.observation.inventory_complete && !self.world.staged.gesture_barrier {
            let held: BTreeSet<&WindowId> = self
                .world
                .staged
                .held_windows
                .iter()
                .map(|held| &held.window)
                .collect();
            self.world
                .settlement
                .born_attempted
                .retain(|w| self.world.staged.facts.contains_key(w) || held.contains(w));
            self.world
                .settlement
                .born_held_fullscreen
                .retain(|w| self.world.staged.facts.contains_key(w) || held.contains(w));
            self.world
                .settlement
                .born_floating_first
                .retain(|w| self.world.staged.facts.contains_key(w) || held.contains(w));
            self.world
                .settlement
                .born_seen_nonfullscreen
                .retain(|w| self.world.staged.facts.contains_key(w) || held.contains(w));
            self.world
                .settlement
                .born_keep_overlay
                .retain(|w| self.world.staged.facts.contains_key(w) || held.contains(w));
        }
        // Track non-fullscreen sightings: a later fullscreen on an admitted
        // tile is a managed overlay transition, never a birth. Minimized
        // and unreadable facts carry no sighting either way, so a
        // minimized-then-restored lifetime decides on its first readable
        // report like a first sighting. Unknown fullscreen carries no
        // sighting: only proven `Some(false)` counts.
        for (window, fact) in &self.world.staged.facts {
            let derived = self.derived_for(window);
            if derived.hidden || derived.hold || derived.excluded || fact.rect.is_none() {
                continue;
            }
            if fact.fullscreen == Some(false) {
                self.world
                    .settlement
                    .born_seen_nonfullscreen
                    .insert(window.clone());
            }
        }
        // Deterministic mint order: sorted window ids.
        let mut ids: Vec<WindowId> = self.world.staged.facts.keys().cloned().collect();
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        for window in ids {
            let Some(fact) = self.world.staged.facts.get(&window).cloned() else {
                continue;
            };
            let derived = self.derived_for(&window);
            if derived.hidden || derived.hold || derived.excluded || derived.own_excluded {
                continue;
            }
            if fact.rect.is_none() {
                continue;
            }
            if self
                .world
                .settlement
                .retained_states
                .contains_key(&(window.clone(), StateProperty::Maximized))
            {
                continue;
            }
            if self.world.settlement.born_attempted.contains(&window) {
                continue;
            }
            let Some(home) = self.world.staged.homing.get(&window).cloned() else {
                continue;
            };
            // Floating scopes prove floating-first and cancel held markers,
            // so the held exit lane can never bypass floating safety.
            if self.world.floating_scopes.contains(&home)
                || self.logical_tiling(&home.output.0, &home.workspace.0) != TilingMode::Tiled
            {
                self.world
                    .settlement
                    .born_floating_first
                    .insert(window.clone());
                self.world.settlement.born_held_fullscreen.remove(&window);
                continue;
            }
            if derived.sticky {
                continue;
            }
            // Fullscreen births hold slotless until their first exit; the
            // engine already holds them as floating exceptions with no tile
            // slot. The shared hold gate runs on honest retained
            // slot/lifetime context, and only unadmitted lifetimes enter:
            // later fullscreen on an admitted tile (including a minimized
            // restore, which rides session membership) is a managed overlay
            // transition, never a birth.
            if derived.overlay_fullscreen {
                if !pre_known.contains(&window)
                    && !self.world.settlement.born_floating_first.contains(&window)
                    && should_hold_born_fullscreen(
                        true,
                        pre_slotted.contains(&window),
                        self.world
                            .settlement
                            .born_seen_nonfullscreen
                            .contains(&window),
                    )
                {
                    self.world.settlement.born_held_fullscreen.insert(window);
                }
                continue;
            }
            // A first exit to plain (proven non-maximized) ends the held
            // birth with no clear, so a later user maximize is never
            // mistaken for the held exit. Unknown maximized never proves
            // plain: with maximize support it already holds above; without
            // it, absence is the native-free ordinary state and still
            // counts as plain via the derived overlay.
            let plain_exit = if self
                .connection
                .capabilities()
                .map(|caps| caps.maximize)
                .unwrap_or(true)
            {
                fact.maximized == Some(false)
            } else {
                !derived.overlay_maximized
            };
            if plain_exit {
                self.world.settlement.born_held_fullscreen.remove(&window);
                continue;
            }
            // From here the window reads maximized (or maximize-unsupported
            // fullscreen-cleared): if maximize is supported, unknown already
            // held above, so only `Some(true)` reaches here.
            if self
                .connection
                .capabilities()
                .map(|caps| caps.maximize)
                .unwrap_or(true)
                && fact.maximized != Some(true)
            {
                continue;
            }
            // Maximized, non-fullscreen from here. The held-fullscreen exit
            // lane runs first and owns its marker: like the retired adapter
            // path it decides before the born lane's floating/fixed skips,
            // consuming the marker for every outcome below.
            if self.world.settlement.born_held_fullscreen.contains(&window) {
                self.world.settlement.born_held_fullscreen.remove(&window);
                if self.world.settlement.born_floating_first.contains(&window) {
                    continue;
                }
                // A fixed exit floats automatic with no clear, like a fixed
                // birth: the automatic latch, the explicit tile-win
                // suppress signal, and the shared D5 exit disposition on
                // the wire hints must all read non-fixed. Unknown hints
                // already hold above, so `None` never reaches a decision.
                if derived.fixed_auto || derived.fixed_suppress {
                    continue;
                }
                let fixed_exit = fact.hints.is_some_and(|hints| {
                    classify_born_fullscreen_exit(
                        hints,
                        self.connection.fixed_size_predicate_setting(),
                    ) == FirstExitDisposition::FloatAutomatic
                });
                if fixed_exit {
                    continue;
                }
                if !self.born_clear_authorized(presentation_paused, &window, &home) {
                    continue;
                }
                let Some(operation_id) = self.mint_born_operation_id() else {
                    continue;
                };
                let revision = self.world.state_revision + 1;
                self.world.settlement.retained_states.insert(
                    (window.clone(), StateProperty::Maximized),
                    RetainedStateBinding {
                        target: RetainedStateTarget {
                            window,
                            property: StateProperty::Maximized,
                            value: false,
                            revision,
                        },
                        pending: None,
                        spent: false,
                        disposition: AttemptOutcome::Unattempted,
                        issued_obs: self.world.staged.observation.observation_seq,
                        meta: StateBindingMeta::Clear(ClearProvenance::Born(BornClearMeta {
                            operation_id,
                            home,
                            ambiguous: false,
                        })),
                    },
                );
                continue;
            }
            // Born lane: floating identities and fixed births float beneath
            // their overlay with no clear; only genuine first-seen births
            // proceed. Later maximizes of admitted tiles keep their
            // overlay, and floating-first sightings keep theirs under both
            // modes.
            if derived.floating {
                continue;
            }
            if derived.fixed_suppress
                || derived.fixed_auto
                || fact.hints.is_some_and(|hints| {
                    is_fixed_size_with(hints, self.connection.fixed_size_predicate_setting())
                })
            {
                continue;
            }
            if pre_known.contains(&window) {
                continue;
            }
            if self.world.settlement.born_floating_first.contains(&window) {
                continue;
            }
            if !self.born_clear_authorized(presentation_paused, &window, &home) {
                continue;
            }
            // R-MAX-06 latch at tiled-first evaluation under the live value:
            // keep-overlay binds to this exact lifetime, so a later flip to
            // tile-on-launch never reclears it.
            if born_keep_latch(
                true,
                !self
                    .connection
                    .born_maximized_setting()
                    .should_clear_at_admission(),
            ) {
                self.world
                    .settlement
                    .born_keep_overlay
                    .insert(window.clone());
                continue;
            }
            if self.world.settlement.born_keep_overlay.contains(&window) {
                continue;
            }
            if should_clear_maximize_at_admission_with_born_mode(
                false,
                true,
                pre_slotted.contains(&window),
                self.world.settlement.born_attempted.contains(&window),
                true,
                self.connection.born_maximized_setting(),
            ) {
                let Some(operation_id) = self.mint_born_operation_id() else {
                    continue;
                };
                let revision = self.world.state_revision + 1;
                self.world.settlement.retained_states.insert(
                    (window.clone(), StateProperty::Maximized),
                    RetainedStateBinding {
                        target: RetainedStateTarget {
                            window,
                            property: StateProperty::Maximized,
                            value: false,
                            revision,
                        },
                        pending: None,
                        spent: false,
                        disposition: AttemptOutcome::Unattempted,
                        issued_obs: self.world.staged.observation.observation_seq,
                        meta: StateBindingMeta::Clear(ClearProvenance::Born(BornClearMeta {
                            operation_id,
                            home,
                            ambiguous: false,
                        })),
                    },
                );
            }
        }
    }

    /// Prune every born lifetime set for one lifetime (explicit close and
    /// authoritative complete-inventory departure). The retained binding is
    /// dropped by the caller; a returning or replacement lifetime
    /// re-evaluates as first-seen.
    fn prune_born_lifetime(&mut self, window: &WindowId) {
        self.world.settlement.born_attempted.remove(window);
        self.world.settlement.born_held_fullscreen.remove(window);
        self.world.settlement.born_floating_first.remove(window);
        self.world.settlement.born_seen_nonfullscreen.remove(window);
        self.world.settlement.born_keep_overlay.remove(window);
    }

    /// Settle outstanding born maximize-clears against
    /// operation-correlated canonical clear evidence plus the staged
    /// observation, staged by the shared clear phase.
    /// Runs in [`WorldEngine::settle_rest`] after the directional lane so a
    /// proven born clear retires before the sweep publishes the next reply.
    ///
    /// Evidence stages BEFORE any readability or authority hold, mirroring
    /// the directional lane. The window never re-actuates a spent
    /// operation: after an attempt the binding holds ambiguity or retires,
    /// never retries. A correlated accepted attempt plus complete readable
    /// unmaximized facts proves the clear; only then does the binding
    /// retire (no directional continuation follows: the window already
    /// rides its admitted session row).
    pub(crate) fn settle_born_clears(&mut self) {
        // Neutral opt-in: without the capability no binding may survive to
        // publish. Mint drops the same state later in the pass; this fence
        // covers direct settlement callers. Silent: no verdict attaches to
        // a lane that never ran.
        if !self.connection.birth_clear() {
            self.world.settlement.retained_states.retain(|_, binding| {
                !matches!(binding.clear_meta(), Some(ClearProvenance::Born(_)))
            });
            return;
        }
        let born_keys: Vec<(WindowId, StateProperty)> = self
            .world
            .settlement
            .retained_states
            .iter()
            .filter_map(|(key, binding)| {
                matches!(binding.clear_meta(), Some(ClearProvenance::Born(_)))
                    .then_some(key.clone())
            })
            .collect();
        let mut keep: Vec<((WindowId, StateProperty), RetainedStateBinding)> = Vec::new();
        for key in born_keys {
            let Some(mut binding) = self.world.settlement.retained_states.remove(&key) else {
                continue;
            };
            let mut retained =
                match std::mem::replace(&mut binding.meta, StateBindingMeta::Unattributed) {
                    StateBindingMeta::Clear(ClearProvenance::Born(retained)) => retained,
                    other => {
                        binding.meta = other;
                        self.world.settlement.retained_states.insert(key, binding);
                        continue;
                    }
                };
            let window = binding.target.window.clone();
            let push_keep = |keep: &mut Vec<((WindowId, StateProperty), RetainedStateBinding)>,
                             mut binding: RetainedStateBinding,
                             retained: BornClearMeta| {
                binding.meta = StateBindingMeta::Clear(ClearProvenance::Born(retained));
                keep.push((key.clone(), binding));
            };
            // Explicit close prunes even across gaps, and re-arms the id:
            // a replacement lifetime after this close may clear again.
            if self.world.staged.closes.contains(&window) {
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedClosed,
                    None,
                );
                self.prune_born_lifetime(&window);
                continue;
            }
            // Exact-correlated canonical evidence was staged by the clear
            // phase before any hold; close pruned above before intake.
            // Gap bars hold with identities preserved, never settling from
            // absence and never erasing staged evidence.
            if !self.world.staged.observation.inventory_complete
                || self.world.staged.gesture_barrier
            {
                if binding.pending.is_some() {
                    retained.ambiguous = true;
                }
                push_keep(&mut keep, binding, retained);
                continue;
            }
            // Narrowly held rows keep the binding with no desire: live
            // presence with no usable facts, never a departure. Safety
            // exclusions keep the binding too (pending work must not
            // write/focus an excluded window); only an explicit close
            // prunes above.
            if self.is_held_window(&window) || self.is_excluded_window(&window) {
                if binding.pending.is_some() {
                    retained.ambiguous = true;
                }
                push_keep(&mut keep, binding, retained);
                continue;
            }
            let homing = self.staged_homing(&window);
            let Some(home) = homing.clone() else {
                // Complete inventory with no homing and no close: a
                // complete departure. Drop the binding and prune every
                // lifetime set, so a returning lifetime re-evaluates as
                // first-seen instead of hitting stale marks.
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedHomingChanged,
                    Some("homing-loss"),
                );
                self.prune_born_lifetime(&window);
                continue;
            };
            let Some(fact) = self.world.staged.facts.get(&window).cloned() else {
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedHomingChanged,
                    Some("homing-loss"),
                );
                self.prune_born_lifetime(&window);
                continue;
            };
            let derived_settle = self.derived_for(&window);
            // Minimized/hidden or unreadable facts hold without weakening
            // the retained authority. Raw null overlay already holds via
            // the derived hold; unknown minimized holds its dependent
            // clear without revoking membership.
            if derived_settle.hidden
                || derived_settle.hold
                || derived_settle.excluded
                || fact.rect.is_none()
            {
                if binding.pending.is_some() {
                    retained.ambiguous = true;
                }
                push_keep(&mut keep, binding, retained);
                continue;
            }
            // Delayed fixed transition: a birth that reads fixed only after
            // minting abandons with no retry (fixed births float beneath
            // their overlay). The automatic latch, the explicit suppress
            // signal, and the live wire-hint predicate must all read
            // non-fixed to continue.
            if derived_settle.fixed_auto
                || derived_settle.fixed_suppress
                || fact.hints.is_some_and(|hints| {
                    is_fixed_size_with(hints, self.connection.fixed_size_predicate_setting())
                })
            {
                self.world.settlement.born_attempted.insert(window.clone());
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearContinuationRefused,
                    Some("fixed"),
                );
                continue;
            }
            // A sticky flip ends the automatic clear with no retry: sticky
            // lifetimes keep their overlay, like fixed births. Authority
            // is re-proven every report, so a retained desire never
            // outlives the flip.
            if derived_settle.sticky {
                self.world.settlement.born_attempted.insert(window.clone());
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearContinuationRefused,
                    Some("sticky"),
                );
                continue;
            }
            // Explicit float intent ends the automatic clear with no retry:
            // the user chose float, whether observed as a floating fact or
            // retained as outstanding session placement (same-report
            // ToggleFloat included). The flip latches floating-first so a
            // later tiled admission keeps its overlay with no second clear.
            if derived_settle.floating
                || self
                    .world
                    .settlement
                    .retained_floats
                    .iter()
                    .any(|held| held.window == window)
            {
                self.world
                    .settlement
                    .born_floating_first
                    .insert(window.clone());
                self.world.settlement.born_attempted.insert(window.clone());
                self.world.settlement.born_held_fullscreen.remove(&window);
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearContinuationRefused,
                    Some("floating"),
                );
                continue;
            }
            // Born intent follows the window, not the home: a homing change
            // re-points the binding instead of abandoning it.
            if home != retained.home {
                retained.home = home.clone();
            }
            // Held-domain defers until authority returns (never silently
            // drops).
            let home_held = self
                .world
                .staged
                .domains
                .iter()
                .find(|domain| domain.key == retained.home)
                .is_none_or(|domain| !domain.readable);
            if home_held {
                if binding.pending.is_some() {
                    retained.ambiguous = true;
                }
                push_keep(&mut keep, binding, retained);
                continue;
            }
            // A tiling flip to floating abandons with no clear and latches
            // floating-first, so the later tiled admission keeps its
            // overlay with no second clear.
            if self.logical_tiling(&retained.home.output.0, &retained.home.workspace.0)
                != TilingMode::Tiled
                || self.world.floating_scopes.contains(&retained.home)
            {
                self.world
                    .settlement
                    .born_floating_first
                    .insert(window.clone());
                self.world.settlement.born_attempted.insert(window.clone());
                self.world.settlement.born_held_fullscreen.remove(&window);
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearContinuationRefused,
                    Some("tiling-changed"),
                );
                continue;
            }
            // A fullscreen flip abandons the born binding and re-arms the
            // held lane: the exit may still clear through it. Raw null
            // overlay already holds above, so only proven `Some(true)`
            // abandons here.
            if fact.fullscreen == Some(true) {
                self.world
                    .settlement
                    .born_held_fullscreen
                    .insert(window.clone());
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedFullscreen,
                    None,
                );
                continue;
            }
            if derived_settle.overlay_maximized {
                // Still maximized: never success. Proven refusal retires
                // with no loop; anything else holds.
                if binding
                    .pending
                    .as_ref()
                    .and_then(PropertyAttempt::as_state)
                    .is_some_and(clear_refused)
                {
                    self.world.settlement.born_attempted.insert(window.clone());
                    self.emit_operation(
                        retained.operation_id.clone(),
                        window.clone(),
                        OperationOutcome::ClearRefusedProven,
                        None,
                    );
                    continue;
                }
                if binding.pending.is_some() {
                    retained.ambiguous = true;
                }
                push_keep(&mut keep, binding, retained);
                continue;
            }
            // Unmaximized, complete, readable facts: resume needs a
            // correlated accepted attempt. An external clear alone (no
            // staged attempt at all) abandons, never continues. Ambiguous
            // staged evidence (throw, accepted mismatch, unreadable proof)
            // holds with no retry: it may yet be our own clear completing
            // asynchronously.
            let Some(pending) = binding
                .pending
                .as_ref()
                .and_then(PropertyAttempt::as_state)
                .cloned()
            else {
                self.world.settlement.born_attempted.insert(window.clone());
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedExternalClear,
                    None,
                );
                continue;
            };
            if clear_refused(&pending) {
                self.world.settlement.born_attempted.insert(window.clone());
                self.emit_operation(
                    retained.operation_id.clone(),
                    window.clone(),
                    OperationOutcome::ClearAbandonedExternalClear,
                    Some("refused-with-unmaximized"),
                );
                continue;
            }
            if !clear_accepted(&pending) {
                // Canonical evidence already sits in the retained slot; only
                // ambiguity is latched.
                retained.ambiguous = true;
                push_keep(&mut keep, binding, retained);
                continue;
            }
            // Proven: correlated accepted attempt plus truthful readable
            // unmaximized facts. Retire silently with no continuation: the
            // window already rides its admitted session row, and the muted
            // operation never re-actuates.
            self.world.settlement.born_attempted.insert(window.clone());
        }
        for (key, binding) in keep {
            self.world.settlement.retained_states.insert(key, binding);
        }
    }
}

/// Test-only view over born retention for the focused regression suite.
#[cfg(test)]
impl WorldTransaction<'_> {
    pub(crate) fn born_retained_len(&self) -> usize {
        self.world
            .settlement
            .retained_states
            .values()
            .filter(|binding| matches!(binding.clear_meta(), Some(ClearProvenance::Born(_))))
            .count()
    }

    pub(crate) fn born_operation_for(&self, window: &WindowId) -> Option<String> {
        self.world
            .settlement
            .retained_states
            .get(&(window.clone(), StateProperty::Maximized))
            .and_then(|binding| match binding.clear_meta() {
                Some(ClearProvenance::Born(meta)) => Some(meta.operation_id.clone()),
                _ => None,
            })
    }

    /// Total born lifetime marks (all sets plus outstanding bindings): the
    /// boundedness gauge for the departure-prune regressions.
    pub(crate) fn born_tracked_count(&self) -> usize {
        self.world.settlement.born_attempted.len()
            + self.world.settlement.born_held_fullscreen.len()
            + self.world.settlement.born_floating_first.len()
            + self.world.settlement.born_seen_nonfullscreen.len()
            + self.world.settlement.born_keep_overlay.len()
            + self.born_retained_len()
    }
}
