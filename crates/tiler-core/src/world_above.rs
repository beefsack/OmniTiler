//! Commandless persistent-above owner (all floats, one owner).
//!
//! One core owner over ALL floats (automatic, explicit, sticky, capacity,
//! workspace-floating): acquisition mints a retained `(window, Above)`
//! binding at `state_revision + 1`, generic [`crate::world_state`]
//! settlement owns proof, and release/suspension mint `false` only after
//! acquire proof. Commandless throughout: every published target carries
//! `command_seq: None`. Support is capability-gated (`caps.above`); no
//! binding, write, or target exists without it.
//!
//! Union membership comes from the ASSEMBLED [`crate::world_report::WindowDesire`]
//! rows after all publish lanes complete: `floating == true` (controlled
//! exception rows) plus any row homed on a floating scope (untouched
//! workspace-floating rows). `float_origin` is never read (diagnostic
//! only). Ordinary floats and workspace-floating rows publish `Untouched`
//! membership/frame authority and stay independently eligible here.
//!
//! Safety is staged readable healthy facts only: complete inventory, no
//! gesture barrier, unheld readable scope, no transfer flight, engine- or
//! member-known (staged homing on a readable floating scope counts on the
//! first report: no session exists to know it yet), present facts with
//! `minimized != Some(true)`,
//! `host_hidden == Some(false)`, no fullscreen/maximized overlay, and
//! healthy derived state. Pre-existing `above`/`below` (either `Some(true)`
//! or unknown `None`) mint nothing and publish nothing: zero stacking
//! writes, untouched stays untouched. Durable preimages are an adapter
//! persist-before-write obligation; core gates on capability plus readable
//! facts and never reads `suppression_available` or any new ingress.
//!
//! Focused-fullscreen suspends owned `true` with a `false` transition by
//! display: any float physically visible on the fullscreen display, any
//! sticky float homed there, and any float homed on that display's shown
//! view is suspended, whatever its logical home (displaced workspaces,
//! logical crossings and in-flight moves included); floats on other
//! displays and on unshown native desktops are unchanged. A focused
//! fullscreen window whose output cannot be resolved (unhomed with an
//! unknown fact output, or held for one report) blocks every `true`
//! acquire/reacquire/decoration fail-closed without issuing targeted
//! `false` writes. Proven
//! `false` (release or suspension) that floats again in a healthy
//! unsuspended scope resumes with a fresh `true` transition. A failed
//! release keeps ownership and retries on a healthy recovery edge inside
//! the shared lifetime budget, then stops; a proven `false` refusal
//! converges once native reads `false` and never blocks reacquisition.
//! External `below == Some(true)` on any owned binding relinquishes into a
//! latched binding in place (no write, no row) that blocks reacquisition
//! until lifetime end or native preowned-above reset (which drops the
//! latch and stays untouched); external `above == Some(false)` latches
//! proven `true` only, never a pending `false` transition. Publication
//! is direction-aware: `true` targets need readable `above == Some(false)`
//! with `below == Some(false)` universal, so raw `true` alone never
//! authorizes and a `false` release from raw `true` stays reachable.
//! Sticky transitions retain owner/latch; sticky-off releases only via
//! the tile path.
//!
//! Runs once per [`WorldEngine::publish_v4`](crate::world_engine::WorldEngine::publish_v4), after all
//! rows assemble and before the sticky/fullscreen/maximize decorators.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_report::{
    AttemptOutcome, HoldReason, ScopeAuthority, StateProperty, StateTarget, TransferKind,
    WindowDesire, WindowFact,
};
use crate::world_settlement_state::MAX_LIFETIME_RECOVERY_RETRIES;
use crate::world_state::{MAX_RETAINED_STATE_BINDINGS, NativeAboveMeta};

/// Focused-fullscreen suspension context, computed once per reconcile:
/// one display-level rule. `Display` names the display the focused
/// fullscreen window physically covers - its fact output, falling back
/// to its staged homing output when the fact output is unread, or a
/// displayed detached surface's output. `Unknown` (unhomed fullscreen
/// with an unread output, a held or factless focused window) fails
/// closed: no `true` is acquired, reacquired or decorated Controlled
/// anywhere, but no targeted `false` writes are issued either, since
/// no display is proven. Absence of a context (`None` at call sites)
/// means no focused fullscreen suspension applies at all.
enum AboveSuspension {
    Display(OutputId),
    Unknown,
}

impl WorldTransaction<'_> {
    fn above_suspension(&self) -> Option<AboveSuspension> {
        if self.world.staged.observation.focused_global.is_empty() {
            // Empty focus with a known foreground proves no focused
            // fullscreen window; an unreadable foreground proves
            // nothing and fails closed as Unknown.
            return (!self.world.staged.observation.foreground_known)
                .then_some(AboveSuspension::Unknown);
        }
        let focused = WindowId(self.world.staged.observation.focused_global.clone());
        // A held (or otherwise factless) focused window may be a
        // fullscreen window in a one-report read gap: fail closed for
        // this report so suspended floats do not flap back to above.
        if self.is_held_window(&focused) {
            return Some(AboveSuspension::Unknown);
        }
        let Some(fact) = self.world.staged.facts.get(&focused) else {
            // Factless focus (e.g. an own-process window omitted from
            // staged facts) is disproved only by its raw row proving
            // fullscreen false; held above, missing and unreadable
            // rows stay Unknown fail-closed.
            let raw_nonfullscreen = self
                .world
                .staged
                .observation
                .raw_windows
                .iter()
                .any(|row| row.window == focused && row.fullscreen == Some(false));
            return (!raw_nonfullscreen).then_some(AboveSuspension::Unknown);
        };
        match fact.fullscreen {
            Some(false) => return None,
            None => return Some(AboveSuspension::Unknown),
            Some(true) => {}
        }
        if fact.detached_surface.is_some() {
            // Only a currently displayed detached surface covers its
            // display; an undisplayed one lives on another Space and
            // suspends nothing here.
            return self.window_detached_surface_displayed(&focused).then(|| {
                AboveSuspension::Display(
                    fact.detached_surface
                        .as_ref()
                        .expect("detached fact checked above")
                        .output
                        .clone(),
                )
            });
        }
        match fact
            .output
            .clone()
            .or_else(|| self.staged_homing(&focused).map(|home| home.output))
        {
            Some(output) => Some(AboveSuspension::Display(output)),
            None => Some(AboveSuspension::Unknown),
        }
    }

    /// Whether this suspension blocks a `true` acquire/reacquire/
    /// decoration for `window`: always under `Unknown`, otherwise only
    /// where the display predicate below suspends it. Never mints a
    /// targeted `false` on its own.
    fn above_true_blocked(
        &self,
        suspension: &AboveSuspension,
        window: &WindowId,
        home: &DomainKey,
    ) -> bool {
        matches!(suspension, AboveSuspension::Unknown)
            || self.above_suspended(suspension, window, home)
    }

    /// The one focused-fullscreen suspension predicate, shared by every
    /// acquire/release/reacquire/retry/policy/decoration check. Display
    /// level only, preferring the float's observed physical output when
    /// known: a float physically on another display is unchanged even
    /// when its logical home is the fullscreen display, and a float
    /// proven on a non-current host-owned native desktop is unchanged
    /// even when its frame output is the fullscreen display and it
    /// reads not host-hidden. Otherwise a float physically visible on
    /// the display suspends whatever its logical home (displaced,
    /// crossed, mid-move), and homed sticky / shown-view floats there
    /// suspend when their physical output is this display or unread.
    /// `Unknown` suspends nothing targeted.
    fn above_suspended(
        &self,
        suspension: &AboveSuspension,
        window: &WindowId,
        home: &DomainKey,
    ) -> bool {
        let AboveSuspension::Display(output) = suspension else {
            return false;
        };
        let fact = self.world.staged.facts.get(window);
        let sticky =
            self.derived_for(window).sticky || fact.is_some_and(|fact| fact.sticky == Some(true));
        if let Some(fact) = fact
            && let Some(fact_output) = fact.output.as_ref()
        {
            if fact_output != output {
                return false;
            }
            // A proven non-current desktop on this output is not
            // visible over the game - unless sticky, which shows on
            // every desktop (and under a displayed detached surface).
            if !sticky && self.above_on_noncurrent_native_desktop(fact) {
                return false;
            }
            if fact.host_hidden == Some(false) {
                return true;
            }
        }
        if &home.output != output {
            return false;
        }
        if sticky {
            return true;
        }
        self.effective_view(output)
            .is_some_and(|workspace| workspace == home.workspace.0)
    }

    /// Whether a fact's native membership receipt proves it sits on a
    /// host-owned desktop that is not its output's current view (a
    /// readable ordered current naming another desktop, or a detached
    /// surface currently showing). An unreadable current proves
    /// nothing. Only receipt-carrying (host-owned) facts can match.
    fn above_on_noncurrent_native_desktop(&self, fact: &WindowFact) -> bool {
        let Some(native) = fact.native_workspace.as_deref() else {
            return false;
        };
        let Some(output) = fact.output.as_ref() else {
            return false;
        };
        let Some(row) = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|row| &row.output == output)
        else {
            return false;
        };
        if !row.current_known || !row.native_order.iter().any(|id| id == native) {
            return false;
        }
        if row.detached_current.is_some() {
            return true;
        }
        row.current_native
            .as_deref()
            .is_some_and(|current| current != native)
    }

    /// Whether the adapter declares the `below` fact unavailable. Acquisition
    /// then treats `None` as "not known to be in a below band" instead of
    /// demanding a fabricated negative; a present value stays authoritative.
    fn below_fact_unavailable(&self) -> bool {
        self.connection.capabilities().is_some_and(|caps| {
            caps.unavailable_facts
                .contains(&crate::connection::FactName::Below)
        })
    }

    /// Single mutating above reconcile plus central decoration. Mints on
    /// actual policy transitions (acquire, release, suspension, resume) or
    /// a bounded recovery edge. Publishes one `StateTarget` per producer-owned
    /// binding, skipping latched tombstones.
    pub(crate) fn reconcile_and_decorate_native_above_state(
        &mut self,
        held_scopes: &BTreeSet<DomainKey>,
        windows: &mut [WindowDesire],
    ) {
        if !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.above)
        {
            return;
        }
        let mut seen: BTreeSet<WindowId> = BTreeSet::new();
        let mut float_now: BTreeSet<WindowId> = BTreeSet::new();
        let mut homes: std::collections::BTreeMap<WindowId, DomainKey> =
            std::collections::BTreeMap::new();
        for desire in windows.iter() {
            if !seen.insert(desire.lifetime.clone()) {
                continue;
            }
            let home = self.staged_homing(&desire.lifetime).unwrap_or(DomainKey {
                output: desire.output.clone(),
                workspace: WorkspaceId(desire.workspace.clone()),
            });
            if desire.floating || self.world.floating_scopes.contains(&home) {
                float_now.insert(desire.lifetime.clone());
            }
            homes.insert(desire.lifetime.clone(), home);
        }
        let suspended = self.above_suspension();
        // Settled lifecycle Above policy housekeeping: entries for
        // lifetimes that left vanish, and a native preowned-above read
        // drops a retained latch exactly like the binding latch reset
        // below. Never consulted on ordinary paths without an entry.
        {
            let policy = &mut self.world.settlement.above_policy;
            policy.retain(|window, entry| {
                (self.world.workspace.members.contains_key(window)
                    || self.world.staged.facts.contains_key(window))
                    && !(entry.latched
                        && self
                            .world
                            .staged
                            .facts
                            .get(window)
                            .is_some_and(|fact| fact.above == Some(true)))
            });
        }
        // Latch reset: native preowned-above drops the latch untouched.
        let mut unlatch: Vec<(WindowId, StateProperty)> = Vec::new();
        for ((window, property), binding) in self.world.settlement.retained_states.iter() {
            if *property != StateProperty::Above {
                continue;
            }
            let Some(meta) = binding.above_meta() else {
                continue;
            };
            if !meta.latched {
                continue;
            }
            if self
                .world
                .staged
                .facts
                .get(window)
                .is_some_and(|fact| fact.above == Some(true))
            {
                unlatch.push((window.clone(), *property));
            }
        }
        for key in unlatch {
            self.world.settlement.retained_states.remove(&key);
        }
        // External below on any core-owned producer binding relinquishes
        // into a latched binding in place: bookkeeping only, preserving the
        // exact tuple/pending/spent/disposition, regardless of target
        // polarity or attempt disposition. No write, no row, no reacquire.
        // External above-clear only applies to proven true: a pending false
        // transition legitimately reads false, so it must never be
        // misread as an external clear.
        for ((window, property), binding) in self.world.settlement.retained_states.iter_mut() {
            if *property != StateProperty::Above {
                continue;
            }
            let crate::world_state::StateBindingMeta::Above(meta) = &mut binding.meta else {
                continue;
            };
            if meta.latched {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            if fact.below == Some(true)
                || (binding.target.value
                    && binding.disposition == AttemptOutcome::Applied
                    && fact.above == Some(false))
            {
                meta.latched = true;
            }
        }
        // Settled Above policy mirrors the binding latch rule without any
        // retired target or receipt: proven ownership whose fresh fact
        // externally cleared (`above == Some(false)`) or dropped below
        // relinquishes into the latch, which blocks reacquisition below
        // exactly like a latched tombstone. Ownership is never re-asked
        // for on its own: an `above == Some(false)` fact on a still-
        // floating owned window latches here instead of minting an
        // unasked reacquire.
        for (window, entry) in self.world.settlement.above_policy.iter_mut() {
            if !entry.owned || entry.latched {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            if fact.below == Some(true) || fact.above == Some(false) {
                entry.owned = false;
                entry.latched = true;
            }
        }
        let revision = self.world.state_revision + 1;
        // Acquire: newly eligible safe floats with explicit false stacking
        // facts mint exactly one unspent true target. Suspended scopes,
        // latched tombstones, and a full binding table mint nothing.
        // Running count keeps the bound exact; replacements below reuse keys.
        let mut acquire: Vec<(WindowId, DomainKey)> = Vec::new();
        let mut used = self.world.settlement.retained_states.len();
        for window in &float_now {
            let key = (window.clone(), StateProperty::Above);
            let recovery = if let Some(binding) = self.world.settlement.retained_states.get(&key) {
                // Failed releases keep ownership and retry in the release
                // lane below; acquisition only recovers a failed true try.
                if !self.world.staged.recovery_epoch_advanced
                    || !binding.target.value
                    || !matches!(
                        binding.disposition,
                        AttemptOutcome::PossiblyExecuted | AttemptOutcome::RefusedProven
                    )
                    || !binding.above_meta().is_some_and(|meta| !meta.latched)
                    || self
                        .world
                        .settlement
                        .above_recovery_retries
                        .get(window)
                        .is_some_and(|used| *used >= MAX_LIFETIME_RECOVERY_RETRIES)
                {
                    continue;
                }
                true
            } else {
                false
            };
            // A retained external-clear latch blocks reacquisition
            // exactly like a latched tombstone binding.
            if self
                .world
                .settlement
                .above_policy
                .get(window)
                .is_some_and(|policy| policy.latched)
            {
                continue;
            }
            let home = homes.get(window).cloned().unwrap_or_else(|| {
                self.staged_homing(window).unwrap_or(DomainKey {
                    output: crate::directional::OutputId(String::new()),
                    workspace: WorkspaceId(String::new()),
                })
            });
            if suspended
                .as_ref()
                .is_some_and(|suspension| self.above_true_blocked(suspension, window, &home))
            {
                continue;
            }
            if !self.above_publish_healthy(held_scopes, window, &home, false) {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            // `below` is an adapter-producible fact on some platforms only.
            // When the adapter declares it unavailable, `None` means "not
            // known to be in a below band", not "safe to raise blindly":
            // acquisition still requires an explicit above=false, and a
            // platform that does produce the fact must still prove
            // below=false. A fabricated negative is never assumed.
            let below_unavailable = self.below_fact_unavailable();
            if fact.above != Some(false) || (fact.below != Some(false) && !below_unavailable) {
                continue;
            }
            // An unavailable `below` fact cannot prove a below band, but a
            // present true is still authoritative and refuses acquisition.
            if fact.below == Some(true) {
                continue;
            }
            if recovery {
                // The healthy mint below replaces this failed acquire;
                // spend a lifetime slot only when it can publish now.
                *self
                    .world
                    .settlement
                    .above_recovery_retries
                    .entry(window.clone())
                    .or_default() += 1;
            } else {
                if used >= MAX_RETAINED_STATE_BINDINGS {
                    continue;
                }
                used += 1;
            }
            self.world.settlement.above_policy.remove(window);
            acquire.push((window.clone(), home));
        }
        // Release/suspend/resume over producer-owned bindings only (manual
        // settlement-era inserts carry no above_meta and stay untouched).
        let mut release: Vec<(WindowId, DomainKey, bool)> = Vec::new();
        let mut reacquire: Vec<(WindowId, DomainKey)> = Vec::new();
        let mut drop_unowned: Vec<(WindowId, StateProperty)> = Vec::new();
        // Unattempted `false` bindings are never rewritten in place:
        // no receipt yet does not prove the adapter has not executed
        // them. Their correlation is retained below and Controlled
        // decoration is withheld once suspension is proven over; an
        // actual later receipt settles the binding and resumes above.
        for ((window, property), binding) in self.world.settlement.retained_states.iter() {
            if *property != StateProperty::Above {
                continue;
            }
            let Some(meta) = binding.above_meta() else {
                continue;
            };
            if meta.latched {
                continue;
            }
            let floating = float_now.contains(window);
            let home = self
                .staged_homing(window)
                .unwrap_or_else(|| meta.home.clone());
            if binding.target.value {
                if binding.disposition != AttemptOutcome::Applied {
                    if !floating {
                        drop_unowned.push((window.clone(), StateProperty::Above));
                    }
                    continue;
                }
                if floating {
                    // Suspension: proven true under focused fullscreen mints
                    // false. The overlay subject holds via health, never here.
                    if suspended
                        .as_ref()
                        .is_some_and(|suspension| self.above_suspended(suspension, window, &home))
                        && self.above_publish_healthy(held_scopes, window, &home, true)
                    {
                        release.push((window.clone(), home, false));
                    }
                    continue;
                }
                // Float->tile: release false only after acquire proof.
                // Unproven bindings drop with no owned change and no write.
                if !self.above_publish_healthy(held_scopes, window, &home, false) {
                    continue;
                }
                release.push((window.clone(), home, false));
            } else if floating && binding.disposition == AttemptOutcome::Applied {
                // Proven false that floats again in a healthy unsuspended
                // scope is a fresh transition (release- or suspension-false
                // resume), never a spent retry: opposite value, new revision.
                if suspended
                    .as_ref()
                    .is_some_and(|suspension| self.above_true_blocked(suspension, window, &home))
                {
                    continue;
                }
                if !self.above_publish_healthy(held_scopes, window, &home, false) {
                    continue;
                }
                let Some(fact) = self.world.staged.facts.get(window) else {
                    continue;
                };
                if fact.above != Some(false)
                    || (fact.below != Some(false) && !self.below_fact_unavailable())
                    || fact.below == Some(true)
                {
                    continue;
                }
                reacquire.push((window.clone(), home));
            } else if (!floating
                || suspended
                    .as_ref()
                    .is_some_and(|suspension| self.above_suspended(suspension, window, &home)))
                && binding.spent
                && matches!(
                    binding.disposition,
                    AttemptOutcome::PossiblyExecuted | AttemptOutcome::RefusedProven
                )
                && self.world.staged.recovery_epoch_advanced
                && !self
                    .world
                    .settlement
                    .above_recovery_retries
                    .get(window)
                    .is_some_and(|used| *used >= MAX_LIFETIME_RECOVERY_RETRIES)
            {
                // R3 failed release: a healthy recovery edge re-mints the
                // same false target inside the shared lifetime budget.
                // Exhaustion keeps the failed binding and stops writing.
                // Only a floating (hence suspension) retry passes the
                // Window fence; a float-to-tile retry does not.
                if !self.above_publish_healthy(held_scopes, window, &home, floating) {
                    continue;
                }
                // Mirror publication's direction-aware stack gate: a
                // retry that could only publish held must not spend
                // budget. `below` absent is readable only when the adapter
                // declares it unavailable; a present true or unreadable
                // value is never a healthy false release.
                let Some(fact) = self.world.staged.facts.get(window) else {
                    continue;
                };
                let below_ok = fact.below == Some(false)
                    || (fact.below.is_none() && self.below_fact_unavailable());
                if fact.above != Some(true) || !below_ok {
                    continue;
                }
                release.push((window.clone(), home, true));
            }
        }
        // Settled owned-policy release: proven ownership surviving a
        // lifecycle rebind carries no binding, so the binding lanes above
        // cannot see it (float->tile would never clean up, and a later
        // false fact could reacquire unasked). Mirror the ordinary lanes
        // here with a FRESH false target (new revision, no old target or
        // receipt): float->tile, or suspension on the suspended scope, in
        // a healthy readable scope whose fact still reads `above` true
        // with a readable below. The policy entry is consumed by the
        // mint; anything else (unreadable, already false, latched) stays
        // policy for the latch/acquire lanes.
        let mut policy_release: Vec<(WindowId, DomainKey)> = Vec::new();
        for (window, entry) in self.world.settlement.above_policy.iter() {
            if !entry.owned || entry.latched {
                continue;
            }
            if self
                .world
                .settlement
                .retained_states
                .contains_key(&(window.clone(), StateProperty::Above))
            {
                continue;
            }
            let floating = float_now.contains(window);
            let home = self
                .staged_homing(window)
                .unwrap_or_else(|| entry.home.clone());
            let suspended_here = suspended
                .as_ref()
                .is_some_and(|suspension| self.above_suspended(suspension, window, &home));
            if floating && !suspended_here {
                continue;
            }
            if !self.above_publish_healthy(held_scopes, window, &home, floating && suspended_here) {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            let below_ok = fact.below == Some(false)
                || (fact.below.is_none() && self.below_fact_unavailable());
            if fact.above != Some(true) || !below_ok {
                continue;
            }
            if used >= MAX_RETAINED_STATE_BINDINGS {
                continue;
            }
            used += 1;
            policy_release.push((window.clone(), home));
        }
        let policy_release_windows: Vec<WindowId> = policy_release
            .iter()
            .map(|(window, _)| window.clone())
            .collect();
        for (window, home) in acquire.into_iter().chain(reacquire) {
            self.world.settlement.retained_states.insert(
                (window.clone(), StateProperty::Above),
                crate::world_state::RetainedStateBinding {
                    target: crate::world_state::RetainedStateTarget {
                        window: window.clone(),
                        property: StateProperty::Above,
                        value: true,
                        revision,
                    },
                    pending: None,
                    spent: false,
                    disposition: AttemptOutcome::Unattempted,
                    issued_obs: self.world.staged.observation.observation_seq,
                    meta: crate::world_state::StateBindingMeta::Above(NativeAboveMeta {
                        home,
                        latched: false,
                    }),
                },
            );
        }
        for (window, home, retry) in release.into_iter().chain(
            policy_release
                .into_iter()
                .map(|(window, home)| (window, home, false)),
        ) {
            if retry {
                *self
                    .world
                    .settlement
                    .above_recovery_retries
                    .entry(window.clone())
                    .or_default() += 1;
            }
            self.world.settlement.retained_states.insert(
                (window.clone(), StateProperty::Above),
                crate::world_state::RetainedStateBinding {
                    target: crate::world_state::RetainedStateTarget {
                        window: window.clone(),
                        property: StateProperty::Above,
                        value: false,
                        revision,
                    },
                    pending: None,
                    spent: false,
                    disposition: AttemptOutcome::Unattempted,
                    issued_obs: self.world.staged.observation.observation_seq,
                    meta: crate::world_state::StateBindingMeta::Above(NativeAboveMeta {
                        home,
                        latched: false,
                    }),
                },
            );
        }
        for key in drop_unowned {
            self.world.settlement.retained_states.remove(&key);
        }
        // The fresh release bindings above now own the cleanup; their
        // policy entries must not linger as a second authority.
        for window in policy_release_windows {
            self.world.settlement.above_policy.remove(&window);
        }
        // Central decoration: producer-owned bindings publish exactly one
        // Above row except latched tombstones (no row). Commandless always:
        // command_seq None. Spent bindings never reauthorize on steady
        // observations. True targets hold (never
        // Controlled) on the suspended scope; false transitions stay
        // Controlled there.
        for desire in windows.iter_mut() {
            let window = desire.lifetime.clone();
            let Some(binding) = self
                .world
                .settlement
                .retained_states
                .get(&(window.clone(), StateProperty::Above))
            else {
                continue;
            };
            let Some(meta) = binding.above_meta() else {
                continue;
            };
            if meta.latched {
                continue;
            }
            if desire
                .state
                .iter()
                .any(|row| row.property == StateProperty::Above)
            {
                continue;
            }
            let home = self.staged_homing(&window).unwrap_or(meta.home.clone());
            let derived = self.derived_for(&window);
            let excluded_lane =
                self.is_excluded_window(&window) || derived.excluded || derived.own_excluded;
            let suspended_true = binding.target.value
                && suspended
                    .as_ref()
                    .is_some_and(|suspension| self.above_true_blocked(suspension, &window, &home));
            let suspended_here = suspended
                .as_ref()
                .is_some_and(|suspension| self.above_suspended(suspension, &window, &home));
            // A retained unspent false on a still-floating window whose
            // suspension cause is proven over (including raw above
            // already false) is stale: withhold Controlled so it is
            // neither republished nor read as an external clear. Under
            // Unknown nothing is proven over; float-to-tile falses
            // (not floating) keep ordinary semantics.
            let stale_unspent_false = !binding.target.value
                && !binding.spent
                && binding.disposition == AttemptOutcome::Unattempted
                && float_now.contains(&window)
                && !matches!(&suspended, Some(AboveSuspension::Unknown))
                && !suspended_here;
            let suspension_release =
                !binding.target.value && suspended_here && float_now.contains(&window);
            // Direction-aware stacking veto: true targets need readable
            // above false, below false is universal. Never a global
            // above-false gate: an owned false release from raw above true
            // stays reachable. An adapter that declares `below` unavailable
            // (Windows) has no below band to prove, so its `None` is not a
            // veto; a present `below: true` always is.
            let below_ok = self.world.staged.facts.get(&window).is_some_and(|fact| {
                fact.below == Some(false) || (fact.below.is_none() && self.below_fact_unavailable())
            });
            // Direction-symmetric: a false target publishes Controlled
            // only while the native fact still reads true. An
            // already-false fact is never republished, so a deliberate
            // user clear under a retained unspent false cannot be
            // settled Applied by a no-op receipt and later undone; a
            // genuine late receipt for the original target still
            // correlates and resumes above on its own.
            let stack_ok = self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| below_ok && fact.above == Some(!binding.target.value));
            let controlled = !binding.spent
                && !suspended_true
                && !stale_unspent_false
                && stack_ok
                && self.above_publish_healthy(held_scopes, &window, &home, suspension_release);
            let authority = if controlled {
                ScopeAuthority::Controlled
            } else if excluded_lane {
                ScopeAuthority::Untouched
            } else if self.world.staged.gesture_barrier {
                ScopeAuthority::Hold(HoldReason::GestureBarrier)
            } else if !self.world.staged.observation.inventory_complete {
                ScopeAuthority::Hold(HoldReason::IncompleteInventory)
            } else if self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| fact.minimized == Some(true))
            {
                ScopeAuthority::Hold(HoldReason::Minimized)
            } else if let Some(reason) = self.world.hold_reasons.get(&home).copied() {
                ScopeAuthority::Hold(reason)
            } else {
                ScopeAuthority::Hold(HoldReason::Unreadable)
            };
            desire.state.push(StateTarget {
                property: StateProperty::Above,
                value: binding.target.value,
                authority,
                command_seq: None,
                automatic_clear: false,
            });
        }
    }

    /// Healthy-publish gate: staged readable facts with no veto. Unknown
    /// stacking facts (`above`/`below` None) fail here only for the
    /// mint path via explicit `Some(false)` checks; decoration reuses
    /// the same gate so unhealthy bindings publish Hold, never Controlled.
    /// `suspension_release` (a focused-fullscreen suspension `false`
    /// mint/retry/policy release/decoration only) is exempt from the
    /// `TransferKind::Window` fence; true targets and ordinary
    /// float-to-tile releases are not.
    fn above_publish_healthy(
        &self,
        held_scopes: &BTreeSet<DomainKey>,
        window: &WindowId,
        home: &DomainKey,
        suspension_release: bool,
    ) -> bool {
        if !self.world.staged.observation.inventory_complete || self.world.staged.gesture_barrier {
            return false;
        }
        if held_scopes.contains(home) {
            return false;
        }
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return false;
        }
        if !self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == *home && domain.readable)
        {
            return false;
        }
        if !suspension_release
            && self.world.settlement.retained.iter().any(
                |transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if w == window),
            )
        {
            return false;
        }
        if !(self.world.engine_knows_window_any(window)
            || self.world.workspace.members.contains_key(window)
            // Floating scopes host no session, so retained knowledge only
            // arrives one report later via post-publish membership
            // convergence: staged homing on the readable floating scope is
            // the first-report evidence.
            || (self.world.floating_scopes.contains(home)
                && self.staged_homing(window).as_ref() == Some(home)))
        {
            return false;
        }
        match self.world.staged.facts.get(window) {
            Some(fact) => {
                if fact.minimized == Some(true)
                    || fact.host_hidden != Some(false)
                    || fact.fullscreen == Some(true)
                    || fact.maximized == Some(true)
                {
                    return false;
                }
                if fact.above.is_none() || (fact.below.is_none() && !self.below_fact_unavailable())
                {
                    return false;
                }
            }
            None => return false,
        }
        let derived = self.derived_for(window);
        !(derived.hold
            || derived.hidden
            || derived.overlay_fullscreen
            || derived.overlay_maximized
            || derived.excluded
            || derived.own_excluded)
    }
}
