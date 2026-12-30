use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_report::{EffectKind, OneShotEffect, ScopeAuthority, TransferKind, WindowDesire};
use crate::world_transaction::WorldTransaction;

use super::terminal::selection_terminal;
use super::types::{
    FrozenArrivalMember, PendingSelection, RetainedSelection, SelectionScope, SelectionViewTarget,
    SwitchMember,
};

impl WorldTransaction<'_> {
    /// Host-owned focus-bearing arrival snapshot: every managed member
    /// homed to the selected focus home, frozen with its final published
    /// desire frame (carried for the wire projection; arrival readiness
    /// never compares a readable live frame to it), independent of
    /// suppression targets (this lane
    /// mints none). Gates, precisely: staged homing must equal the frozen
    /// selected home (departing homes never arrive); the published row must
    /// name the focus output and home; held, excluded (including
    /// own-process), held-classified, hidden, and minimized windows never
    /// join (they cannot prove a controlled arrival). Native ownership,
    /// off-desktop `visibility.visible=false`, unknown suppression facts,
    /// and overlay/sticky carriage never exclude: the Native-arm proof
    /// still demands visible, non-minimized, non-host-hidden reads with a
    /// matching translated home and a readable live frame. The minted
    /// focus target always
    /// freezes below with its ACTUAL staged home (a sticky focus stays
    /// homed away from the target, never fabricated onto it), except a
    /// follow mover, which freezes the retained target it relocates to;
    /// an exactly-homed focus with no published frame freezes frameless
    /// rather than dropping the required subject.
    fn host_arrival_snapshot(
        &self,
        pending: &PendingSelection,
        windows: &[WindowDesire],
    ) -> Vec<FrozenArrivalMember> {
        let mut members: Vec<FrozenArrivalMember> = Vec::new();
        // Shared-slot migration retains old logical homing until exact
        // proof. Freeze arrival at the committed destination instead,
        // using the migration's exact members, not the old staged home.
        let migration = if self.connection.shared_roster_slots() {
            self.world.settlement.retained.iter().find(|flight| {
                flight.target.kind == TransferKind::Migration
                    && flight.target.operation_id == pending.parent_op
            })
        } else {
            None
        };
        for row in windows {
            let migrating = migration.is_some_and(|flight| flight.members.contains(&row.lifetime));
            if !migrating
                && (row.output != pending.focus_home.output
                    || row.workspace != pending.focus_home.workspace.0)
            {
                continue;
            }
            // No frame gate: every eligible required member freezes,
            // frameless rows included (null desired waives equality,
            // never the need for a readable live frame).
            if !migrating && self.staged_homing(&row.lifetime).as_ref() != Some(&pending.focus_home)
            {
                continue;
            }
            if self.is_held_window(&row.lifetime) || self.is_excluded_window(&row.lifetime) {
                continue;
            }
            let derived = self.derived_for(&row.lifetime);
            if derived.excluded || derived.own_excluded || derived.hold || derived.hidden {
                continue;
            }
            if self
                .world
                .staged
                .facts
                .get(&row.lifetime)
                .is_none_or(|fact| fact.minimized == Some(true))
            {
                continue;
            }
            members.push(FrozenArrivalMember {
                window: row.lifetime.clone(),
                home: pending.focus_home.clone(),
                frame: row.effective_frame,
            });
        }
        // The minted effect target always freezes with its ACTUAL staged
        // home (a sticky focus stays homed away from the target, never
        // fabricated onto it). Follow movers relocate to the retained
        // target, so the fallback freezes the retained target instead.
        // Same fail-closed gates as the main loop; an unfrozen focus
        // simply holds, never completes.
        if let Some(focus) = pending.focus.clone()
            && !members.iter().any(|member| member.window == focus)
        {
            if pending.follow_mover {
                if let Some(member) = self.follow_mover_member(pending, windows) {
                    members.push(member);
                }
            } else if let Some(home) = self.staged_homing(&focus)
                && !self.is_held_window(&focus)
                && !self.is_excluded_window(&focus)
            {
                let derived = self.derived_for(&focus);
                let blocked =
                    derived.excluded || derived.own_excluded || derived.hold || derived.hidden;
                let minimized = self
                    .world
                    .staged
                    .facts
                    .get(&focus)
                    .is_none_or(|fact| fact.minimized == Some(true));
                if !blocked && !minimized {
                    let frame = windows
                        .iter()
                        .find(|row| row.lifetime == focus)
                        .and_then(|row| row.effective_frame);
                    members.push(FrozenArrivalMember {
                        window: focus,
                        home,
                        frame,
                    });
                }
            }
        }
        members
    }

    /// Frozen arrival row for a follow mover (the minted focus target
    /// relocating to `pending.focus_home`): the retained destination
    /// home, never the pre-move staged home, with the published row's
    /// frame if any. Same fail-closed gates as the host snapshot's main
    /// loop - held, excluded (including own-process), derived
    /// excluded/own-excluded/hold/hidden, and a missing fact or a
    /// minimized window never freeze; an unfrozen mover simply holds
    /// the binding incomplete, never completes it.
    fn follow_mover_member(
        &self,
        pending: &PendingSelection,
        windows: &[WindowDesire],
    ) -> Option<FrozenArrivalMember> {
        let focus = pending.focus.clone()?;
        if self.is_held_window(&focus) || self.is_excluded_window(&focus) {
            return None;
        }
        let derived = self.derived_for(&focus);
        if derived.excluded || derived.own_excluded || derived.hold || derived.hidden {
            return None;
        }
        if self
            .world
            .staged
            .facts
            .get(&focus)
            .is_none_or(|fact| fact.minimized == Some(true))
        {
            return None;
        }
        let frame = windows
            .iter()
            .find(|row| row.lifetime == focus)
            .and_then(|row| row.effective_frame);
        Some(FrozenArrivalMember {
            window: focus,
            home: pending.focus_home.clone(),
            frame,
        })
    }

    /// Freeze the final arrival snapshot plus the active output scopes
    /// after the layout desire frames are assembled in publish: every
    /// controlled desired-shown member on the focus effect output (the
    /// composed sticky producer keeps precedence but its controlled shown
    /// rows still count: arrival needs every controlled shown member on
    /// the output) with its retained logical home and final published
    /// frame, and one active scope per affected output that late
    /// admissions register against. Later admissions never join the frozen
    /// set and later layout changes never update it. The parent view
    /// operation identity is recorded for the follow-on switch dependency;
    /// no new wire id is minted. Consumes the command pending plus every
    /// policy pending, each freezing its own binding under its own parent.
    /// Focusless selections (no focus target, no effect) freeze an
    /// empty arrival snapshot with the same scope/switch-member rules and no
    /// focus effect; zero-obligation bindings complete synchronously into
    /// the issuing reply via the common terminal predicate below.
    pub(crate) fn freeze_selection_arrival(
        &mut self,
        effects: &[OneShotEffect],
        windows: &[WindowDesire],
    ) {
        let mut pendings: Vec<PendingSelection> = Vec::new();
        if let Some(pending) = self.scratch.pending_selection.take() {
            pendings.push(pending);
        }
        pendings.extend(std::mem::take(&mut self.scratch.pending_policy_selections));
        for pending in pendings {
            self.freeze_one_selection(effects, windows, pending);
        }
    }

    /// Ultimate proven-non-modal root of the window's known owner
    /// chain, or `None` when the chain is broken (cycle, held/excluded
    /// owner, or an owner absent from the staged facts). Resolution
    /// follows the full chain: known-modal links and unreadable-modal
    /// transient links both continue to the ultimate root; a proven
    /// non-modal or no-link window stops there. Canonical modal
    /// policy for other lanes is unchanged; this is scoped-freeze
    /// local (and the level command lane's pre-guard).
    pub(crate) fn scoped_modal_root(&self, window: &WindowId) -> Option<WindowId> {
        let mut visited: BTreeSet<WindowId> = BTreeSet::from([window.clone()]);
        let mut current = window.clone();
        loop {
            let fact = self.world.staged.facts.get(&current)?;
            let follows =
                fact.modal == Some(true) || (fact.modal.is_none() && fact.transient == Some(true));
            if !follows {
                return Some(current);
            }
            let Some(owner) = fact.owner.clone() else {
                return Some(current);
            };
            if !visited.insert(owner.clone())
                || self.is_held_window(&owner)
                || self.is_excluded_window(&owner)
            {
                return None;
            }
            let derived = self.derived_for(&owner);
            if derived.excluded
                || derived.own_excluded
                || !self.world.staged.facts.contains_key(&owner)
            {
                return None;
            }
            current = owner;
        }
    }

    /// Freeze one pending selection (command or policy) into its retained
    /// binding under its own parent identity.
    fn freeze_one_selection(
        &mut self,
        effects: &[OneShotEffect],
        windows: &[WindowDesire],
        pending: PendingSelection,
    ) {
        let mut effect: Option<OneShotEffect> = match pending.focus.clone() {
            Some(focus) => effects
                .iter()
                .find(|effect| {
                    effect.kind == EffectKind::Focus
                        && effect.await_shown
                        && effect.cause == crate::world_report::EffectCause::ExplicitCommand
                        && effect.command_seq == pending.command_seq
                        && effect.target == focus
                })
                .cloned(),
            None => None,
        };
        // Single-authority correlation: the retained carrier is only a
        // representation and shares the winning global request's frozen
        // tuple, so adapter feedback (keyed by the published request)
        // latches here. Each binding keeps its own frozen copy: later
        // supersession of the global slot never rewrites it, and
        // member/visibility obligations are untouched.
        if let (Some(slot), Some(repr)) = (self.world.focus.pending_focus.as_ref(), effect.as_mut())
            && slot.cause == crate::world_report::FocusRequestCause::ExplicitCommand
            && slot.cmd_seq == pending.command_seq
            && slot.window_id() == Some(&repr.target)
            && slot.issued_revision == repr.issued_revision
        {
            repr.id = slot.id.clone();
        }
        if pending.focus.is_some() && effect.is_none() {
            return;
        }
        for output in &pending.affected_outputs {
            let selected: Vec<DomainKey> = pending
                .selected
                .iter()
                .filter(|home| home.output == *output)
                .cloned()
                .collect();
            let departing: Vec<DomainKey> = pending
                .departing
                .iter()
                .filter(|home| home.output == *output)
                .cloned()
                .collect();
            if selected.is_empty() && departing.is_empty() {
                continue;
            }
            self.world.settlement.selection_scopes.insert(
                output.clone(),
                SelectionScope {
                    selected,
                    departing,
                    rev: pending.rev,
                },
            );
        }
        let focus_output = pending.focus_home.output.clone();
        let host_owned = self.connection.host_owned_workspace_domains();
        let mut members: Vec<FrozenArrivalMember> = Vec::new();
        let mut scoped_pick_effective = false;
        if effect.is_some() {
            if host_owned {
                members = self.host_arrival_snapshot(&pending, windows);
            } else {
                // Committed whole-workspace migration members freeze at
                // the TARGET with their final published frame even while
                // the pre-arrival target domain still decorates Hold
                // (the commit grant names a DomainKey absent from the
                // pre-command staged domains, so domain_readable is
                // false): the Migration flight plus arrival brackets
                // still prove membership independently, never this
                // grant. Ordinary selectors keep the Controlled rule.
                let parent_op = pending.parent_op.clone();
                let committed_movers: BTreeSet<WindowId> = self
                    .world
                    .settlement
                    .retained
                    .iter()
                    .find(|retained| {
                        matches!(&retained.target.kind, TransferKind::Migration)
                            && retained.target.operation_id == parent_op
                    })
                    .map(|retained| {
                        retained
                            .members
                            .iter()
                            .cloned()
                            .collect::<BTreeSet<WindowId>>()
                    })
                    .unwrap_or_default();
                // Level-triggered scoped pick: readiness covers the
                // target and its modal family (root plus every window
                // rooting there). Broken chains root nowhere (see
                // `scoped_modal_root`). Switch settlement stays unscoped.
                // Apply the same arrival eligibility to known relatives
                // as to other windows. A broken target chain cannot
                // authorise a pick, but an absent link is its own root.
                let mut scoped_family: Option<BTreeSet<WindowId>> = None;
                let mut withhold_focus = false;
                if pending.scoped_pick
                    && let Some(focus) = pending.focus.as_ref()
                {
                    match self.scoped_modal_root(focus) {
                        None => withhold_focus = true,
                        Some(root) => {
                            let mut family: BTreeSet<WindowId> =
                                BTreeSet::from([focus.clone(), root.clone()]);
                            for candidate in self.world.staged.facts.keys() {
                                if self.scoped_modal_root(candidate).as_ref() == Some(&root) {
                                    family.insert(candidate.clone());
                                }
                            }
                            scoped_family = Some(family);
                        }
                    }
                }
                scoped_pick_effective = scoped_family.is_some();
                for row in windows {
                    if withhold_focus {
                        continue;
                    }
                    if row.output != focus_output {
                        continue;
                    }
                    if row.visibility.is_none_or(|target| !target.shown) {
                        continue;
                    }
                    // Minimized windows never join, matching the
                    // host-owned snapshot: they cannot prove a
                    // controlled arrival (the proof demands visible,
                    // non-minimized samples), so freezing one would
                    // defer the afterShown spend forever. A
                    // minimised focus target is refused extension-side
                    // without readiness; a minimised sibling simply
                    // is not a required member.
                    if self
                        .world
                        .staged
                        .facts
                        .get(&row.lifetime)
                        .is_none_or(|fact| fact.minimized == Some(true))
                    {
                        continue;
                    }
                    if scoped_family
                        .as_ref()
                        .is_some_and(|family| !family.contains(&row.lifetime))
                    {
                        continue;
                    }
                    // Committed migration movers freeze the granted home
                    // (entry.home): staged homing still names the source
                    // cell until arrival while the binding already owns
                    // target visibility, and the pre-arrival target domain
                    // may decorate Hold (allowed only when the granted
                    // entry homes the focus target). Ordinary rows keep
                    // the Controlled rule with the staged_homing fallback:
                    // the composed sticky producer keeps precedence with a
                    // separate target ledger (no selection_targets entry),
                    // so requiring a granted entry here would wrongly drop
                    // sticky members from the frozen snapshot.
                    if committed_movers.contains(&row.lifetime) {
                        if row.visibility_authority != ScopeAuthority::Controlled
                            && !self
                                .world
                                .settlement
                                .selection_targets
                                .get(&row.lifetime)
                                .is_some_and(|entry| entry.home == pending.focus_home)
                        {
                            continue;
                        }
                        let Some(entry) =
                            self.world.settlement.selection_targets.get(&row.lifetime)
                        else {
                            continue;
                        };
                        members.push(FrozenArrivalMember {
                            window: row.lifetime.clone(),
                            home: entry.home.clone(),
                            frame: row.effective_frame,
                        });
                    } else {
                        if row.visibility_authority != ScopeAuthority::Controlled {
                            continue;
                        }
                        let Some(home) = self.staged_homing(&row.lifetime) else {
                            continue;
                        };
                        members.push(FrozenArrivalMember {
                            window: row.lifetime.clone(),
                            home,
                            frame: row.effective_frame,
                        });
                    }
                }
                // A follow mover is in flight: its row carries no shown
                // visibility target (untouched), so the loop above omits
                // it, yet the binding owns its destination arrival.
                // Freeze it at the retained destination under the same
                // fail-closed gates as the host-owned fallback.
                if pending.follow_mover
                    && !withhold_focus
                    && let Some(focus) = pending.focus.as_ref()
                    && !members.iter().any(|member| member.window == *focus)
                    && let Some(member) = self.follow_mover_member(&pending, windows)
                {
                    members.push(member);
                }
                // A broken chain or unfrozen target leaves the switch
                // focusless without dropping its visibility obligations.
                if let Some(focus) = pending.focus.as_ref()
                    && (withhold_focus
                        || (scoped_pick_effective
                            && !members.iter().any(|member| &member.window == focus)))
                {
                    scoped_pick_effective = false;
                    members.clear();
                    effect = None;
                    if self.world.focus.pending_focus.as_ref().is_some_and(|slot| {
                        slot.cause == crate::world_report::FocusRequestCause::ExplicitCommand
                            && slot.cmd_seq == pending.command_seq
                            && slot.window_id() == Some(focus)
                    }) {
                        self.world.focus.pending_focus = None;
                        // The withheld target no longer owns the cursor:
                        // reseed from the observed foreground (or a
                        // surviving pending request). A genuinely newer
                        // cursor elsewhere is preserved.
                        if self.world.focus.logical_focus_cursor.as_ref() == Some(focus) {
                            self.seed_focus_cursor();
                        }
                    }
                }
            }
            members.sort_by(|a, b| a.window.cmp(&b.window));
        }
        // Frozen switch target set: every command-granted visibility target
        // across all affected outputs (shows and hides alike, however
        // authorized), separate from the focus-output arrival snapshot
        // above. Frozen once at grant; later admissions register against
        // the surviving scopes with their own revision and never join.
        // Host-owned focusless freezes native obligations only, never
        // per-window members (no LastWrite is permitted there).
        let mut switch_members: Vec<SwitchMember> =
            if self.connection.host_owned_workspace_domains() {
                Vec::new()
            } else {
                self.world
                    .settlement
                    .selection_targets
                    .iter()
                    .filter(|(_, entry)| pending.affected_outputs.contains(&entry.home.output))
                    .map(|(window, entry)| SwitchMember {
                        window: window.clone(),
                        home: entry.home.clone(),
                        shown: entry.shown,
                        rev: entry.rev,
                    })
                    .collect()
            };
        switch_members.sort_by(|a, b| a.window.cmp(&b.window));
        // Host-owned bindings (focusless and focus-bearing alike): per
        // admitted output the selected home proving via the native selector
        // readback, plus the exact detached destination when the frozen plan
        // named one. A capability-enabled plan freezes exactly its admitted
        // view flights; capability-false and native-free carriers keep the
        // existing per-selected-home derivation. Native-free bindings leave
        // this empty (visibility obligations alone decide).
        let mut view_targets: BTreeMap<OutputId, SelectionViewTarget> = BTreeMap::new();
        if self.connection.host_owned_workspace_domains() {
            if !pending.view_plan.is_empty() {
                for (output, planned) in &pending.view_plan {
                    view_targets.insert(
                        output.clone(),
                        SelectionViewTarget::pending_with_preimage(
                            planned.home.clone(),
                            planned.detached_destination.clone(),
                            planned.preimage.clone(),
                        ),
                    );
                }
            } else {
                for output in &pending.affected_outputs {
                    if let Some(home) = pending
                        .selected
                        .iter()
                        .find(|home| home.output == *output)
                        .cloned()
                    {
                        let mut target = SelectionViewTarget::pending(home, None);
                        // A follow onto a static output was already
                        // proven shown at execution (no native view
                        // flight is authorized for it), so stamp its
                        // destination obligation for the fresh static
                        // verdict. The row itself stays frozen and
                        // published exactly as before.
                        if pending.follow_mover {
                            if self.primary_only_static_output(&output.0) {
                                target.static_follow = *output == pending.focus_home.output;
                            } else if pending.departing.iter().any(|home| &home.output == output)
                                && self.connection.workspace_mode_setting()
                                    != crate::workspace_scope::WorkspaceMode::Shared
                            {
                                target.follow_departing_view = self.physical_current_ref(output);
                            }
                        }
                        view_targets.insert(output.clone(), target);
                    }
                }
            }
        }
        let parent_op = pending.parent_op.clone();
        let scoped_pick = scoped_pick_effective;
        let home = pending.focus_home.clone();
        let rev = pending.rev;
        let obs = pending.obs;
        let selected = pending.selected.clone();
        let affected = pending.affected_outputs.clone();
        let focus_key = pending.focus.clone();
        let focus_seq = pending.command_seq;
        self.world.settlement.retained_selection.insert(
            pending.focus_home.output.clone(),
            RetainedSelection {
                effect,
                parent_op,
                home,
                rev,
                obs,
                members,
                switch_members,
                switch_evidence: BTreeMap::new(),
                feedback: None,
                arrival_ready: false,
                observed_focus: false,
                scoped_pick,
                view_targets,
                view_raw: BTreeMap::new(),
                selected,
                affected,
            },
        );
        // Same-freeze `afterShown` copy: when the retained focus winner is
        // the selection-backed explicit request this binding was just
        // frozen for (same command sequence and focus target), project the
        // binding's exact frozen state into it. The same freeze also moves
        // the request's activation scope to the target member's frozen
        // post-layout home: for a follow mover that is the destination,
        // for a sticky target the window's actual home (never the
        // aggregate selected home in `binding.home` nor the pre-move
        // staged home the mint read). If the target has no frozen
        // member row, the slot's prior home is preserved. Direct/
        // directional explicit winners have no binding and keep neither
        // copy. No row re-derivation, no caps, no truncation; parent
        // settlement later cannot erase the copy.
        if let (Some(focus), Some(focus_seq)) = (focus_key, focus_seq) {
            let matches = self.world.focus.pending_focus.as_ref().is_some_and(|slot| {
                slot.cause == crate::world_report::FocusRequestCause::ExplicitCommand
                    && slot.cmd_seq == Some(focus_seq)
                    && slot.window_id() == Some(&focus)
                    && slot.after_shown.is_none()
            });
            if matches
                && let Some(output) = self
                    .world
                    .focus
                    .pending_focus
                    .as_ref()
                    .map(|slot| slot.output.clone())
                && let Some(binding) = self
                    .world
                    .settlement
                    .retained_selection
                    .get(&output)
                    .cloned()
                && binding.effect.as_ref().is_some_and(|effect| {
                    effect.command_seq == Some(focus_seq) && effect.target == focus
                })
            {
                let projection =
                    binding.after_shown_projection(&self.world.settlement.selection_scopes);
                if let Some(slot) = self.world.focus.pending_focus.as_mut() {
                    slot.after_shown = Some(projection);
                    let target_home = binding
                        .members
                        .iter()
                        .find(|member| member.window == focus)
                        .map(|member| member.home.clone());
                    if let Some(home) = target_home {
                        slot.output = home.output.clone();
                        slot.workspace = home.workspace.0.clone();
                    }
                }
            }
        }
        // Zero-obligation completion at the earliest normal publication: a
        // binding with no frozen switch members, no feedback gate, and no
        // native obligation is vacuously satisfied, so the issuing reply
        // carries its terminal through the common predicate below, command
        // and policy carriers alike (no timer, poll, or artificial future
        // wake; policy issuing terminals size pre-mutation via
        // `policy_terminal_count_v4`). Host-owned focusless never completes
        // here: its native obligation still reads Pending with no raw yet.
        // No evidence latches here: same-report raw facts would guess a
        // future issuing revision.
        if let Some(binding) = self
            .world
            .settlement
            .retained_selection
            .get(&focus_output)
            .cloned()
            && let Some(event) = selection_terminal(&focus_output, &binding, false)
        {
            let _ = self.stage_selection_terminal(&focus_output, event);
        }
    }
}
