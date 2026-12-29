use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_commands::CommandApplied;
use crate::world_engine::{KIND_FOCUS, MSG_FOCUS};
use crate::world_report::{
    FocusRequestCause, HoldReason, OneShotEffect, ScopeAuthority, TransferKind, VisibilityTarget,
    WindowDesire,
};
use crate::world_transaction::WorldTransaction;

use super::types::{
    PendingSelection, RetainedSelection, SelectionTarget, ViewTargetVerdict,
    selection_known_outputs,
};

impl WorldTransaction<'_> {
    /// Whether one resolved selection focus target may take the
    /// native-free suppression-capable route: no host-owned domains,
    /// handshake suppression support, and a known-safe per-window preimage
    /// mirroring the composed sticky visibility gates (suppression
    /// available, known visibility pair, native ownership known, non-
    /// minimized, non-hidden, non-fullscreen, capability-gated maximize,
    /// no derived hold/hide/overlay, no exclusion lane). Composed-sticky
    /// members stay with the sticky producer. Raw project suppression
    /// ownership is not host hiding and never blocks eligibility, and
    /// native-owned windows never take this route.
    pub(crate) fn selection_route_eligible(
        &self,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if self.connection.host_owned_workspace_domains() {
            return false;
        }
        if !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.window_suppression)
        {
            return false;
        }
        if self.world.intent.restored_sticky.contains_key(window) {
            return false;
        }
        if held_scopes.contains(home) {
            return false;
        }
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        if fact.suppression_available != Some(true) {
            return false;
        }
        if fact.visibility.visible.is_none() || fact.visibility.suppression_owned.is_none() {
            return false;
        }
        if fact.minimized == Some(true) {
            return false;
        }
        let owned_supported = self.connection.capabilities().is_none_or(|caps| {
            !caps
                .unavailable_facts
                .contains(&crate::connection::FactName::Owned)
        });
        if owned_supported && fact.owned != Some(false) {
            return false;
        }
        if !owned_supported && fact.owned == Some(true) {
            return false;
        }
        // State-neutral suppression (contract amendment 2026-12-24):
        // the minimised/host-hidden/fullscreen/maximised facts and the
        // derived hidden/overlay flags do not withhold a route target.
        // Classification and every other gate (readable suppression and
        // visibility facts, holds, exclusions) are unchanged.
        let state_neutral = self.connection.state_neutral_suppression();
        if !state_neutral {
            if fact.minimized != Some(false)
                || fact.host_hidden != Some(false)
                || fact.fullscreen != Some(false)
            {
                return false;
            }
            let maximize_supported = self
                .connection
                .capabilities()
                .is_some_and(|caps| caps.maximize);
            if maximize_supported && fact.maximized != Some(false) {
                return false;
            }
        }
        let derived = self.derived_for(window);
        !(derived.hold
            || (!state_neutral
                && (derived.hidden || derived.overlay_fullscreen || derived.overlay_maximized))
            || derived.excluded
            || derived.own_excluded)
    }

    /// Latest intent wins on a changed selection: drop retained active
    /// scopes, per-window targets, and awaitShown bindings for every
    /// affected output. The focus route re-grants below at publish; a
    /// non-focus route completes nothing and leaves the dropped scope
    /// without stale controlled targets.
    pub(crate) fn prune_selection_for_outputs(&mut self, affected: &[OutputId]) {
        let focus = &mut self.world.focus;
        if let Some(pending) = focus.pending_focus.as_ref().filter(|pending| {
            affected.contains(&pending.output)
                && pending.cause == FocusRequestCause::ExplicitCommand
                && pending.after_shown.is_some()
        }) {
            if focus.pending_warp.as_ref().is_some_and(|warp| {
                pending.window_id() == Some(&warp.target)
                    && warp.revision == pending.issued_revision
            }) {
                focus.pending_warp = None;
            }
            focus.pending_focus = None;
            self.seed_focus_cursor();
        }
        self.world
            .settlement
            .selection_scopes
            .retain(|output, _| !affected.contains(output));
        self.world
            .settlement
            .selection_targets
            .retain(|_, entry| !affected.contains(&entry.home.output));
        self.world
            .settlement
            .retained_selection
            .retain(|output, _| !affected.contains(output));
        if let Some(pending) = self.scratch.pending_selection.as_ref().filter(|pending| {
            pending
                .affected_outputs
                .iter()
                .any(|out| affected.contains(out))
        }) {
            self.scratch.pruned_selection_command = pending.command_seq;
            self.scratch.pending_selection = None;
        }
        // Latest intent wins over policy carriers too: a command on an
        // overlapping output supersedes the policy pending there (policy
        // never supersedes a command).
        self.scratch.pending_policy_selections.retain(|pending| {
            !pending
                .affected_outputs
                .iter()
                .any(|out| affected.contains(out))
        });
    }

    /// Whether one resolved selection focus target may take the
    /// host-owned native route: host-owned domains only, with the same
    /// awaitShown carrier as the native-free route but native desktop
    /// obligations (no per-window targets, no suppression demand). The
    /// target must be a plausible arrival subject: live fact, homed,
    /// readable classification, non-minimized. Off-desktop
    /// `visibility.visible=false` is normal pre-arrival and never blocks;
    /// native ownership never blocks (every member on this lane is
    /// native-owned).
    pub(crate) fn host_selection_route_eligible(
        &self,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if !self.connection.host_owned_workspace_domains() {
            return false;
        }
        if held_scopes.contains(home) {
            return false;
        }
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        if fact.minimized == Some(true) {
            return false;
        }
        let derived = self.derived_for(window);
        !(derived.excluded || derived.own_excluded || derived.hold || derived.hidden)
    }

    /// Hard per-window skip shared by the grant-time map build and the
    /// late-admission pass: held, excluded, and composed-sticky windows
    /// never take selection targets, and native-owned or minimized or
    /// factless windows take none either (authority gates in
    /// [`Self::decorate_selection_visibility`] still decide Controlled
    /// versus Hold for every granted target).
    fn selection_member_blocked(&self, window: &WindowId) -> bool {
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return true;
        }
        if self.world.intent.restored_sticky.contains_key(window) {
            return true;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return true;
        };
        if fact.owned == Some(true) {
            return true;
        }
        if fact.minimized == Some(true) && !self.connection.state_neutral_suppression() {
            return true;
        }
        // A transient whose root owner is unreadable or unmanaged (or
        // in a cycle) is not homed from that root and takes no target:
        // its family stays shown (contract amendment 2026-12-24).
        if !self.connection.host_owned_workspace_domains()
            && matches!(
                self.transient_root(window),
                crate::world_members::TransientRoot::Broken
            )
        {
            return true;
        }
        false
    }

    /// Central view reconcile for every active selection scope, before
    /// publication: any view change that bypassed the selection command
    /// path (follow sends, migrations, adoption, policy swaps) must not
    /// leave stale controlled targets behind. When the known current view
    /// of a scoped output differs from every registered selected home,
    /// latest intent wins: the scope, its per-window targets, and the old
    /// await binding on that output are superseded without granting new
    /// authority. An outstanding retained view flight targeting a selected
    /// home is the selection command path itself (actuation still proving),
    /// never a bypass, so those outputs wait for the flight. An own
    /// correlated refusal (proven refusal with an unchanged readable
    /// preimage that still echoes) is likewise never newer external
    /// input: the historical accounting pends with its latched raw,
    /// effect, and snapshot until the first exact-tuple feedback lands
    /// (or a genuinely newer intent, third-location move, output loss, or
    /// close supersedes through the existing paths). Unknown views (no
    /// ring), held selected scopes, and incomplete inventories never
    /// prove a change. A pending new select applies after this reconcile,
    /// so `retain_view`'s own prune still owns the superseding intent.
    pub(crate) fn reconcile_selection_scopes(&mut self, held_scopes: &BTreeSet<DomainKey>) {
        if self.world.settlement.selection_scopes.is_empty()
            || !self.world.staged.observation.inventory_complete
        {
            return;
        }
        let mut stale: Vec<OutputId> = Vec::new();
        for (output, scope) in &self.world.settlement.selection_scopes {
            if scope.selected.iter().any(|home| held_scopes.contains(home)) {
                continue;
            }
            let own_flight = self.world.settlement.retained.iter().any(|retained| {
                matches!(retained.target.kind, TransferKind::View)
                    && scope.selected.iter().any(|home| {
                        home.output == retained.target.target_output
                            && home.workspace.0 == retained.target.target_workspace
                    })
            });
            if own_flight {
                continue;
            }
            // A detached planned binding keeps every sibling obligation
            // alive past a settled/refused key: a logical echo on any
            // covered output never retires the binding while another
            // planned output is still pending. This guard runs before the
            // legacy effect-gated departing-echo and key-only removal
            // branches below.
            let planned_pending =
                self.world
                    .settlement
                    .retained_selection
                    .values()
                    .any(|binding| {
                        let detached_family = binding
                            .view_targets
                            .values()
                            .any(|target| target.detached_destination.is_some());
                        binding.view_targets.contains_key(output)
                            && detached_family
                            && binding
                                .view_targets
                                .values()
                                .any(|target| target.is_pending())
                    });
            if planned_pending {
                continue;
            }
            // An own refusal that retired the flight above still echoes
            // its preimage: not external supersession, so the binding
            // pends for its feedback instead of dropping silently.
            if self.selection_refusal_pends(output) {
                continue;
            }
            let Some(current) = self.effective_view(output) else {
                continue;
            };
            let matches = scope
                .selected
                .iter()
                .any(|home| home.output == *output && home.workspace.0 == current);
            if !matches {
                // Common departing-echo tolerance for focus-bearing
                // bindings: the adapter echo still names the scope's
                // departing home while the selection proves (a follow
                // keeps no view flight, so no own_flight guards the
                // initial echo; native-free bindings mint no native
                // obligation either). Revision-joined: an unrelated output
                // grant over shared workspace text never keeps the scope.
                // Exact selected-home coverage (not just the focus
                // workspace id) so a native-free migration with distinct
                // selected workspaces on each output tolerates lag on
                // either leg. A genuine third-location echo still drops
                // through the normal path below. Effect-gated so focusless
                // (no effect) keeps the existing removal; selected-covered
                // via the scope (not the native view_targets map) so both
                // lanes share one guard.
                let departing_echo =
                    self.world
                        .settlement
                        .retained_selection
                        .values()
                        .any(|binding| {
                            binding.effect.is_some()
                                && scope.rev == binding.rev
                                && scope
                                    .selected
                                    .iter()
                                    .any(|selected| binding.selected.contains(selected))
                                && scope.departing.iter().any(|home| {
                                    home.output == *output && home.workspace.0 == current
                                })
                        });
                if departing_echo {
                    // Explicit superseding View flight to the departing
                    // home restores the prior supersession drop: a
                    // redundant select back home mints a fresh View flight
                    // via retain_view_inner, while a follow keeps no view
                    // flight at all.
                    let superseding_view = self.world.settlement.retained.iter().any(|retained| {
                        matches!(retained.target.kind, TransferKind::View)
                            && retained.target.target_output == *output
                            && retained.target.target_workspace == current
                    });
                    if !superseding_view {
                        continue;
                    }
                }
                // Shared host-owned focus-bearing bindings are keyed by the
                // focus output but obligate every affected output. A
                // non-focus output still echoing its frozen departing home
                // is merely outstanding while the key output already proves
                // the selection: keep the scope so a later genuine
                // third-location move still drops the covering binding
                // through the normal path. Native-free migration bindings
                // leave view_targets empty but obligate both outputs via
                // the frozen selected/affected association, so the same
                // non-key cover applies there, focus-bearing and focusless
                // alike (effect-gated only for host-owned bindings, whose
                // focusless form keeps key-only removal). Key-proven-gated
                // so a superseding redundant select back home (key itself
                // stale) still drops.
                let outstanding =
                    self.world
                        .settlement
                        .retained_selection
                        .iter()
                        .any(|(key, binding)| {
                            if binding.effect.is_none() && !binding.view_targets.is_empty() {
                                return false;
                            }
                            let covers = binding.view_targets.contains_key(output)
                                || (binding.view_targets.is_empty()
                                    && *output != *key
                                    && binding.affected.contains(output));
                            if !covers {
                                return false;
                            }
                            if !scope
                                .departing
                                .iter()
                                .any(|home| home.output == *output && home.workspace.0 == current)
                            {
                                return false;
                            }
                            if let Some(target) = binding.view_targets.get(key) {
                                return self.effective_view(key).as_ref()
                                    == Some(&target.home.workspace.0);
                            }
                            // Native-free cover: the key output already shows its
                            // frozen selected home.
                            binding
                                .selected
                                .iter()
                                .find(|home| home.output == *key)
                                .is_some_and(|home| {
                                    self.effective_view(key).as_ref() == Some(&home.workspace.0)
                                })
                        });
                if outstanding {
                    continue;
                }
                stale.push(output.clone());
            }
        }
        // Shared host-owned focus-bearing bindings are keyed by the focus
        // output but obligate every affected output. A stale non-focus
        // output drops the whole covering binding. Native-free migration
        // bindings leave view_targets empty but cover both outputs via
        // the frozen affected association, so a stale non-key output
        // drops the whole covering binding there too (never leaving the
        // destination grant alive), focus-bearing and focusless alike;
        // only host-owned focusless and single-output native-free
        // bindings keep key-only removal. Departing echoes never reach
        // this filter: they stay out of stale above.
        let covered: Vec<OutputId> = self
            .world
            .settlement
            .retained_selection
            .iter()
            .filter(|(key, binding)| {
                // Never erase a detached-family binding while any sibling
                // output's typed verdict is still pending, even if a covering
                // scope went stale: the terminal owns that final removal.
                // Ordinary Desktop obligations (no detached destination at
                // all) keep the legacy supersession drop.
                let detached_family = binding
                    .view_targets
                    .values()
                    .any(|target| target.detached_destination.is_some());
                if detached_family
                    && binding
                        .view_targets
                        .values()
                        .any(|target| target.is_pending())
                {
                    return false;
                }
                if stale.contains(*key) {
                    return true;
                }
                if binding.effect.is_none() && !binding.view_targets.is_empty() {
                    return false;
                }
                stale.iter().any(|output| {
                    binding.view_targets.contains_key(output)
                        || (binding.view_targets.is_empty()
                            && *key != output
                            && binding.affected.contains(output))
                })
            })
            .map(|(key, _)| key.clone())
            .collect();
        for output in &stale {
            self.world.settlement.selection_scopes.remove(output);
            self.world
                .settlement
                .selection_targets
                .retain(|_, entry| entry.home.output != *output);
        }
        for output in covered {
            self.world.settlement.retained_selection.remove(&output);
        }
    }

    /// Whether one scoped output's retained selection binding pends on its
    /// own proven refusal: the latched exact-tuple raw refuses the frozen
    /// native obligation with an unchanged readable preimage that still
    /// echoes. Newer commands prune elsewhere; third-location echoes,
    /// output loss, and closes never satisfy this gate, so genuine
    /// supersession still drops through the existing paths.
    fn selection_refusal_pends(&self, output: &OutputId) -> bool {
        // Keyed binding first (original behavior); a shared host-owned
        // focus-bearing binding is keyed by its focus output, so a stale
        // non-focus output falls back to the covering binding whose
        // view_targets obligate it. Effect-gated: native-free bindings
        // leave view_targets empty and focusless bindings mint no effect,
        // so both keep key-only lookup.
        let binding = match self.world.settlement.retained_selection.get(output) {
            Some(binding) => binding,
            None => match self
                .world
                .settlement
                .retained_selection
                .values()
                .find(|binding| {
                    binding.effect.is_some() && binding.view_targets.contains_key(output)
                }) {
                Some(binding) => binding,
                None => return false,
            },
        };
        let Some(target) = binding.view_targets.get(output) else {
            return false;
        };
        // Only a latched exact preimage refusal keeps the scope pending.
        let ViewTargetVerdict::Refused(preimage) = &target.verdict else {
            return false;
        };
        // The refused preimage still being the coherent physical current is
        // the unchanged readable typed preimage; a gap, a newer known
        // current, or another surface drops through the normal paths.
        self.physical_current_ref(output).as_ref() == Some(preimage)
    }

    /// Carry the pending selection into the retained per-window target map
    /// from post-command post-restage homing. Show entries cover members
    /// homed to a newly selected home, hide entries cover members homed to
    /// a departing home; legacy rows (minimized, held, excluded,
    /// native-owned, composed-sticky) keep their existing lanes. Entries
    /// keep the issuing revision; later facts never rewrite it.
    pub(crate) fn apply_pending_selection(&mut self) {
        let mut pendings: Vec<PendingSelection> = Vec::new();
        if let Some(pending) = self.scratch.pending_selection.clone() {
            pendings.push(pending);
        }
        pendings.extend(self.scratch.pending_policy_selections.iter().cloned());
        for pending in &pendings {
            self.apply_one_pending_selection(pending);
        }
    }

    /// Carry one pending selection into the retained per-window target
    /// map, same grant rules for command and policy carriers.
    fn apply_one_pending_selection(&mut self, pending: &PendingSelection) {
        self.world
            .settlement
            .selection_targets
            .retain(|_, entry| !pending.affected_outputs.contains(&entry.home.output));
        // Host-owned (focus-bearing and focusless alike) freezes native
        // selector obligations only:
        // per-window visibility targets stay null (no LastWrite is ever
        // permitted for native-homed windows, and decorating publishes
        // nothing on this lane), so an empty target set here is the
        // obligation set, never a gap.
        if self.connection.host_owned_workspace_domains() {
            return;
        }
        let selected: BTreeSet<DomainKey> = pending.selected.iter().cloned().collect();
        let departing: BTreeSet<DomainKey> = pending.departing.iter().cloned().collect();
        let mut homed: Vec<(WindowId, DomainKey)> = self
            .world
            .staged
            .homing
            .iter()
            .map(|(window, home)| (window.clone(), home.clone()))
            .collect();
        homed.sort();
        for (window, home) in homed {
            let shown = if selected.contains(&home) {
                true
            } else if departing.contains(&home) {
                false
            } else {
                continue;
            };
            if self.selection_member_blocked(&window) {
                continue;
            }
            self.world.settlement.selection_targets.insert(
                window,
                SelectionTarget {
                    home,
                    shown,
                    rev: pending.rev,
                },
            );
        }
        // Commandless policy carriers only: a returning member still
        // observed on the survivor stages at the survivor view, but its
        // retained home was just rekeyed onto the returning workspace,
        // so the retained home grants its frozen show/hide here (the
        // migration-mover grant below is the same shape). Displacement
        // grants the same entry from staged homing above.
        if pending.command_seq.is_none() {
            let mut grants: Vec<(WindowId, DomainKey, bool)> = Vec::new();
            let members: Vec<WindowId> = self.world.workspace.members.keys().cloned().collect();
            for window in members {
                if self
                    .world
                    .staged
                    .homing
                    .get(&window)
                    .is_some_and(|home| selected.contains(home) || departing.contains(home))
                {
                    continue;
                }
                let Some(home) = self.core_homing(&window) else {
                    continue;
                };
                let shown = if selected.contains(&home) {
                    true
                } else if departing.contains(&home) {
                    false
                } else {
                    continue;
                };
                if self.selection_member_blocked(&window) {
                    continue;
                }
                grants.push((window, home, shown));
            }
            grants.sort();
            for (window, home, shown) in grants {
                self.world.settlement.selection_targets.insert(
                    window,
                    SelectionTarget {
                        home,
                        shown,
                        rev: pending.rev,
                    },
                );
            }
        }
        // Native-free whole-workspace migration members ride the
        // committed target home (show) even though staged homing still
        // names the source cell until arrival: the core already moved the
        // mapping, and the frozen binding owns target visibility through
        // the existing completion. Membership still settles independently
        // through the Migration flight plus the frozen arrival brackets;
        // this grant never self-confirms it.
        if !self.connection.host_owned_workspace_domains() {
            let op = pending.parent_op.clone();
            let target = self.world.settlement.retained.iter().find_map(|retained| {
                if matches!(&retained.target.kind, TransferKind::Migration)
                    && retained.target.operation_id == op
                {
                    Some(DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: crate::directional::WorkspaceId(
                            retained.target.target_workspace.clone(),
                        ),
                    })
                } else {
                    None
                }
            });
            if let Some(target) = target {
                let movers: Vec<WindowId> = self
                    .world
                    .settlement
                    .retained
                    .iter()
                    .find(|retained| {
                        matches!(&retained.target.kind, TransferKind::Migration)
                            && retained.target.operation_id == op
                    })
                    .map(|retained| retained.members.clone())
                    .unwrap_or_default();
                for window in movers {
                    if self.selection_member_blocked(&window) {
                        continue;
                    }
                    self.world.settlement.selection_targets.insert(
                        window,
                        SelectionTarget {
                            home: target.clone(),
                            shown: true,
                            rev: pending.rev,
                        },
                    );
                }
            }
        }
    }

    /// Register late admissions against the active output scopes: any
    /// targetless window homed to a retained selected or departing home
    /// gets its own target stamped with the issuing reply revision
    /// (`state_revision + 1`), never the old authorization. Existing
    /// targets keep their revision, and the frozen arrival snapshot is
    /// untouched: late members never join old frozen arrivals. Scoped to
    /// live selection scopes, so a dropped finite grant never blocks a
    /// surviving output's policy and no new effect is resurrected.
    pub(crate) fn admit_selection_late_members(&mut self) {
        if self.connection.host_owned_workspace_domains() {
            return;
        }
        if self.world.settlement.selection_scopes.is_empty() {
            return;
        }
        let rev = self.world.state_revision + 1;
        let mut grants: Vec<(WindowId, DomainKey, bool)> = Vec::new();
        for scope in self.world.settlement.selection_scopes.values() {
            for home in scope.selected.iter().chain(scope.departing.iter()) {
                let shown = scope.selected.contains(home);
                for (window, homed) in &self.world.staged.homing {
                    if homed != home {
                        continue;
                    }
                    // A home-mismatched entry is stale (the finish veto
                    // drops it): the in-scope homing registers fresh
                    // below instead of inheriting the old revision.
                    // Same-home entries keep their revision untouched.
                    // Exception: a policy-granted entry naming the
                    // retained home the outstanding `op-hp-*` window
                    // flight is carrying the window to. While staged
                    // homing still names the survivor view, the
                    // survivor scope's stale overwrite would replace it
                    // with a hide entry, leaving the policy binding
                    // with no switch members: it would complete at the
                    // freeze and retire its `op-dpv-*` view flight
                    // before the window arrives, so the grant stands.
                    let stale = self
                        .world
                        .settlement
                        .selection_targets
                        .get(window)
                        .is_some_and(|entry| entry.home != *homed);
                    if stale
                        && let Some(entry) =
                            self.world.settlement.selection_targets.get(window).cloned()
                        && self.core_homing(window).as_ref() == Some(&entry.home)
                        && self.world.settlement.retained.iter().any(|retained| {
                            retained.policy
                                && matches!(&retained.target.kind, TransferKind::Window(w) if w == window)
                                && retained.target.target_output == entry.home.output
                                && retained.target.target_workspace == entry.home.workspace.0
                        })
                    {
                        continue;
                    }
                    if !stale && self.world.settlement.selection_targets.contains_key(window) {
                        continue;
                    }
                    if self.selection_member_blocked(window) {
                        continue;
                    }
                    grants.push((window.clone(), home.clone(), shown));
                }
            }
        }
        grants.sort();
        for (window, home, shown) in grants {
            self.world
                .settlement
                .selection_targets
                .insert(window, SelectionTarget { home, shown, rev });
        }
    }

    /// Central native-free selection visibility decoration over the
    /// assembled publish rows. Composed-sticky rows keep precedence (they
    /// already carry a target); native-owned windows take no per-window
    /// writes. Safety, capability, per-window preimage, hold, and overlay
    /// gates mirror the composed visibility producer (unknown or
    /// native-owned or minimized or hidden or fullscreen facts withhold,
    /// maximize withholds only when the capability is supported, derived
    /// hold/hide/overlay/exclusion lanes withhold); the raw project
    /// suppression-owned flag is not host hiding and never blocks a show.
    pub(crate) fn decorate_selection_visibility(
        &self,
        held_scopes: &BTreeSet<DomainKey>,
        windows: &mut [WindowDesire],
    ) {
        if self.connection.host_owned_workspace_domains() {
            return;
        }
        let caps_ok = self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.window_suppression);
        // State-neutral suppression (contract amendment 2026-12-24):
        // in this gate only, the minimised/host-hidden/fullscreen and
        // capability-gated maximised facts and the derived hidden and
        // overlay flags do not withhold a target.
        let state_neutral = self.connection.state_neutral_suppression();
        for desire in windows.iter_mut() {
            if desire.visibility.is_some() {
                continue;
            }
            let window = desire.lifetime.clone();
            let Some(entry) = self.world.settlement.selection_targets.get(&window) else {
                continue;
            };
            // A broken transient root publishes no controlled hide.
            // Non-host-owned only, matching `selection_member_blocked`
            // (this decorator already early-returns on host-owned
            // hosts; the gate keeps the rule in one shape).
            let broken_root = !self.connection.host_owned_workspace_domains()
                && matches!(
                    self.transient_root(&window),
                    crate::world_members::TransientRoot::Broken
                );
            if desire.output != entry.home.output || desire.workspace != entry.home.workspace.0 {
                continue;
            }
            if self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| fact.owned == Some(true))
            {
                continue;
            }
            let target = VisibilityTarget {
                shown: entry.shown,
                revision: entry.rev,
                fallback: false,
            };
            let derived = self.derived_for(&window);
            let excluded_lane =
                self.is_excluded_window(&window) || derived.excluded || derived.own_excluded;
            let homing_current = self.staged_homing(&window).as_ref() == Some(&entry.home);
            // Committed whole-workspace migration members show at the
            // target under commit authority even though staged homing
            // still names the source cell until arrival (the mapping
            // already moved; the Migration flight plus arrival brackets
            // still prove membership independently, never this desire).
            // Every other gate below still applies.
            let committed_mover = !homing_current
                && !self.connection.host_owned_workspace_domains()
                && self.world.settlement.retained.iter().any(|retained| {
                    matches!(&retained.target.kind, TransferKind::Migration)
                        && retained.members.contains(&window)
                        && retained.target.target_output == entry.home.output
                        && retained.target.target_workspace == entry.home.workspace.0
                });
            // Polarity gating: a show authorizes only on the current view,
            // a hide only when the current view is known and elsewhere.
            // An unknown current view never authorizes Controlled in
            // either direction.
            let current_view = self.effective_view(&entry.home.output);
            let view_current = if entry.shown {
                current_view.as_ref() == Some(&entry.home.workspace.0)
            } else {
                current_view.is_some_and(|view| view != entry.home.workspace.0)
            };
            let mut controlled = caps_ok
                && self.visibility_safety_gates(&window, &entry.home, held_scopes)
                && !excluded_lane
                && (homing_current || committed_mover)
                && view_current
                && !broken_root
                && (self.world.engine_knows_window_any(&window)
                    || self.world.workspace.members.contains_key(&window));
            match self.world.staged.facts.get(&window) {
                Some(fact) => {
                    let owned_supported = self.connection.capabilities().is_none_or(|caps| {
                        !caps
                            .unavailable_facts
                            .contains(&crate::connection::FactName::Owned)
                    });
                    // Unknown ownership never defaults safe when the fact
                    // is supported; a known native-owned window never
                    // takes per-window writes on this lane.
                    if owned_supported && fact.owned.is_none() {
                        controlled = false;
                    }
                    if fact.owned == Some(true) {
                        controlled = false;
                    }
                    // Unknown never defaults false: each nullable safety
                    // input must read an explicit known-safe value.
                    // `host_hidden`/`minimized` carry no
                    // unavailable-fact name, so their gates stay
                    // unconditional; the fullscreen/maximized gates
                    // live in `visibility_safety_gates`. State-neutral
                    // hosts skip these fact gates.
                    if !state_neutral
                        && (fact.minimized != Some(false) || fact.host_hidden != Some(false))
                    {
                        controlled = false;
                    }
                }
                None => controlled = false,
            }
            if !state_neutral
                && (derived.hidden || derived.overlay_fullscreen || derived.overlay_maximized)
            {
                controlled = false;
            }
            if controlled {
                desire.visibility = Some(target);
                desire.visibility_authority = ScopeAuthority::Controlled;
                continue;
            }
            desire.visibility = Some(target);
            if excluded_lane {
                desire.visibility_authority = ScopeAuthority::Untouched;
            } else if self.world.staged.gesture_barrier {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::GestureBarrier);
            } else if !self.world.staged.observation.inventory_complete {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::IncompleteInventory);
            } else if !state_neutral
                && self
                    .world
                    .staged
                    .facts
                    .get(&window)
                    .is_some_and(|fact| fact.minimized == Some(true))
            {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Minimized);
            } else if let Some(reason) = self.world.hold_reasons.get(&entry.home).copied() {
                desire.visibility_authority = ScopeAuthority::Hold(reason);
            } else {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Unreadable);
            }
        }
    }

    /// Stamp the unified level revision ledger for one lifetime.
    /// Under `levelTriggeredVisibility` this ledger is the single
    /// revision authority across the selection and level lanes
    /// (contract apply rule 6): the published target follows the
    /// current home/shown pair, its revision never goes backwards,
    /// a changed pair always mints a strictly newer revision, and
    /// an unchanged pair keeps its revision. `proposed` is the
    /// calling lane's mint (a selection entry's issuing revision, a
    /// just-published selection target revision, or this round's
    /// issuing revision); a changed or first pair never mints
    /// below the current issuing revision.
    fn stamp_level_target(
        &mut self,
        window: &WindowId,
        home: &DomainKey,
        shown: bool,
        proposed: u64,
    ) -> u64 {
        let mint = self.world.state_revision + 1;
        // High-water floor: survives the prunes that drop the ledger
        // entry (homing change, lost output), so a vacant restamp
        // mints strictly above every revision this live lifetime has
        // published for a different pair (a double stamp can mint
        // above `mint` in one publication, and the next mint would
        // otherwise reissue that spent number).
        let floor = self.world.settlement.level_high_water.get(window).cloned();
        let entry = self
            .world
            .settlement
            .level_targets
            .entry(window.clone())
            .or_insert_with(|| {
                let rev = match &floor {
                    Some(hw) if hw.home == *home && hw.shown == shown => hw.rev.max(proposed),
                    Some(hw) => proposed.max(mint).max(hw.rev + 1),
                    None => proposed.max(mint),
                };
                SelectionTarget {
                    home: home.clone(),
                    shown,
                    rev,
                }
            });
        let rev = if entry.home == *home && entry.shown == shown {
            entry.rev
        } else {
            let mut rev = proposed.max(mint).max(entry.rev + 1);
            if let Some(hw) = &floor
                && (hw.home != *home || hw.shown != shown)
            {
                rev = rev.max(hw.rev + 1);
            }
            *entry = SelectionTarget {
                home: home.clone(),
                shown,
                rev,
            };
            rev
        };
        self.world.settlement.level_high_water.insert(
            window.clone(),
            SelectionTarget {
                home: home.clone(),
                shown,
                rev,
            },
        );
        rev
    }

    /// Unify retained selection entries into the level revision
    /// ledger before selection decoration and the arrival freeze, so
    /// a frozen switch member's revision is exactly the revision
    /// that will be published for its pair. Each entry's revision
    /// is written back to the stamped value; later lane changes
    /// (sends remapping or retiring entries, level publication
    /// overriding a stale entry) re-stamp through the same ledger
    /// and can never resurrect a spent revision. No-op without
    /// `levelTriggeredVisibility`.
    pub(crate) fn stamp_selection_targets(&mut self) {
        if !self.connection.level_triggered_visibility()
            || self.connection.host_owned_workspace_domains()
        {
            return;
        }
        let entries: Vec<(WindowId, DomainKey, bool, u64)> = self
            .world
            .settlement
            .selection_targets
            .iter()
            .map(|(window, entry)| (window.clone(), entry.home.clone(), entry.shown, entry.rev))
            .collect();
        for (window, home, shown, proposed) in entries {
            let rev = self.stamp_level_target(&window, &home, shown, proposed);
            if let Some(entry) = self.world.settlement.selection_targets.get_mut(&window)
                && entry.home == home
                && entry.shown == shown
            {
                entry.rev = rev;
            }
        }
    }

    /// Level-triggered visibility publication (`levelTriggeredVisibility`
    /// only, contract amendment 2026-12-24): every eligible window is
    /// published from its home on every publication, shown iff its home
    /// is its output's current view, whether or not any selection is
    /// active (a send without follow, a restored window, or a new window
    /// on a hidden workspace all converge here). Runs after selection
    /// decoration and the arrival freeze, so level targets never join
    /// a frozen switch; the unified stamp (see
    /// [`Self::stamp_selection_targets`]) already aligned retained
    /// selection entries before the freeze, so a frozen member's
    /// revision agrees with what is published here. An eligible
    /// window's row is (re)published from its current home/view even
    /// when the selection lane already targeted it: a stale retained
    /// entry never stops the level rule, and its revision is
    /// re-stamped through the unified ledger.
    ///
    /// Eligibility is the contract definition: homed, not held,
    /// excluded or own-excluded, not user-sticky (a transient is judged
    /// by its root owner's home and sticky value), not native-owned
    /// where ownership is supplied, with readable suppression and
    /// visibility facts and a readable home domain. A broken transient
    /// root is never eligible (its family stays shown). No target at
    /// all is published while the home output's current view is
    /// unknown. Eligible windows always carry their target; authority
    /// is `Controlled` only under the selection-decorate safety gates
    /// (with the state-neutral fact/derived relaxations when that
    /// capability is declared), otherwise a `Hold` naming the blocker.
    pub(crate) fn decorate_level_visibility(
        &mut self,
        held_scopes: &BTreeSet<DomainKey>,
        windows: &mut [WindowDesire],
    ) {
        if !self.connection.level_triggered_visibility()
            || self.connection.host_owned_workspace_domains()
        {
            return;
        }
        for desire in windows.iter_mut() {
            let window = desire.lifetime.clone();
            let Some(home) = self.staged_homing(&window) else {
                continue;
            };
            if desire.output != home.output || desire.workspace != home.workspace.0 {
                continue;
            }
            // Shared level gate: unreadable facts (missing fact,
            // suppression unavailable, unknown visibility pair or
            // current view) publish nothing. Ineligibility reasons
            // (native-owned, broken transient root, sticky root
            // subject, excluded) divert to the release lane below
            // instead of simply skipping the row.
            let Some(decision) = self.level_lane_decision(&window, &home, held_scopes) else {
                continue;
            };
            // Release lane: a window our own suppression still hides
            // that became ineligible must not strand hidden - no lane
            // would ever show it again, and the adapters only un-hide
            // on a controlled shown:true target. Publish shown:true
            // through the same stamping and actuation gates below;
            // the ineligibility reason itself never blocks the
            // cleanup, but every safety gate still can (then a Hold,
            // fail-closed). Unproven suppression, a visible window,
            // or a row another lane already targeted publishes
            // nothing here.
            // Only an already-controlled shown:true target (composed
            // sticky) yields the lane; a stale shown:false or Hold
            // selection target is overwritten so the window cannot
            // strand hidden.
            if decision.ineligible
                && (!decision.release_ready
                    || (desire.visibility.is_some_and(|target| target.shown)
                        && desire.visibility_authority == ScopeAuthority::Controlled))
            {
                continue;
            }
            let shown = decision.ineligible || decision.shown_now;
            // Unified revision authority: propose the selection
            // lane's already-published revision (this round's
            // selection target, else the retained entry's stamped
            // revision), else this round's issuing revision. The
            // stamp keeps an unchanged pair's revision, mints a
            // strictly newer one for a changed pair, and never goes
            // backwards across lanes. A retained selection entry
            // adopts the full published pair (home, shown, revision)
            // so the lanes can never disagree again: a rev-only
            // writeback would leave a stale pair for the pre-pass to
            // restamp on every report, minting a new revision per
            // report (a write loop).
            let proposed = desire
                .visibility
                .map(|target| target.revision)
                .or_else(|| {
                    self.world
                        .settlement
                        .selection_targets
                        .get(&window)
                        .filter(|entry| entry.home == home)
                        .map(|entry| entry.rev)
                })
                .unwrap_or_else(|| self.world.state_revision + 1);
            let revision = self.stamp_level_target(&window, &home, shown, proposed);
            if let Some(entry) = self.world.settlement.selection_targets.get_mut(&window) {
                entry.home = home.clone();
                entry.shown = shown;
                entry.rev = revision;
            }
            let target = VisibilityTarget {
                shown,
                revision,
                fallback: false,
            };
            if decision.controlled {
                desire.visibility = Some(target);
                desire.visibility_authority = ScopeAuthority::Controlled;
                continue;
            }
            desire.visibility = Some(target);
            if self.world.staged.gesture_barrier {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::GestureBarrier);
            } else if !self.world.staged.observation.inventory_complete {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::IncompleteInventory);
            } else if decision.minimized_known {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Minimized);
            } else if let Some(reason) = self.world.hold_reasons.get(&home).copied() {
                desire.visibility_authority = ScopeAuthority::Hold(reason);
            } else {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Unreadable);
            }
        }
    }
}

impl WorldTransaction<'_> {
    /// Prune retained selection bindings on explicit close or proven
    /// complete departure of the focus target (focus-bearing only) or any
    /// frozen member, or on true output loss (grounded complete inventory
    /// with neither a live nor a held screen for the output, outside hotplug
    /// displacement). A held screen preserves the grant under held authority;
    /// incomplete inventories and held facts are not closure. Member closes
    /// drop only the finite grant: surviving output scopes and per-window
    /// targets persist independently. Pruning drops the binding without
    /// claiming readiness.
    pub(crate) fn prune_selection_grants(&mut self) {
        let observation = &self.world.staged.observation;
        if !observation.closed.is_empty() {
            let closed: BTreeSet<WindowId> = observation.closed.iter().cloned().collect();
            self.world
                .settlement
                .retained_selection
                .retain(|_, binding| {
                    if binding
                        .effect
                        .as_ref()
                        .is_some_and(|effect| closed.contains(&effect.target))
                    {
                        return false;
                    }
                    if binding
                        .members
                        .iter()
                        .any(|member| closed.contains(&member.window))
                    {
                        return false;
                    }
                    !binding
                        .switch_members
                        .iter()
                        .any(|member| closed.contains(&member.window))
                });
        }
        if observation.inventory_complete {
            let live = selection_known_outputs(
                &self.world.staged.screens,
                &self.world.staged.held_screens,
            );
            let displaced = &self.world.workspace.displaced;
            let is_live =
                |output: &OutputId| live.contains(output) || displaced.contains_key(&output.0);
            // True output loss retires only that output's frozen view
            // obligation: live siblings keep theirs and the shared terminal
            // never waits on a lost sibling. An effectless binding whose
            // issuing/focus output is lost rekeys to a live planned output so
            // its surviving siblings still terminate together; an
            // effect-bearing carrier cannot migrate its arrival proof and is
            // dropped exactly as before.
            let retained = std::mem::take(&mut self.world.settlement.retained_selection);
            let mut kept: BTreeMap<OutputId, RetainedSelection> = BTreeMap::new();
            for (key, mut binding) in retained {
                binding.view_targets.retain(|output, _| is_live(output));
                binding.view_raw.retain(|output, _| is_live(output));
                binding.affected.retain(|output| is_live(output));
                if is_live(&key) {
                    kept.insert(key, binding);
                    continue;
                }
                if binding.effect.is_some() {
                    continue;
                }
                let rekey = binding
                    .view_targets
                    .iter()
                    .find(|(_, target)| target.is_pending())
                    .map(|(output, _)| output.clone())
                    .or_else(|| binding.view_targets.keys().next().cloned());
                if let Some(rekey) = rekey {
                    kept.insert(rekey, binding);
                }
            }
            self.world.settlement.retained_selection = kept;
        }
        if !observation.inventory_complete {
            return;
        }
        let live: BTreeSet<&WindowId> = observation
            .raw_windows
            .iter()
            .map(|fact| &fact.window)
            .collect();
        let held: BTreeSet<&WindowId> = self
            .world
            .staged
            .held_windows
            .iter()
            .map(|held| &held.window)
            .collect();
        let excluded = self.world.staged.excluded.clone();
        let known: BTreeSet<WindowId> = self
            .world
            .settlement
            .retained_selection
            .values()
            .flat_map(|binding| {
                binding
                    .effect
                    .as_ref()
                    .map(|effect| effect.target.clone())
                    .into_iter()
                    .chain(binding.members.iter().map(|member| member.window.clone()))
            })
            .filter(|target| {
                self.world.workspace.members.contains_key(target)
                    || self.world.engine_knows_window_any(target)
            })
            .collect();
        self.world
            .settlement
            .retained_selection
            .retain(|_, binding| {
                binding
                    .effect
                    .as_ref()
                    .map(|effect| effect.target.clone())
                    .into_iter()
                    .chain(binding.members.iter().map(|member| member.window.clone()))
                    .all(|target| {
                        live.contains(&target)
                            || held.contains(&target)
                            || excluded.contains(&target)
                            || known.contains(&target)
                    })
            });
    }

    /// Prune active selection scopes on true output loss only (complete
    /// inventory with neither a live nor a held screen for the output,
    /// outside hotplug displacement). Held screens and incomplete
    /// inventories preserve every scope; closes and superseding views
    /// never clear scopes here (closes drop only the finite grant, views
    /// reconcile centrally before publication).
    pub(crate) fn prune_selection_scopes(&mut self) {
        if !self.world.staged.observation.inventory_complete {
            return;
        }
        let live =
            selection_known_outputs(&self.world.staged.screens, &self.world.staged.held_screens);
        self.world.settlement.selection_scopes.retain(|output, _| {
            live.contains(output) || self.world.workspace.displaced.contains_key(&output.0)
        });
    }

    /// Prune retained per-window selection visibility authorizations.
    /// Explicit closes always drop. A staged home change vetoes the stale
    /// entry (a reused lifetime must never inherit the old revision), and
    /// true output loss (neither live nor held screen) drops scopes homed
    /// there. Mere absence drops only on a complete inventory for windows
    /// neither live, held, excluded, nor engine/member-known; holds,
    /// exclusions, incomplete inventories, and unknown homings preserve
    /// the entry without granting authority.
    pub(crate) fn prune_selection_targets(&mut self) {
        let observation = &self.world.staged.observation;
        if !observation.closed.is_empty() {
            let closed: BTreeSet<WindowId> = observation.closed.iter().cloned().collect();
            self.world
                .settlement
                .selection_targets
                .retain(|window, _| !closed.contains(window));
            // Level entries die with the lifetime too: a reused lifetime
            // must never inherit the old minting revision. The
            // high-water floor dies with it for the same reason; every
            // other prune (homing change, lost output) keeps the floor
            // so a live lifetime never reuses a spent revision.
            self.world
                .settlement
                .level_targets
                .retain(|window, _| !closed.contains(window));
            self.world
                .settlement
                .level_high_water
                .retain(|window, _| !closed.contains(window));
        }
        let live_outputs =
            selection_known_outputs(&self.world.staged.screens, &self.world.staged.held_screens);
        let lost: BTreeSet<OutputId> = if observation.inventory_complete {
            self.world
                .settlement
                .selection_targets
                .values()
                .map(|entry| entry.home.output.clone())
                .filter(|output| {
                    !live_outputs.contains(output)
                        && !self.world.workspace.displaced.contains_key(&output.0)
                })
                .collect()
        } else {
            BTreeSet::new()
        };
        if !lost.is_empty() {
            self.world
                .settlement
                .selection_targets
                .retain(|_, entry| !lost.contains(&entry.home.output));
            self.world
                .settlement
                .level_targets
                .retain(|_, entry| !lost.contains(&entry.home.output));
        }
        // Level entries follow the same live/incomplete pruning as
        // selection entries (home-current or still live/held/excluded/
        // known), so a departed lifetime never resurrects a stale grant.
        if !self.world.settlement.level_targets.is_empty() {
            if observation.inventory_complete {
                let live: BTreeSet<&WindowId> = observation
                    .raw_windows
                    .iter()
                    .map(|fact| &fact.window)
                    .collect();
                let held: BTreeSet<&WindowId> = self
                    .world
                    .staged
                    .held_windows
                    .iter()
                    .map(|held| &held.window)
                    .collect();
                let excluded = self.world.staged.excluded.clone();
                let known: BTreeSet<WindowId> = self
                    .world
                    .settlement
                    .level_targets
                    .keys()
                    .filter(|window| {
                        self.world.workspace.members.contains_key(*window)
                            || self.world.engine_knows_window_any(window)
                    })
                    .cloned()
                    .collect();
                self.world.settlement.level_targets.retain(|window, entry| {
                    if lost.contains(&entry.home.output) {
                        return false;
                    }
                    if let Some(homed) = self.world.staged.homing.get(window) {
                        return homed == &entry.home;
                    }
                    live.contains(window)
                        || held.contains(window)
                        || excluded.contains(window)
                        || known.contains(window)
                });
            } else {
                self.world.settlement.level_targets.retain(|window, entry| {
                    if lost.contains(&entry.home.output) {
                        return false;
                    }
                    self.world
                        .staged
                        .homing
                        .get(window)
                        .is_none_or(|homed| homed == &entry.home)
                });
            }
        }
        if observation.inventory_complete {
            let live: BTreeSet<&WindowId> = observation
                .raw_windows
                .iter()
                .map(|fact| &fact.window)
                .collect();
            let held: BTreeSet<&WindowId> = self
                .world
                .staged
                .held_windows
                .iter()
                .map(|held| &held.window)
                .collect();
            let excluded = self.world.staged.excluded.clone();
            let known: BTreeSet<WindowId> = self
                .world
                .settlement
                .selection_targets
                .keys()
                .filter(|window| {
                    self.world.workspace.members.contains_key(*window)
                        || self.world.engine_knows_window_any(window)
                })
                .cloned()
                .collect();
            self.world
                .settlement
                .selection_targets
                .retain(|window, entry| {
                    if lost.contains(&entry.home.output) {
                        return false;
                    }
                    if let Some(homed) = self.world.staged.homing.get(window) {
                        return homed == &entry.home;
                    }
                    live.contains(window)
                        || held.contains(window)
                        || excluded.contains(window)
                        || known.contains(window)
                });
        } else {
            self.world
                .settlement
                .selection_targets
                .retain(|window, entry| {
                    if lost.contains(&entry.home.output) {
                        return false;
                    }
                    self.world
                        .staged
                        .homing
                        .get(window)
                        .is_none_or(|homed| homed == &entry.home)
                });
        }
    }
}

impl WorldTransaction<'_> {
    /// Owned-suppression focus selection (contract amendment
    /// 2026-12-24): move the logical view(s) to the target window's
    /// home and grant one pending selection carrying this window as
    /// the focus target, mirroring the routed explicit-select shape
    /// (route eligibility decides `awaitShown`). The caller has
    /// already proved known, homed, unheld, owned suppression and a
    /// non-current home on a non-host-owned host.
    ///
    /// Known-minimised refusal (User 2026-12-25): while the staged
    /// fact proves this window minimised (`Some(true)`; unknown
    /// keeps the lane below), nothing changes - core cannot yet ask
    /// a host to unminimise, so the command refuses instead of
    /// selecting the workspace and leaving the window minimised
    /// there. When the host unminimises the window itself and
    /// reports it back, the same command takes this lane normally.
    pub(crate) fn focus_owned_suppressed(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if self
            .world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.minimized == Some(true))
        {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        }
        let output = home.output.clone();
        let workspace = home.workspace.0.clone();
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let affected: Vec<OutputId> = if shared {
            let mut live: Vec<String> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| screen.output.0.clone())
                .collect();
            live.sort();
            live.into_iter().map(OutputId).collect()
        } else {
            vec![output.clone()]
        };
        if affected.is_empty() {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        }
        let departing: Vec<DomainKey> = affected
            .iter()
            .filter_map(|out| {
                self.logical_command_view(out)
                    .filter(|view| *view != workspace)
                    .map(|view| DomainKey {
                        output: out.clone(),
                        workspace: crate::directional::WorkspaceId(view),
                    })
            })
            .collect();
        self.note_command(command_seq);
        // Latest intent wins on the affected outputs, exactly like a
        // routed explicit select.
        self.prune_selection_for_outputs(&affected);
        // Core views move immediately (logical authority) with the
        // execution-time history rotation, atomically with the grant.
        if shared {
            for out in &affected {
                self.world
                    .workspace
                    .views
                    .insert(out.0.clone(), workspace.clone());
            }
            if let Some(departing) = departing.first() {
                let canonical = self
                    .world
                    .workspace
                    .mapping
                    .get(&output.0)
                    .cloned()
                    .unwrap_or_default();
                self.world.workspace.history.record_shared_logical_change(
                    &departing.workspace.0,
                    &workspace,
                    &canonical,
                );
            }
        } else if let Some(departing) = departing.first() {
            let ring = self
                .world
                .workspace
                .mapping
                .get(&output.0)
                .cloned()
                .unwrap_or_default();
            self.world.workspace.history.record_logical_change(
                &output.0,
                &departing.workspace.0,
                &workspace,
                &ring,
            );
            self.world
                .workspace
                .views
                .insert(output.0.clone(), workspace.clone());
        }
        // The retained view flight mirrors a routed explicit select on
        // the target output; publication suppresses native view writes
        // on this non-host-owned route.
        self.retain_view_inner(
            &output,
            &workspace,
            format!("op-{command_seq}"),
            Some(command_seq),
        );
        let eligible = self.selection_route_eligible(window, home, held_scopes);
        let rev = self.world.state_revision + 1;
        self.scratch.pending_selection = Some(crate::world_selection::PendingSelection {
            command_seq: Some(command_seq),
            parent_op: format!("op-{command_seq}"),
            focus: eligible.then(|| window.clone()),
            focus_home: home.clone(),
            selected: affected
                .iter()
                .map(|out| DomainKey {
                    output: out.clone(),
                    workspace: crate::directional::WorkspaceId(workspace.clone()),
                })
                .collect(),
            departing,
            affected_outputs: affected,
            rev,
            obs: self.world.staged.observation.observation_seq,
            follow_mover: false,
            scoped_pick: self.connection.level_triggered_visibility(),
            view_plan: BTreeMap::new(),
        });
        // Level scoped path: when route eligibility already refused
        // the gated (awaitShown) effect, the pending selection carries
        // no focus, so the freeze-time broken-chain guard would never
        // run. A broken owner chain must not fall through to the
        // ungated effect below: keep the focusless switch (already
        // retained above), record nothing, and publish no focus.
        // Intact chains and legacy (non-level) hosts are unchanged.
        if !eligible
            && self.connection.level_triggered_visibility()
            && self.scoped_modal_root(window).is_none()
        {
            return CommandApplied::NoEffect;
        }
        // Best-effort memory, same contract as the direct focus lane.
        // Known-minimised windows never reach here (refused above).
        let _ = self.record_command_focus(window, held_scopes);
        let mut effect = OneShotEffect::explicit_focus(command_seq, window.clone(), rev);
        if eligible {
            effect.await_shown = true;
        }
        CommandApplied::Effect(effect)
    }
}
