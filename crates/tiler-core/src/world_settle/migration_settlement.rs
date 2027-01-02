use crate::world_transaction::WorldTransaction;

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_attempts::{
    MemberAttemptEvidence, RetentionPolicy, member_evidence_matches, retain_matching_attempt,
    view_evidence_matches,
};
use crate::world_engine::RetainedTransfer;
use crate::world_report::{AttemptOutcome, TransferKind};
use crate::world_settlement_state::{
    MigrationPredecessor, SwapPeerRollback, push_bounded_member_predecessor,
};

impl WorldTransaction<'_> {
    pub(crate) fn supersede_empty_swap_peer(&mut self, source: &DomainKey) {
        for flight in &mut self.world.settlement.retained {
            if flight.source_output == source.output
                && let Some(swap) = &mut flight.swap
                && swap.peer_workspace == source.workspace.0
                && matches!(swap.peer_rollback, SwapPeerRollback::Empty(_))
            {
                swap.peer_rollback = SwapPeerRollback::Superseded;
            }
        }
    }

    pub(crate) fn supersede_migration(
        &mut self,
        source: &DomainKey,
        destination: &OutputId,
        successor_op: &str,
        members: &mut Vec<WindowId>,
    ) {
        self.supersede_empty_swap_peer(source);
        let mut old = self
            .world
            .settlement
            .retained
            .iter()
            .position(|flight| {
                flight.target.kind == TransferKind::Migration
                    && flight.target.target_output == source.output
                    && flight.target.target_workspace == source.workspace.0
            })
            .map(|index| self.world.settlement.retained.remove(index));
        let overlapping = old.is_some();
        let eligible =
            |member: &WindowId| {
                !self.world.staged.closes.contains(member)
                    && !self.derived_for(member).sticky
                    && !self.world.settlement.retained.iter().any(|flight| {
                        match &flight.target.kind {
                            TransferKind::Window(window) => {
                                window == member
                                    && (overlapping
                                        || flight.target.target_output != source.output
                                        || flight.target.target_workspace != source.workspace.0)
                            }
                            TransferKind::Migration => flight.members.contains(member),
                            TransferKind::View => false,
                        }
                    })
            };
        members.retain(|member| {
            eligible(member)
                && (!overlapping
                    || self
                        .world
                        .staged
                        .homing
                        .get(member)
                        .is_none_or(|home| home == source))
        });
        let mut old_members = Vec::new();
        if let Some(old) = &mut old {
            old_members = std::mem::take(&mut old.members);
            old_members.retain(|member| {
                eligible(member) && !self.migration_member_moved_externally(old, member)
            });
        }
        // Use the same readable home that member collection used, so
        // the committed rekey cannot carry a stale home onto the other leg.
        let mapping = &self.world.workspace.mapping;
        for (member, state) in &mut self.world.workspace.members {
            if state.home == *source
                && !old_members.contains(member)
                && !members.contains(member)
                && !self
                    .world
                    .staged
                    .derived
                    .get(member)
                    .is_some_and(|state| state.sticky)
                && let Some(home) = self.world.staged.homing.get(member)
                && *home != *source
                && mapping
                    .get(&home.output.0)
                    .is_some_and(|ring| ring.contains(&home.workspace.0))
            {
                state.home = home.clone();
            }
        }
        let Some(old) = old else {
            return;
        };
        if old.swap.is_none() {
            self.cancel_active_arrival(old.command_seq);
        }
        let op = &old.target.operation_id;
        let mut lineage = self
            .world
            .settlement
            .migration_lineages
            .remove(op)
            .unwrap_or_default();
        let host_owned = self.connection.host_owned_workspace_domains();
        if host_owned {
            lineage.former_sources.insert(old.source_output.clone());
        }
        let published = self
            .prev_reply_transfers
            .iter()
            .any(|row| row.operation_id == *op);
        for member in &old_members {
            if !members.contains(member) {
                members.push(member.clone());
            }
            if let Some(output) = self
                .world
                .staged
                .facts
                .get(member)
                .and_then(|fact| fact.output.as_ref())
            {
                lineage.baselines.insert(member.clone(), output.clone());
            } else {
                lineage
                    .baselines
                    .entry(member.clone())
                    .or_insert_with(|| old.source_output.clone());
            }
            let attempt = old
                .pending_members
                .get(member)
                .and_then(|row| row.as_member());
            let predecessor =
                match attempt.and_then(|attempt| self.migration_predecessor_result(attempt)) {
                    Some(Some(output)) if lineage.baselines.get(member) != Some(&output) => {
                        Some(MigrationPredecessor::Landed(output))
                    }
                    Some(_) => None,
                    None if attempt.is_some_and(Self::migration_predecessor_called) => {
                        Some(MigrationPredecessor::Called)
                    }
                    None if published => Some(MigrationPredecessor::Published),
                    None => None,
                };
            if let Some(predecessor) = predecessor {
                // Per-destination bound overflow is intentionally ignored:
                // eviction only loses that predecessor's late-receipt match
                // (needs 9+ destinations with unfinished moves).
                push_bounded_member_predecessor(
                    lineage.predecessors.entry(member.clone()).or_default(),
                    (op.clone(), old.target.target_output.clone(), predecessor),
                    |(_, first, _), (_, second, _)| first == second,
                    |(_, _, state)| !matches!(state, MigrationPredecessor::Published),
                );
            }
        }
        members.sort();
        let mut retained = std::mem::take(&mut self.world.settlement.retained);
        for view in retained.extract_if(.., |view| {
            view.target.kind == TransferKind::View
                && ((view.migration_parent_op.as_deref() == Some(op.as_str())
                    && (view.target.target_output == source.output
                        || &view.target.target_output == destination))
                    || old.swap.as_ref().is_some_and(|swap| {
                        view.target.operation_id == swap.parent_op
                            && swap.parent_target_workspace == source.workspace.0
                    }))
        }) {
            if host_owned
                && (view.pending_view.is_some()
                    || self
                        .prev_reply_transfers
                        .iter()
                        .any(|row| row.operation_id == view.target.operation_id))
            {
                self.world.settlement.retain_view_predecessor(view);
            }
        }
        self.world.settlement.retained = retained;
        if host_owned && published && old.swap.is_none() {
            self.world.settlement.retain_view_predecessor(old);
        }
        self.world
            .settlement
            .migration_lineages
            .insert(successor_op.to_owned(), lineage);
    }

    fn migration_member_moved_externally(
        &self,
        flight: &RetainedTransfer,
        member: &WindowId,
    ) -> bool {
        self.staged_homing(member).is_some_and(|key| {
            key.output != flight.target.target_output
                && (!(key.output == flight.source_output
                    || key.output == *self.migration_physical_output(flight, member))
                    || key.workspace.0 != flight.source_workspace)
                && self.known_workspace(&key.output, &key.workspace.0)
        })
    }

    fn refused_member_moved_externally(
        &self,
        flight: &RetainedTransfer,
        member: &WindowId,
    ) -> bool {
        let Some(key) = self.staged_homing(member) else {
            return false;
        };
        if key.output == flight.target.target_output
            || key.output == *self.migration_physical_output(flight, member)
            || (key.output == flight.source_output && key.workspace.0 == flight.source_workspace)
        {
            // The physical baseline and the exact logical source are
            // still-relevant landing spots, never a third-display drag.
            return false;
        }
        if let Some(lineage) = self
            .world
            .settlement
            .migration_lineages
            .get(&flight.target.operation_id)
            && let Some(predecessors) = lineage.predecessors.get(member)
            && predecessors.iter().any(|(_, destination, predecessor)| {
                (!matches!(predecessor, MigrationPredecessor::Published)
                    && *destination == key.output)
                    || matches!(predecessor, MigrationPredecessor::Landed(output) if *output == key.output)
            })
        {
            // A predecessor destination / intermediate accepted post
            // that is still relevant (called or landed, not merely
            // published) is a landing, not a user drag. A published-only
            // predecessor whose refusal is already known does not shield
            // a later genuine move onto that output.
            return false;
        }
        self.known_workspace(&key.output, &key.workspace.0)
    }

    fn migration_member_refused(&self, flight: &RetainedTransfer, member: &WindowId) -> bool {
        flight
            .pending_members
            .get(member)
            .and_then(crate::world_attempts::PropertyAttempt::as_member)
            .is_some_and(|attempt| {
                self.member_refused(
                    attempt,
                    self.migration_physical_output(flight, member),
                    &flight.target.target_output,
                    &flight.target.target_workspace,
                    self.connection.host_owned_workspace_domains(),
                )
            })
    }

    fn migration_endpoint_removed(&self, output: &OutputId) -> bool {
        // Topology convergence uses the union of observed and held
        // screens. An unreadable screen is still connected.
        self.screen_complete(output).is_none()
            && !self
                .world
                .staged
                .held_screens
                .iter()
                .any(|screen| &screen.output == output)
    }

    fn migration_members_readable(&self, flight: &RetainedTransfer) -> bool {
        self.world.staged.observation.inventory_complete
            && self.screen_complete(&flight.source_output) == Some(true)
            && self.screen_complete(&flight.target.target_output) == Some(true)
            && !self.world.staged.gesture_barrier
            && !flight.members.iter().any(|member| {
                !self.world.staged.closes.contains(member)
                    && self
                        .world
                        .staged
                        .facts
                        .get(member)
                        .is_some_and(|fact| fact.rect.is_none() && fact.minimized != Some(true))
            })
    }

    fn release_refused_migration_member(
        &mut self,
        flight: &RetainedTransfer,
        member: &WindowId,
    ) -> bool {
        if (flight.migration_terminal == Some(AttemptOutcome::RefusedProven)
            || self.migration_member_refused(flight, member))
            && self.refused_member_moved_externally(flight, member)
        {
            self.rehome_external_member(flight, member);
            true
        } else {
            false
        }
    }

    // Release one externally moved member onto its staged third-display
    // home so the same reply publishes it there (tile for tiled members,
    // preserved frame for floating/fullscreen members) instead of the
    // shielded migration target. Sticky lifetimes never follow.
    fn rehome_external_member(&mut self, flight: &RetainedTransfer, member: &WindowId) {
        if self.derived_for(member).sticky {
            return;
        }
        let Some(key) = self.staged_homing(member) else {
            return;
        };
        if let Some(state) = self.world.workspace.members.get_mut(member) {
            if state.home.output != flight.target.target_output
                || state.home.workspace.0 != flight.target.target_workspace
            {
                return;
            }
            state.home = key;
        }
    }

    fn migration_predecessor_called(attempt: &MemberAttemptEvidence) -> bool {
        matches!(
            attempt.disposition,
            super::MemberAttemptDisposition::Called(_)
        )
    }

    // An exact receipt can retire a predecessor identity without proving the
    // successor has arrived. Return the observed post output only for proof
    // that the predecessor changed (or reached) the member's physical home.
    fn migration_predecessor_result(
        &self,
        attempt: &MemberAttemptEvidence,
    ) -> Option<Option<OutputId>> {
        use super::{AttemptDisposition, MemberAttemptDisposition};
        use crate::world_report::WorkspaceRef;

        let host_owned = self.connection.host_owned_workspace_domains();
        let pre_output = attempt.pre.as_ref().map(|pre| match pre {
            WorkspaceRef::Logical { output, .. } | WorkspaceRef::Native { output, .. } => output,
        });
        if pre_output.is_some_and(|output| {
            self.member_refused(
                attempt,
                output,
                &attempt.target_output,
                &attempt.target_workspace,
                host_owned,
            )
        }) {
            return Some(None);
        }
        if self.member_post_proves_target(attempt, host_owned) {
            return Some(Some(attempt.target_output.clone()));
        }
        if attempt.disposition == MemberAttemptDisposition::RefusedBeforeCall
            && attempt.pre.is_none()
            && self.effective_member_post(attempt, host_owned).is_some()
        {
            return Some(None);
        }
        if attempt.disposition == MemberAttemptDisposition::Called(AttemptDisposition::Accepted)
            && attempt.pre.is_some()
            && attempt.pre != attempt.post
        {
            let (output, workspace) = self.effective_member_post(attempt, host_owned)?;
            if self.known_workspace(&output, &workspace)
                && (output != attempt.target_output || workspace != attempt.target_workspace)
            {
                return Some(Some(output));
            }
        }
        None
    }

    pub(crate) fn refresh_migration_lineages(&mut self) {
        let mut lineages = std::mem::take(&mut self.world.settlement.migration_lineages);
        for flight in &self.world.settlement.retained {
            let Some(lineage) = lineages.get_mut(&flight.target.operation_id) else {
                continue;
            };
            lineage
                .baselines
                .retain(|member, _| flight.members.contains(member));
            lineage.predecessors.retain(|member, predecessors| {
                let Some(baseline) = lineage.baselines.get_mut(member) else {
                    return false;
                };
                let observed = self
                    .world
                    .staged
                    .facts
                    .get(member)
                    .and_then(|fact| fact.output.as_ref());
                predecessors.retain_mut(|(old_op, destination, predecessor)| {
                    if !matches!(predecessor, MigrationPredecessor::Landed(_))
                        && let Some(attempt) = self
                            .world
                            .staged
                            .observation
                            .property_attempts
                            .iter()
                            .rev()
                            .filter_map(|row| row.as_member())
                            .find(|attempt| {
                                member_evidence_matches(
                                    attempt,
                                    old_op,
                                    member,
                                    destination,
                                    &flight.target.target_workspace,
                                )
                            })
                    {
                        match self.migration_predecessor_result(attempt) {
                            Some(Some(output)) => {
                                *predecessor = MigrationPredecessor::Landed(output)
                            }
                            Some(None) => return false,
                            None if Self::migration_predecessor_called(attempt) => {
                                *predecessor = MigrationPredecessor::Called;
                            }
                            None => {}
                        }
                    }
                    let expected = match predecessor {
                        MigrationPredecessor::Landed(output) => &*output,
                        _ => destination,
                    };
                    if observed != Some(expected) {
                        return true;
                    }
                    baseline.clone_from(expected);
                    !matches!(predecessor, MigrationPredecessor::Landed(_))
                });
                !predecessors.is_empty()
            });
        }
        self.world.settlement.migration_lineages = lineages;
    }

    pub(crate) fn migration_physical_output<'a>(
        &'a self,
        flight: &'a RetainedTransfer,
        member: &WindowId,
    ) -> &'a OutputId {
        self.world
            .settlement
            .migration_lineages
            .get(&flight.target.operation_id)
            .and_then(|lineage| lineage.baselines.get(member))
            .unwrap_or(&flight.source_output)
    }

    fn successor_member_arrived(&self, flight: &RetainedTransfer, member: &WindowId) -> bool {
        let Some(lineage) = self
            .world
            .settlement
            .migration_lineages
            .get(&flight.target.operation_id)
        else {
            return true;
        };
        if !self
            .world
            .staged
            .facts
            .get(member)
            .is_some_and(|fact| fact.output.as_ref() == Some(&flight.target.target_output))
        {
            return false;
        }
        !lineage
            .predecessors
            .get(member)
            .is_some_and(|predecessors| {
                predecessors.iter().any(|(_, destination, predecessor)| {
                    destination == &flight.target.target_output
                        || match predecessor {
                            MigrationPredecessor::Published => false,
                            MigrationPredecessor::Landed(_) => true,
                            // Returning to the still-observed baseline is
                            // not arrival while a prior call can take it away.
                            MigrationPredecessor::Called => {
                                lineage.baselines.get(member) == Some(&flight.target.target_output)
                            }
                        }
                })
            })
            || flight
                .pending_members
                .get(member)
                .and_then(|row| row.as_member())
                .is_some_and(|attempt| {
                    self.member_post_proves_target(
                        attempt,
                        self.connection.host_owned_workspace_domains(),
                    )
                })
    }

    /// Settle one outstanding whole-workspace migration against staged
    /// member homing plus both view proofs (no premature settlement):
    /// every surviving member is at the target key, externally superseded,
    /// or explicitly closed; the target output echoes the destination
    /// logical id; and the source output echoes the stored refill (when one
    /// was selected). Each member proves its own arrival: homed at the
    /// target key settles it into the surviving set, an explicit close
    /// drops it in either direction, and a homing at neither source nor
    /// target drops it as newer external input (never fought). Members
    /// still homed at the source (delayed arrival) or absent everywhere
    /// without a close (partial/unreadable arrival) stay outstanding with
    /// arrived members preserved, and so does a migration whose members
    /// arrived but either view is still old: the transfer is never settled
    /// prematurely and never re-actuated. The expected refill rides the
    /// parent (never the retained refill child), so refill-child settlement
    /// before the parent never loses the proof. An originally-empty
    /// migration still verifies both views exactly like arrived ones; a
    /// non-empty migration whose members all externally superseded/closed
    /// settles to observed without fighting either view. A target view
    /// that moved externally (echo differs from both the expectation and
    /// the last echo) settles the parent instead of fighting newer input,
    /// and a settled parent never reactivates. A proven view write
    /// followed by a different known current proves the proven view was
    /// abandoned: the flight retires forever and the echo is adopted,
    /// even when the echo still names the last seen view. Proven refusal
    /// (every member refused with an unchanged readable preimage) or external
    /// supersession (third-location view proof) derived from raw attempt
    /// facts latches the terminal outcome under the operation identity;
    /// the retained logical mapping persists (core authority), while
    /// ambiguous attempts hold the flight without re-actuation.
    pub(crate) fn settle_migration(
        &mut self,
        mut retained: RetainedTransfer,
        keep: &mut Vec<RetainedTransfer>,
    ) {
        // Canonical member evidence was staged by the ordered Members phase
        // before any hold; the migration parent's view proof rides this entry
        // and stages here through the shared primitive (native-free included),
        // then policy reconciles it.
        let target_out = retained.target.target_output.clone();
        let target_ws = retained.target.target_workspace.clone();
        let op = retained.target.operation_id.clone();
        let overlapping = self.world.settlement.migration_lineages.contains_key(&op);
        let readable = self.migration_members_readable(&retained);
        if overlapping
            && (readable
                || self.migration_endpoint_removed(&retained.source_output)
                || self.migration_endpoint_removed(&target_out))
        {
            let mut members = std::mem::take(&mut retained.members);
            members.retain(|member| {
                !(readable && self.release_refused_migration_member(&retained, member)
                    || self.migration_member_moved_externally(&retained, member))
            });
            retained.members = members;
            if retained.members.is_empty() && !retained.migration_initial_empty {
                self.release_migrated_source_backing(&retained.source_output, &target_ws);
                keep.retain(|r| r.migration_parent_op.as_deref() != Some(op.as_str()));
                return;
            }
        }
        let attempts = &self.world.staged.observation.property_attempts;
        let mut parent_slot = retained.pending_view.take();
        retain_matching_attempt(
            attempts,
            |attempt| {
                attempt.as_view().is_some_and(|evidence| {
                    view_evidence_matches(evidence, &op, &target_out, &target_ws)
                })
            },
            &mut parent_slot,
            RetentionPolicy::ReplacePending,
        );
        retained.pending_view = parent_slot;
        retained
            .pending_members
            .retain(|member, _| retained.members.contains(member));
        // Settle the paired refill child here: settle_views_pre skips
        // refill children with a live parent so the two phases reconcile
        // together. An orphan child (no live parent) is never passed here.
        if let Some(pos) = keep.iter().position(|r| {
            matches!(&r.target.kind, TransferKind::View)
                && r.migration_parent_op.as_deref() == Some(op.as_str())
        }) {
            let refill_child_op = keep[pos].target.operation_id.clone();
            let child_out = keep[pos].target.target_output.clone();
            let child_ws = keep[pos].target.target_workspace.clone();
            let mut child_slot = keep[pos].pending_view.take();
            retain_matching_attempt(
                attempts,
                |attempt| {
                    attempt.as_view().is_some_and(|evidence| {
                        view_evidence_matches(evidence, &refill_child_op, &child_out, &child_ws)
                    })
                },
                &mut child_slot,
                RetentionPolicy::ReplacePending,
            );
            keep[pos].pending_view = child_slot;
            let child_raw = keep[pos].pending_view.clone();
            let child_view = child_raw
                .as_ref()
                .and_then(crate::world_attempts::PropertyAttempt::as_view);
            let echo = self
                .world
                .staged
                .echoes
                .get(&child_out.0)
                .map(String::as_str);
            let exact_blocked = self.view_predecessors_block(&child_out);
            // Reclaimed refill: on complete evidence with the source
            // screen live and complete, the refill workspace no longer
            // rings on the source (its origin display reclaimed it), so
            // the child can never land there. Drop the child and clear
            // the parent refill so the parent reconciles on member
            // arrival and the target echo alone instead of holding
            // forever on a refill that will never show. A source screen
            // that is absent or incomplete keeps the child with the
            // parent: its ring state is not yet readable evidence.
            let reclaimed_target = self.world.staged.observation.inventory_complete
                && self.screen_complete(&child_out) == Some(true)
                && !self.known_workspace(&child_out, &child_ws);
            if reclaimed_target {
                keep.remove(pos);
                self.world.settlement.clear_view_predecessors(&child_out);
                retained.migration_refill = None;
            } else if echo == Some(child_ws.as_str())
                && (!exact_blocked
                    || child_view.is_some_and(|attempt| {
                        self.view_post_proves_target(
                            attempt,
                            self.connection.host_owned_workspace_domains(),
                        )
                    }))
            {
                keep.remove(pos);
                self.world.settlement.clear_view_predecessors(&child_out);
            } else if child_view.is_some_and(|attempt| {
                self.view_refused(
                    attempt,
                    &child_ws,
                    self.connection.host_owned_workspace_domains(),
                )
            }) {
                // A refused refill never retries: the spent view-phase fence
                // blocks repeats, so mere child absence can never itself
                // prove external. The parent holds below while the child is
                // present; a later exact refill echo settles the child. A
                // later genuine external source move (a known current echo
                // naming a different workspace than both the refill and the
                // refused preimage) settles the parent instead of holding
                // forever: drop the child so the source-echo check below
                // reconciles as external. Unknown/gap echoes hold.
                let pre = child_view.and_then(|attempt| {
                    self.effective_view_pre(attempt, self.connection.host_owned_workspace_domains())
                });
                let known_third = echo.is_some_and(|current| {
                    current != child_ws.as_str()
                        && Some(current) != pre.as_deref()
                        && self
                            .world
                            .workspace
                            .mapping
                            .get(&child_out.0)
                            .is_some_and(|ring| ring.iter().any(|id| id == current))
                });
                if known_third && !exact_blocked {
                    keep.remove(pos);
                    self.world.settlement.clear_view_predecessors(&child_out);
                } else {
                    keep[pos].target.held = true;
                }
            } else if child_view.is_some_and(|attempt| {
                self.view_proven_then_abandoned(
                    attempt,
                    &child_ws,
                    echo,
                    self.connection.host_owned_workspace_domains(),
                )
            }) {
                // Proven refill then abandoned: the translated post
                // proves our refill view landed, but the current echo
                // names a different known workspace. The user moved after
                // our proven write: adopt the echo and retire the child
                // forever (never re-actuated); the parent reconciles
                // against the source echo below.
                let current = echo.map(str::to_owned);
                if let Some(current) = current {
                    self.world
                        .workspace
                        .views
                        .insert(child_out.0.clone(), current);
                }
                keep.remove(pos);
                self.world.settlement.clear_view_predecessors(&child_out);
            } else if !exact_blocked
                && child_view.is_some_and(|attempt| {
                    self.view_third_location(
                        attempt,
                        &child_ws,
                        self.connection.host_owned_workspace_domains(),
                    ) && self
                        .effective_view_post(
                            attempt,
                            self.connection.host_owned_workspace_domains(),
                        )
                        .as_deref()
                        .is_some_and(|post| {
                            self.world
                                .workspace
                                .mapping
                                .get(&child_out.0)
                                .is_some_and(|ring| ring.iter().any(|id| id == post))
                        })
                })
            {
                // Externally moved refill: drop the child; the parent
                // reconciles against the source echo below.
                keep.remove(pos);
                self.world.settlement.clear_view_predecessors(&child_out);
            } else {
                // True lag (views never proven) or ambiguous evidence:
                // hold without re-actuation. The spent view-phase fence
                // blocks repeats after a dispatch; nothing here marks the
                // child held, so an undispatched refill still retries on a
                // later report (a held flag would deadlock the only
                // actuation path, since the core never clears it).
            }
        }
        // Latch the terminal outcome under the operation identity so it
        // survives acknowledgement: `held` alone cannot distinguish
        // ambiguous attempts from proven refusal/supersession. Only
        // unanimous member refusal and third-location target-view proof
        // latch; later readable evidence reconciles against the outcome.
        // Ambiguity never latches and never rolls back.
        let live_members: Vec<WindowId> = retained
            .members
            .iter()
            .filter(|m| !self.world.staged.closes.contains(*m))
            .cloned()
            .collect();
        if !live_members.is_empty()
            && live_members
                .iter()
                .all(|member| self.migration_member_refused(&retained, member))
        {
            retained.migration_terminal = Some(AttemptOutcome::RefusedProven);
        } else if retained.pending_view.as_ref().and_then(
            crate::world_attempts::PropertyAttempt::as_view
        ).is_some_and(|attempt| {
            self.view_third_location(attempt, &target_ws, self.connection.host_owned_workspace_domains())
                && self.effective_view_post(attempt, self.connection.host_owned_workspace_domains()).as_deref().is_some_and(|post| {
                    self.world.workspace.mapping
                        .get(&target_out.0)
                        .is_some_and(|ring| ring.iter().any(|id| id == post))
                })
                // Target observation wins over stale third-location proof:
                // an exact target echo confirms instead of latching external
                // supersession.
                && self
                    .world.staged
                    .echoes
                    .get(&target_out.0)
                    .map(String::as_str)
                    != Some(target_ws.as_str())
        }) && retained.migration_terminal.is_none()
        {
            retained.migration_terminal = Some(AttemptOutcome::SupersededExternal);
        }
        let terminal = retained.migration_terminal;
        // Paired refill-child presence (child pushed before the parent, so a
        // held child is already in `keep`; a settled child is gone). Computed
        // before the `hold` closure borrows `keep`. Any correlated attempt
        // that is neither proof nor proven refusal holds without
        // re-actuation.
        let refill_child_held = keep.iter().any(|r| {
            matches!(&r.target.kind, TransferKind::View)
                && r.migration_parent_op.as_deref() == Some(op.as_str())
        });
        let ambiguous = !retained.pending_members.is_empty() || retained.pending_view.is_some();
        let mut hold = |mut held: RetainedTransfer| {
            if ambiguous {
                held.target.held = true;
            }
            keep.push(held);
        };
        if matches!(
            terminal,
            Some(AttemptOutcome::RefusedProven | AttemptOutcome::SupersededExternal)
        ) {
            self.cancel_active_arrival(retained.command_seq);
            // Reconcile to observed evidence instead of holding the target
            // desires forever: classify arrivals from staged homing. Gap
            // bars apply first: never fabricate wholly-unarrived rollback
            // from absence. Explicit closes still settle across gaps.
            let target_key = DomainKey {
                output: retained.target.target_output.clone(),
                workspace: crate::directional::WorkspaceId(
                    retained.target.target_workspace.clone(),
                ),
            };
            let source_key = DomainKey {
                output: retained.source_output.clone(),
                workspace: crate::directional::WorkspaceId(retained.source_workspace.clone()),
            };
            let mut pruned: Vec<WindowId> = retained
                .members
                .iter()
                .filter(|m| !self.world.staged.closes.contains(*m))
                .cloned()
                .collect();
            if pruned.is_empty()
                && !retained.migration_initial_empty
                && !retained.members.is_empty()
            {
                keep.retain(|r| {
                    !(matches!(&r.target.kind, TransferKind::View)
                        && r.migration_parent_op.as_deref() == Some(op.as_str()))
                });
                return;
            }
            // Gap bars: partial/unreadable inventory, incomplete screens,
            // or a held gesture never prove non-arrival. Hold narrowly
            // with identities preserved, marked held persistently so the
            // flight survives the refusal acknowledgement disappearing.
            if !self.migration_members_readable(&retained) {
                let mut held = retained;
                held.members = pruned;
                held.target.held = true;
                keep.push(held);
                return;
            }
            // A member readable at an unrelated third display is a
            // genuine external move, not a gap and not a refusal at the
            // source: release and rehome it, then classify only the
            // remainder. Missing/in-transit members prove no such home
            // and stay in the gap/hold classification below.
            let live_count = pruned.len();
            pruned.retain(|member| !self.release_refused_migration_member(&retained, member));
            if pruned.is_empty() && live_count != 0 && !retained.migration_initial_empty {
                self.release_migrated_source_backing(
                    &retained.source_output,
                    &retained.target.target_workspace,
                );
                keep.retain(|r| {
                    !(matches!(&r.target.kind, TransferKind::View)
                        && r.migration_parent_op.as_deref() == Some(op.as_str()))
                });
                return;
            }
            // Classify only genuine evidence: arrived at the target,
            // proven at the source, or gap (absent/unreadable/unknown or
            // contradictory receipts that never prove arrival).
            let mut arrived = 0usize;
            let mut proven = 0usize;
            let mut gap = 0usize;
            for member in &pruned {
                match self.staged_homing(member) {
                    Some(key)
                        if key == target_key
                            && self.successor_member_arrived(&retained, member) =>
                    {
                        arrived += 1
                    }
                    Some(key)
                        if key == source_key
                            && (!overlapping
                                || self.world.staged.facts.get(member).is_some_and(|fact| {
                                    fact.output.as_ref() == Some(&source_key.output)
                                })) =>
                    {
                        proven += 1;
                    }
                    Some(_) | None => gap += 1,
                }
            }
            if gap > 0 {
                let mut held = retained;
                held.members = pruned;
                held.target.held = true;
                keep.push(held);
                return;
            }
            if arrived > 0 && proven > 0 {
                // Partial ambiguity: hold narrowly with identities
                // preserved, never fabricated rollback or proof. Marked
                // held persistently so the adapter never retries after the
                // refusal attempt row is acknowledged.
                let mut held = retained;
                held.members = pruned;
                held.target.held = true;
                keep.push(held);
                return;
            }
            if arrived == 0 && proven == 0 && !pruned.is_empty() {
                // No genuine evidence either way (should be unreachable
                // after the gap bars, but never roll back from it).
                let mut held = retained;
                held.members = pruned;
                held.target.held = true;
                keep.push(held);
                return;
            }
            if arrived == 0 && !retained.migration_initial_empty && !pruned.is_empty() {
                // Wholly proven at the source: roll the retained logical
                // unit back with stable identities, no reissued token. Gate
                // on hostability first: if the source screen cannot host
                // the session, hold narrowly through the gap instead of a
                // destructive best-effort fallback that would delete the
                // target session and reseed the tree. Tree/shares/focus
                // ride the rekey only when the relocate preserves them.
                let ws = retained.target.target_workspace.clone();
                let rollback_source = DomainKey {
                    output: retained.source_output.clone(),
                    workspace: crate::directional::WorkspaceId(ws.clone()),
                };
                let rollback_target = DomainKey {
                    output: retained.target.target_output.clone(),
                    workspace: crate::directional::WorkspaceId(ws.clone()),
                };
                if !self.can_relocate_session_for_move(&rollback_target, &rollback_source) {
                    let mut held = retained;
                    held.members = pruned;
                    held.target.held = true;
                    keep.push(held);
                    return;
                }
                // A selection newer than the swap owns its output:
                // rollback still restores ring membership, but it must
                // not overwrite that newer view or discard its logical
                // toggle. The guard compares the view the output
                // shows now with the view this swap committed there
                // (the peer workspace on the source output, this
                // leg's target workspace on the target output): a
                // different shown view is a still-valid newer
                // selection, while the committed view itself proves
                // nothing newer stands, however the output got back
                // to it - a post-swap select the host refused settles
                // back to the committed view and must not block
                // rollback. Ordinary migrations are not guarded here.
                let swap = retained.swap.clone();
                // The peer leg's own rollback fallback on this
                // source output (stamped on this flight in an
                // earlier report) is not a newer selection.
                let mut source_guarded = swap.as_ref().is_some_and(|flight| {
                    self.scratch
                        .swap_guard_views
                        .get(&retained.source_output.0)
                        .is_some_and(|view| {
                            flight.peer_rollback == SwapPeerRollback::Superseded
                                || (view != &flight.peer_workspace
                                    && flight
                                        .peer_rollback_view_on_source
                                        .as_ref()
                                        .is_none_or(|fallback| fallback != view))
                        })
                });
                let mut target_guarded = swap.as_ref().is_some_and(|_| {
                    self.scratch
                        .swap_guard_views
                        .get(&retained.target.target_output.0)
                        .is_some_and(|view| view != &ws)
                });
                // Genuinely moved away: a later swap ringed this
                // workspace on an output that is neither this
                // flight's source nor target. That newer operation
                // owns the workspace now: no ring restore, no
                // member rekey or layout carry back to an unringed
                // home.
                let moved_away = self.world.workspace.mapping.iter().any(|(output, ring)| {
                    *output != retained.source_output.0
                        && *output != retained.target.target_output.0
                        && ring.iter().any(|id| id == &ws)
                });
                let restore_unit = !moved_away;
                if let Some(ring) = self
                    .world
                    .workspace
                    .mapping
                    .get_mut(&retained.target.target_output.0)
                {
                    ring.retain(|id| id != &ws);
                }
                // Latest ownership wins: if a later swap already
                // ringed this workspace elsewhere, restoring it
                // here would duplicate ring membership.
                let elsewhere = self
                    .world
                    .workspace
                    .mapping
                    .values()
                    .any(|ring| ring.iter().any(|id| id == &ws));
                if !elsewhere {
                    let source_ring = self
                        .world
                        .workspace
                        .mapping
                        .entry(retained.source_output.0.clone())
                        .or_default();
                    if !source_ring.iter().any(|id| id == &ws) {
                        let at = retained
                            .migration_source_index
                            .unwrap_or(source_ring.len())
                            .min(source_ring.len());
                        source_ring.insert(at, ws.clone());
                    }
                }
                // Sole half-empty leg: the empty peer side minted no
                // flight, so this rollback also un-swaps the peer
                // workspace's ring membership (out of the source
                // ring, back into the target ring at its pre-swap
                // index).
                if let Some(flight) = &swap
                    && let SwapPeerRollback::Empty(peer_index) = flight.peer_rollback
                {
                    if let Some(ring) = self
                        .world
                        .workspace
                        .mapping
                        .get_mut(&retained.source_output.0)
                    {
                        ring.retain(|id| id != &flight.peer_workspace);
                    }
                    // Latest ownership wins for the peer too: never
                    // duplicate a workspace ringed elsewhere by a
                    // later swap.
                    let peer_elsewhere =
                        self.world.workspace.mapping.iter().any(|(output, ring)| {
                            *output != retained.target.target_output.0
                                && ring.iter().any(|id| id == &flight.peer_workspace)
                        });
                    if !peer_elsewhere {
                        let peer_target = self
                            .world
                            .workspace
                            .mapping
                            .entry(retained.target.target_output.0.clone())
                            .or_default();
                        if !peer_target.iter().any(|id| id == &flight.peer_workspace) {
                            let at = peer_index
                                .unwrap_or(peer_target.len())
                                .min(peer_target.len());
                            peer_target.insert(at, flight.peer_workspace.clone());
                        }
                    }
                }
                // A guarded view naming a workspace this rollback just
                // removed from the output is no longer still-valid:
                // fall through to the restore/fallback below rather
                // than publish a view outside the output's ring.
                if source_guarded
                    && !self
                        .world
                        .workspace
                        .views
                        .get(&retained.source_output.0)
                        .is_some_and(|view| self.known_workspace(&retained.source_output, view))
                {
                    source_guarded = false;
                }
                if target_guarded
                    && !self
                        .world
                        .workspace
                        .views
                        .get(&retained.target.target_output.0)
                        .is_some_and(|view| {
                            self.known_workspace(&retained.target.target_output, view)
                        })
                {
                    target_guarded = false;
                }
                // Partial swap failure: the peer leg is still
                // committed on this flight's source output, its
                // workspace still shown and ringed there. Keep it
                // visible: overwriting the source view here would
                // hide the peer workspace while its leg is in
                // flight. If the peer leg later refuses too, its own
                // rollback restores this source view as its target.
                if !source_guarded
                    && let Some(flight) = &swap
                    && self
                        .scratch
                        .swap_guard_views
                        .get(&retained.source_output.0)
                        .is_some_and(|view| view == &flight.peer_workspace)
                    && self.known_workspace(&retained.source_output, &flight.peer_workspace)
                {
                    source_guarded = true;
                }
                if restore_unit {
                    self.carry_tiling(
                        &ws,
                        &retained.target.target_output.0,
                        &retained.source_output.0,
                    );
                    self.rekey_members(
                        &ws,
                        &retained.target.target_output.0,
                        &retained.source_output.0,
                    );
                    // Session rollback preserves the original unit: relocate
                    // the committed target session back to the source geometry.
                    // Hostability was gated above, so this preserves
                    // tree/shares/focus; a failed relocate here leaves state
                    // exactly as validated.
                    let source_key = DomainKey {
                        output: retained.source_output.clone(),
                        workspace: crate::directional::WorkspaceId(ws.clone()),
                    };
                    let target_key = DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: crate::directional::WorkspaceId(ws.clone()),
                    };
                    let relocated = self.relocate_session_for_move(&target_key, &source_key);
                    debug_assert!(relocated, "rollback gated on hostability");
                }
                let source_view = retained
                    .migration_source_view
                    .clone()
                    .filter(|view| {
                        self.world
                            .workspace
                            .mapping
                            .get(&retained.source_output.0)
                            .is_some_and(|ring| ring.iter().any(|id| id == view))
                    })
                    .unwrap_or_else(|| ws.clone());
                let mut published_target: Option<String> = None;
                if !source_guarded {
                    // Valid restore/fallback: never publish a source
                    // view outside the source ring (a moved-away
                    // workspace restores to the ring head instead).
                    let source_ring_now = self
                        .world
                        .workspace
                        .mapping
                        .get(&retained.source_output.0)
                        .cloned()
                        .unwrap_or_default();
                    let restored = if source_ring_now.contains(&source_view) {
                        source_view.clone()
                    } else {
                        source_ring_now
                            .first()
                            .cloned()
                            .unwrap_or_else(|| source_view.clone())
                    };
                    self.world
                        .workspace
                        .views
                        .insert(retained.source_output.0.clone(), restored);
                }
                if !target_guarded {
                    if let Some(prev_target) = retained.migration_target_view.clone() {
                        let known = self
                            .world
                            .workspace
                            .mapping
                            .get(&retained.target.target_output.0)
                            .is_some_and(|ring| ring.iter().any(|id| id == &prev_target));
                        if known {
                            published_target = Some(prev_target.clone());
                            self.world
                                .workspace
                                .views
                                .insert(retained.target.target_output.0.clone(), prev_target);
                        } else {
                            let target_ring = self
                                .world
                                .workspace
                                .mapping
                                .get(&retained.target.target_output.0)
                                .cloned()
                                .unwrap_or_default();
                            if let Some(head) = target_ring.first().cloned() {
                                published_target = Some(head.clone());
                                self.world
                                    .workspace
                                    .views
                                    .insert(retained.target.target_output.0.clone(), head);
                            } else {
                                self.world
                                    .workspace
                                    .views
                                    .remove(&retained.target.target_output.0);
                            }
                        }
                    } else {
                        let target_ring = self
                            .world
                            .workspace
                            .mapping
                            .get(&retained.target.target_output.0)
                            .cloned()
                            .unwrap_or_default();
                        if let Some(head) = target_ring.first().cloned() {
                            published_target = Some(head.clone());
                            self.world
                                .workspace
                                .views
                                .insert(retained.target.target_output.0.clone(), head);
                        } else {
                            self.world
                                .workspace
                                .views
                                .remove(&retained.target.target_output.0);
                        }
                    }
                }
                // Stamp the still-live peer flight (applied when
                // the retained list reassembles): this target is
                // the peer leg's source, so the peer must not read
                // this fallback as a newer selection later.
                if let Some(flight) = &swap
                    && flight.peer_rollback == SwapPeerRollback::OwnFlight
                    && let Some(view) = &published_target
                {
                    self.scratch.swap_peer_fallbacks.insert(
                        (
                            flight.parent_op.clone(),
                            retained.target.target_output.0.clone(),
                        ),
                        view.clone(),
                    );
                }
                let source_ring = self
                    .world
                    .workspace
                    .mapping
                    .get(&retained.source_output.0)
                    .cloned()
                    .unwrap_or_default();
                if !source_guarded {
                    self.world.workspace.history.observe(
                        &retained.source_output.0,
                        &source_view,
                        &source_ring,
                    );
                }
                // Genuine refusal: discard the unconfirmed logical
                // rotation on both outputs and reconcile each toggle
                // from observed history (unless a newer select owns the
                // output). A reconciled previous equal to the shown view
                // is no toggle at all: clear it rather than leave an
                // inconsistent Previous.
                if !source_guarded {
                    self.reconcile_logical_for_output(&retained.source_output.clone());
                }
                if !target_guarded {
                    self.reconcile_logical_for_output(&retained.target.target_output.clone());
                }
                if self.connection.workspace_mode_setting()
                    != crate::workspace_scope::WorkspaceMode::Shared
                {
                    for (output, guarded) in [
                        (&retained.source_output, source_guarded),
                        (&retained.target.target_output, target_guarded),
                    ] {
                        if guarded {
                            continue;
                        }
                        let current = self.world.workspace.views.get(&output.0).cloned();
                        if current.is_some()
                            && self.world.workspace.history.logical_previous(&output.0) == current
                        {
                            self.world
                                .workspace
                                .history
                                .forget_logical_previous(&output.0);
                        }
                    }
                }
                // Terminal rollback revokes ONLY the exact parent-issued
                // selection binding/scopes/targets by the stored issuing
                // revision: departing-echo tolerance would otherwise keep
                // the rolled-back grant alive to Complete later. Newer
                // selections on the same outputs carry a newer revision
                // and survive; silent drop, no new event or token.
                // Swap legs carry no selection revision and never
                // enter here; their binding retires through the
                // ordinary selection lanes.
                if let Some(sel_rev) = retained.migration_selection_rev {
                    let op_id = retained.target.operation_id.clone();
                    self.world
                        .settlement
                        .retained_selection
                        .retain(|_, binding| {
                            !(binding.parent_op == op_id && binding.rev == sel_rev)
                        });
                    self.world
                        .settlement
                        .selection_scopes
                        .retain(|_, scope| scope.rev != sel_rev);
                    self.world
                        .settlement
                        .selection_targets
                        .retain(|_, entry| entry.rev != sel_rev);
                }
            } else {
                // No rollback: members arrived, closed, or the move was
                // empty — settling to observed with no return onto the
                // source backing. Release it here (option 1) rather than
                // orphaning a dormant pair with the retired flight.
                self.release_migrated_source_backing(
                    &retained.source_output,
                    &retained.target.target_workspace,
                );
                // Proven arrivals spend admission focus.
                if arrived > 0 {
                    for member in &pruned {
                        if self.staged_homing(member).as_ref() == Some(&target_key) {
                            self.world
                                .focus
                                .admission_focus_spent
                                .insert(member.0.clone());
                        }
                    }
                }
            }
            // Settle to observed; the retained logical mapping persists
            // (rolled back above for the wholly-unarrived case).
            // Terminal settlement always retires this leg's refill
            // child; only a rollback that actually reverted the
            // swap's parent target output away from the parent
            // target workspace retires the parent View flight (and
            // the swap pending focus). When the arrived peer stays
            // shown on that output, the parent View must stay so
            // the host is still asked to switch to it and focus
            // can follow; a sibling leg rolling back later in the
            // same pass re-evaluates after its own view restore.
            // A retiring rollback records its typed parent in
            // scratch so the View retires on this report whether it
            // already sits in `keep` (removed here) or is processed
            // later in the pass (dropped on the record in
            // settle_rest): one causal event, no retained-vector
            // order assumption.
            let rolled_back =
                arrived == 0 && !retained.migration_initial_empty && !pruned.is_empty();
            let swap_parent_op = retained
                .swap
                .as_ref()
                .map(|flight| flight.parent_op.clone());
            let parent_still_shown = retained.swap.as_ref().is_some_and(|flight| {
                self.world
                    .workspace
                    .views
                    .get(&flight.parent_target_output.0)
                    .is_some_and(|view| view == &flight.parent_target_workspace)
            });
            keep.retain(|r| {
                !(matches!(&r.target.kind, TransferKind::View)
                    && r.migration_parent_op.as_deref() == Some(op.as_str()))
            });
            if rolled_back
                && !parent_still_shown
                && let Some(parent) = &swap_parent_op
            {
                self.scratch.swap_rollbacks.insert(parent.clone());
                keep.retain(|r| {
                    !(matches!(&r.target.kind, TransferKind::View)
                        && r.target.operation_id == *parent)
                });
                // The swap command's pending-focus slot retires with
                // the rollback, correlated by the originating command
                // sequence alone: an unrelated pending focus carries
                // a different command sequence and is untouched.
                if self
                    .world
                    .focus
                    .pending_focus
                    .as_ref()
                    .is_some_and(|slot| slot.cmd_seq == retained.command_seq)
                {
                    self.world.focus.pending_focus = None;
                }
            }
            return;
        }
        // Native-free originally-empty migration: zero members means
        // no membership to await. Retire at the earliest normal
        // publication alongside the existing zero-member Switch
        // completion; never hold the parent on inventory/screens/
        // gesture gaps, never an artificial wake. Native-owned empty
        // keeps its view-proof path below; nonzero visibility
        // obligations stay held in the selection binding.
        if retained.migration_initial_empty && !self.connection.host_owned_workspace_domains() {
            keep.retain(|r| {
                !(matches!(&r.target.kind, TransferKind::View)
                    && r.migration_parent_op.as_deref() == Some(op.as_str()))
            });
            return;
        }
        // Fresh-report bar: partial inventory, an incomplete screen on
        // either output, or a held scope at either key holds the flight
        // with identities preserved, never settles from a gap. Explicit
        // closes are pruned even across gaps so a fully-closed migration
        // settles without waiting for views that will never arrive.
        let pruned: Vec<WindowId> = retained
            .members
            .iter()
            .filter(|m| !self.world.staged.closes.contains(*m))
            .cloned()
            .collect();
        if pruned.is_empty() && !retained.migration_initial_empty && !retained.members.is_empty() {
            // All members explicitly closed: settle without waiting for
            // views that will never arrive, and release the source
            // backing — closed lifetimes never roll back, so no dormant
            // pair may remain with the retired flight.
            self.release_migrated_source_backing(
                &retained.source_output,
                &retained.target.target_workspace,
            );
            keep.retain(|r| {
                !(matches!(&r.target.kind, TransferKind::View)
                    && r.migration_parent_op.as_deref() == Some(op.as_str()))
            });
            return;
        }
        if !self.migration_members_readable(&retained) {
            let mut held = retained;
            held.members = pruned;
            hold(held);
            return;
        }
        let source_key = DomainKey {
            output: retained.source_output.clone(),
            workspace: crate::directional::WorkspaceId(retained.source_workspace.clone()),
        };
        let target_key = DomainKey {
            output: retained.target.target_output.clone(),
            workspace: crate::directional::WorkspaceId(retained.target.target_workspace.clone()),
        };
        let mut outstanding = Vec::new();
        let mut surviving = Vec::new();
        for member in &pruned {
            if self.world.staged.closes.contains(member) {
                continue;
            }
            match self.staged_homing(member) {
                Some(key)
                    if key == target_key && self.successor_member_arrived(&retained, member) =>
                {
                    surviving.push(member.clone());
                }
                Some(key)
                    if key == source_key
                        || (overlapping
                            && key.output
                                == *self.migration_physical_output(&retained, member)
                            && key.workspace.0 == retained.source_workspace) =>
                {
                    outstanding.push(member.clone());
                    surviving.push(member.clone());
                }
                Some(key) => {
                    if !self.release_refused_migration_member(&retained, member)
                        && (key.output == target_key.output || key.output == source_key.output)
                    {
                        outstanding.push(member.clone());
                        surviving.push(member.clone());
                    }
                }
                None => {
                    outstanding.push(member.clone());
                    surviving.push(member.clone());
                }
            }
        }
        surviving.sort();
        // Deterministic outstanding order for stable retained state.
        outstanding.sort();
        if !outstanding.is_empty() {
            let mut held = retained;
            held.members = surviving;
            hold(held);
            return;
        }
        // No outstanding members: all surviving arrived, all settled
        // externally/closed, or originally empty. A non-empty migration with
        // no survivors settled every member through newer input or close:
        // settle to observed without fighting either view, and release the
        // source backing — with no survivors nothing rolls back, so no
        // dormant pair may remain with the retired flight.
        if surviving.is_empty() && !retained.migration_initial_empty {
            self.release_migrated_source_backing(
                &retained.source_output,
                &retained.target.target_workspace,
            );
            keep.retain(|r| {
                !(matches!(&r.target.kind, TransferKind::View)
                    && r.migration_parent_op.as_deref() == Some(op.as_str()))
            });
            return;
        }
        // Arrival-gated source release (option 1): every surviving
        // member's staged homing names the target (positive per-member
        // native arrival proof above — never roster absence), so the
        // migrated workspace never rolls back onto its source backing.
        // Release its source-output native pairs and adopt listed
        // desktops fresh at native order — selected or not. Settlement
        // below still reconciles against the staged echoes: a
        // staged-unknown echo holds (never settled from a gap), and the
        // fresh echo resolves next round with the switch winning.
        self.release_migrated_source_backing(
            &retained.source_output,
            &retained.target.target_workspace,
        );
        // Every surviving member is proven at the target: spend admission.
        self.world
            .focus
            .admission_focus_spent
            .extend(surviving.iter().map(|member| member.0.clone()));
        // Native-free selection route: the frozen binding owns both views
        // through the existing selection completion, so no logical echo
        // proof gates the Migration. All members arrived (or the move was
        // empty/fully closed above): retire the parent now while the
        // Switch pends on its own visibility and focus proofs. Holds,
        // gaps, refusals, and external supersession above still apply
        // unchanged; only the echo tail is skipped, and no refill child
        // exists on this route. Stable native-free route identity (never
        // the live binding presence: an issued zero-member terminal or a
        // superseded/closed binding must never revert membership to the
        // echo path).
        if !self.connection.host_owned_workspace_domains() {
            keep.retain(|r| {
                !(matches!(&r.target.kind, TransferKind::View)
                    && r.migration_parent_op.as_deref() == Some(op.as_str()))
            });
            return;
        }
        // Both views: the adapter actuates the destination follow and the
        // stored source refill; settlement waits for each echo proof. Empty
        // migrations verify both views exactly like arrived ones. The
        // expected refill rides the parent, so refill-child settlement
        // before the parent never loses the proof: when the child is gone
        // (settled) but the source echo is not the refill, the source moved
        // externally and the parent settles instead of holding forever
        // waiting for a refill that will never be re-actuated (no
        // reactivation, never fighting newer input). When the child is still
        // held (true lag, views never proven), the parent holds and waits.
        // A target echo that moved externally (differs from both the
        // expectation and the last echo) settles instead of fighting.
        if let Some(refill) = retained.migration_refill.as_deref() {
            let source_echo = self
                .world
                .staged
                .echoes
                .get(&retained.source_output.0)
                .cloned();
            if source_echo.is_none() {
                // Unknown source echo with all members arrived: usually a
                // gap (hold, never settle as external). The release above
                // already adopted any listed vacated desktop fresh; its
                // echo resolves next round and the flight settles with the
                // switch winning and the refill retired forever. Window
                // facts never gate this; settlement keeps its own proof
                // gates below.
                let mut held = retained;
                held.members = surviving;
                hold(held);
                return;
            }
            if !refill_child_held && source_echo.as_deref() != Some(refill) {
                // Unknown source echoes hold (gap); only a known different
                // logical id proves external movement.
                let known = self
                    .world
                    .workspace
                    .mapping
                    .get(&retained.source_output.0)
                    .is_some_and(|ring| {
                        source_echo
                            .as_deref()
                            .is_some_and(|echo| ring.iter().any(|id| id == echo))
                    });
                if !known {
                    let mut held = retained;
                    held.members = surviving;
                    hold(held);
                    return;
                }
                // Externally moved source view: settle to observed. The
                // user's switch wins (adopt the echo); the migrated
                // members stay migrated. Drop the refill child.
                if let Some(current) = source_echo {
                    self.world
                        .workspace
                        .views
                        .insert(retained.source_output.0.clone(), current);
                    self.reconcile_logical_for_output(&retained.source_output.clone());
                }
                let target_echo = self
                    .world
                    .staged
                    .echoes
                    .get(&retained.target.target_output.0)
                    .cloned();
                if let Some(current) = target_echo {
                    let known_target = self
                        .world
                        .workspace
                        .mapping
                        .get(&retained.target.target_output.0)
                        .is_some_and(|ring| ring.iter().any(|id| id == &current));
                    if known_target {
                        self.world
                            .workspace
                            .views
                            .insert(retained.target.target_output.0.clone(), current);
                        self.reconcile_logical_for_output(&retained.target.target_output.clone());
                    }
                }
                keep.retain(|r| {
                    !(matches!(&r.target.kind, TransferKind::View)
                        && r.migration_parent_op.as_deref() == Some(op.as_str()))
                });
                return;
            }
        }
        let target_echo = self
            .world
            .staged
            .echoes
            .get(&retained.target.target_output.0)
            .cloned();
        if target_echo.as_deref() != Some(retained.target.target_workspace.as_str()) {
            // Missing echo is a gap: hold, never external supersession and
            // never a ring-head revert.
            if target_echo.is_none() {
                let mut held = retained;
                held.members = surviving;
                hold(held);
                return;
            }
            let last = self.last_view_logical(&retained.target.target_output);
            let last = last.as_deref();
            // A proven-then-abandoned target alone never settles here:
            // with the refill still shown that shape is lag (the target
            // switch simply has not landed yet), so the parent holds and
            // the spent view phase re-actuates it. Only the source side
            // disambiguates abandonment (a proven refill that is no longer
            // shown settles through the source check above). An absent
            // prior baseline never counts as a change: with no known
            // previous value the parent takes the existing hold below,
            // never this external-adoption exit.
            if last.is_some() && target_echo.as_deref() != last {
                // Externally moved target view settles, but unknown ids
                // hold (gap, never external proof).
                let known = self
                    .world
                    .workspace
                    .mapping
                    .get(&retained.target.target_output.0)
                    .is_some_and(|ring| {
                        target_echo
                            .as_deref()
                            .is_some_and(|echo| ring.iter().any(|id| id == echo))
                    });
                if !known {
                    let mut held = retained;
                    held.members = surviving;
                    hold(held);
                    return;
                }
                // Externally moved target view: settle to observed and
                // drop the refill child. The user's switch wins on both
                // outputs (adopt each known echo); the migrated members
                // stay migrated.
                if let Some(current) = target_echo {
                    self.world
                        .workspace
                        .views
                        .insert(retained.target.target_output.0.clone(), current);
                    self.reconcile_logical_for_output(&retained.target.target_output.clone());
                }
                let source_echo = self
                    .world
                    .staged
                    .echoes
                    .get(&retained.source_output.0)
                    .cloned();
                if let Some(current) = source_echo {
                    let known_source = self
                        .world
                        .workspace
                        .mapping
                        .get(&retained.source_output.0)
                        .is_some_and(|ring| ring.iter().any(|id| id == &current));
                    if known_source {
                        self.world
                            .workspace
                            .views
                            .insert(retained.source_output.0.clone(), current);
                        self.reconcile_logical_for_output(&retained.source_output.clone());
                    }
                }
                keep.retain(|r| {
                    !(matches!(&r.target.kind, TransferKind::View)
                        && r.migration_parent_op.as_deref() == Some(op.as_str()))
                });
                return;
            }
            let mut held = retained;
            held.members = surviving;
            hold(held);
            return;
        }
        if let Some(refill) = retained.migration_refill.as_deref()
            && self
                .world
                .staged
                .echoes
                .get(&retained.source_output.0)
                .map(String::as_str)
                != Some(refill)
        {
            let mut held = retained;
            held.members = surviving;
            hold(held);
            return;
        }
        // Settled: record both views in history and drop the refill child.
        let target_ring = self
            .world
            .workspace
            .mapping
            .get(&retained.target.target_output.0)
            .cloned()
            .unwrap_or_default();
        self.world.workspace.history.observe(
            &retained.target.target_output.0,
            &retained.target.target_workspace,
            &target_ring,
        );
        if let Some(refill) = retained.migration_refill.as_deref() {
            let source_ring = self
                .world
                .workspace
                .mapping
                .get(&retained.source_output.0)
                .cloned()
                .unwrap_or_default();
            self.world
                .workspace
                .history
                .observe(&retained.source_output.0, refill, &source_ring);
        }
        keep.retain(|r| {
            !(matches!(&r.target.kind, TransferKind::View)
                && r.migration_parent_op.as_deref() == Some(op.as_str()))
        });
    }
}
