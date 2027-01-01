use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::WindowId;
use crate::session::DomainKey;
use crate::world_attempts::{AttemptDisposition, MemberAttemptDisposition, PropertyAttempt};
use crate::world_engine::RetainedTransfer;
use crate::world_report::{TransferKind, WorkspaceRef, WorldCommand};

impl WorldTransaction<'_> {
    /// Settle outstanding window and migration transfers plus explicit
    /// float placements against the staged homing, raw echoes, and raw
    /// correlated attempt facts. Runs after [`WorldEngine::build_staged`]
    /// and before the sweep.
    pub(crate) fn settle_rest(
        &mut self,
        current_command: Option<&WorldCommand>,
        issue: &crate::world_engine::EventIssue,
        consumed: bool,
    ) {
        // Directional maximize-clears settle first so a proven clear
        // resumes its original intent (tiled engine move or retained float
        // half) in this same pass: the sweep and publish below then apply
        // the continuation coherently in one reply. Born clears settle
        // next: a proven born clear retires before the sweep publishes the
        // next reply, so the desire drops exactly when proof lands. The
        // explicit clear phase does both at this former two-call position,
        // before member continuation below.
        self.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command,
            issue,
            consumed,
        });
        if self.connection.shared_roster_slots() {
            self.settle_floats();
            return;
        }
        // Canonical membership correlation/retention: exact (op, window,
        // target) evidence stages into every retained member/predecessor/
        // migration slot before any hold. Window transfers gate membership
        // independently of the frozen selection binding's destination
        // visibility/focus completion.
        self.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Members);
        // Freeze the views swap rollback guards read, before any leg's
        // rollback writes a restore view this pass. Only outputs a
        // retained swap leg can guard are copied; with no swap leg
        // pending the snapshot stays empty and nothing allocates.
        self.scratch.swap_guard_views.clear();
        self.scratch.swap_peer_fallbacks.clear();
        let retained = &self.world.settlement.retained;
        let views = &self.world.workspace.views;
        for transfer in retained.iter().filter(|transfer| transfer.swap.is_some()) {
            for output in [
                transfer.source_output.0.as_str(),
                transfer.target.target_output.0.as_str(),
            ] {
                if !self.scratch.swap_guard_views.contains_key(output)
                    && let Some(view) = views.get(output)
                {
                    self.scratch
                        .swap_guard_views
                        .insert(output.to_owned(), view.clone());
                }
            }
        }
        let mut keep: Vec<RetainedTransfer> = Vec::new();
        for mut retained in std::mem::take(&mut self.world.settlement.retained) {
            let raw = retained.pending_member.clone();
            let raw_member = raw
                .as_ref()
                .and_then(crate::world_attempts::PropertyAttempt::as_member);
            // Effective current call source: the exact raw pre names where the
            // window actually sat before this call, kept as an Option so an
            // unreadable pre is not mistaken for proof. Absent, unmapped, or
            // wrong-namespace pre falls back to the retained source.
            let call_source = raw_member.and_then(|attempt| {
                let output = match attempt.pre.as_ref()? {
                    WorkspaceRef::Logical { output, .. } | WorkspaceRef::Native { output, .. } => {
                        output
                    }
                };
                self.effective_member_pre(
                    attempt,
                    output,
                    self.connection.host_owned_workspace_domains(),
                )
            });
            let (call_output, call_workspace) = call_source.clone().unwrap_or_else(|| {
                (
                    retained.source_output.clone(),
                    retained.source_workspace.clone(),
                )
            });
            let raw_refused = match &retained.target.kind {
                TransferKind::Window(_) => raw_member.is_some_and(|attempt| {
                    self.member_refused(
                        attempt,
                        &call_output,
                        &retained.target.target_output,
                        &retained.target.target_workspace,
                        self.connection.host_owned_workspace_domains(),
                    )
                }),
                _ => false,
            };
            // Proven arrival from raw attempt evidence: an accepted write
            // whose effective post names the target homing (logical post,
            // else the host-owned native post readback translated through
            // this engine's own bindings). The immediate readback proves
            // the write landed even when the staged capture is intermediate.
            let raw_arrival_proves = match &retained.target.kind {
                TransferKind::Window(_) => raw_member.is_some_and(|attempt| {
                    self.member_post_proves_target(
                        attempt,
                        self.connection.host_owned_workspace_domains(),
                    )
                }),
                _ => false,
            };
            // Consumption spends the operation, not settlement. Calls always
            // spend; no-call requires exact target proof.
            let host_owned = self.connection.host_owned_workspace_domains();
            // A predecessor proven not to have written carries no own-write
            // disambiguation value, so drop it before the fence decision.
            self.prune_non_executing_predecessors(&mut retained.member_predecessors);
            let latest_consumed = match &retained.target.kind {
                TransferKind::Window(_) => {
                    raw_member.is_some_and(|attempt| match attempt.disposition {
                        MemberAttemptDisposition::Called(_) => true,
                        MemberAttemptDisposition::AlreadyAtTarget => {
                            self.member_post_proves_target(attempt, host_owned)
                        }
                        MemberAttemptDisposition::RefusedBeforeCall => false,
                    })
                }
                _ => false,
            };
            // Only a consumed latest with a readable current source or a
            // proven target write may erase own-write correlation: consumed
            // with an unreadable source and no target proof is not evidence
            // of external input, so predecessor own-write knowledge survives
            // to protect the latest over an exact old own arrival.
            if latest_consumed && (call_source.is_some() || raw_arrival_proves) {
                retained.member_predecessors.clear();
                retained.predecessor_overflowed = false;
            }
            let outstanding_predecessors =
                !retained.member_predecessors.is_empty() || retained.predecessor_overflowed;
            // A no-call refusal names one observed home, not a fabricated
            // pre/post write pair. Eligibility is decided only after proven
            // non-executing predecessors are pruned and any consumed-latest
            // clear above: an outstanding predecessor (including overflowed
            // history) keeps the own-write fence, so the refusal cannot
            // settle over it. The post is pinned to one native ref on the
            // exact call source output translating to the call workspace.
            let no_call_home = if matches!(retained.target.kind, TransferKind::Window(_)) {
                raw_member.filter(|attempt| {
                    host_owned
                        && !retained.policy
                        && !outstanding_predecessors
                        && attempt.disposition == MemberAttemptDisposition::RefusedBeforeCall
                        && attempt.pre.is_none()
                        && (call_output != retained.target.target_output
                            || call_workspace != retained.target.target_workspace)
                        && self
                            .effective_member_post_on(attempt, &call_output, true)
                            .is_some_and(|(_, workspace)| workspace == call_workspace)
                })
            } else {
                None
            };
            // Without latest consumption, and with any outstanding
            // predecessor, a bare independent target fact must not retire
            // the latest transfer. `raw_arrival_proves` above is left
            // untouched so an exact valid raw arrival still settles.
            let independent_blocked_by_predecessors = !latest_consumed && outstanding_predecessors;
            let predecessor_own_write = |observed: &DomainKey| {
                retained.member_predecessors.iter().any(|(pred, attempt)| {
                    attempt
                        .as_ref()
                        .and_then(PropertyAttempt::as_member)
                        .is_some()
                        && pred.target_output == observed.output
                        && pred.target_workspace == observed.workspace.0
                })
            };
            match &retained.target.kind {
                TransferKind::Window(window) => {
                    let lost_fresh_target = retained.fresh_placement
                        && (!crate::world_engine::RawRouting::from_staged(&self.world.staged)
                            .output_present(&retained.target.target_output)
                            || !self.known_workspace(
                                &retained.target.target_output,
                                &retained.target.target_workspace,
                            ));
                    if lost_fresh_target
                        || (retained.fresh_placement
                            && self.scratch.fresh_state_windows.contains(window))
                    {
                        let home = if lost_fresh_target {
                            self.fresh_physical_home(window)
                        } else {
                            self.staged_homing(window)
                        };
                        if let Some(home) = home {
                            self.commit_send_member(window, &home);
                        }
                        continue;
                    }
                    let homing = self.staged_homing(window);
                    let closed = self.world.staged.closes.contains(window);
                    let source_key = DomainKey {
                        output: call_output.clone(),
                        workspace: crate::directional::WorkspaceId(call_workspace.clone()),
                    };
                    let target_key = DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: crate::directional::WorkspaceId(
                            retained.target.target_workspace.clone(),
                        ),
                    };
                    // Held moves only: adopt readable external third-home
                    // evidence, or reconcile to the observed home on a
                    // recovery edge. Neither path reauthorizes the write.
                    // A possibly executed predecessor (including evicted
                    // history) cannot prove the move was external. A
                    // correlated no-call refusal at the readable source is
                    // excluded here so the ordinary refusal branch below
                    // checks every fence (including exact staged fact
                    // agreement) and retires its follow grant exactly once;
                    // an external third home keeps this adoption path and
                    // retires its own follow grant below: the mover never
                    // arrived at the target, so the grant must not strand
                    // (its pending departing view would wedge idle adoption).
                    if retained.target.held
                        && !closed
                        && !retained.predecessor_overflowed
                        && let Some(observed) = homing.as_ref().filter(|key| *key != &target_key)
                        && !(no_call_home.is_some() && observed == &source_key)
                        && (observed != &source_key || !raw_arrival_proves)
                        && (self.world.staged.recovery_epoch_advanced
                            || (observed != &source_key
                                && (observed.output != retained.source_output
                                    || observed.workspace.0 != retained.source_workspace)))
                        && !predecessor_own_write(observed)
                        // An exact crossing continuation (below) is own
                        // move evidence, never an external home to adopt:
                        // a flight held while its consumed monitor leg
                        // was still landing keeps its correlation through
                        // the retained attempt instead of being adopted
                        // away at the intermediate primary landing.
                        && !self.crossing_continuation(
                            window,
                            &retained,
                            raw_member,
                            &call_source,
                            observed,
                            raw_arrival_proves,
                        )
                        && self.held_transfer_home_readable(window, observed, host_owned)
                    {
                        // Rebuilding domains without the retained flight
                        // adopts this receipt through the normal homing
                        // route. The sweep must not keep its optimistic slot.
                        self.scratch
                            .pending_forget
                            .push((target_key, window.clone()));
                        if retained.target.follow {
                            self.retire_refused_follow(
                                &retained.target.operation_id,
                                retained.command_seq,
                            );
                        }
                        continue;
                    }
                    // Ambiguous raw evidence (any correlated attempt that
                    // is neither proof nor proven refusal) holds the
                    // target without re-actuation; no raw at all holds
                    // plainly so a later report can still dispatch.
                    let ambiguous = raw_member.is_some() && !raw_refused && no_call_home.is_none();
                    if homing.as_ref() == Some(&target_key) {
                        // Target observation wins over stale refusal: arrival
                        // proves before any raw refusal reconciles.
                        // Explicit close settles even on arrival proof.
                        if closed {
                            // Explicit close settles; the sweep forgets it.
                        } else {
                            let same_output = call_output == retained.target.target_output;
                            // Native-derived receipt proof (host-owned only;
                            // native-free carries no receipt vocabulary).
                            let observed_proves = self
                                .world
                                .staged
                                .facts
                                .get(window)
                                .and_then(|fact| {
                                    if self.connection.host_owned_workspace_domains() {
                                        self.effective_logical_receipt(fact)
                                    } else {
                                        None
                                    }
                                })
                                .as_deref()
                                == Some(retained.target.target_workspace.as_str());
                            // Staged homing alone never confirms: an active
                            // gesture shields the mover at its retained home
                            // (already the target after commit), and the
                            // committed session already homes same-output
                            // sends at the target before the native moves.
                            // Same-output needs observed receipt or raw post;
                            // cross-output needs a raw current fact at the
                            // target output (plus the native receipt naming
                            // the target when host-owned) or the exact raw
                            // post. Source facts, unknown outputs, and
                            // shielding alone never prove arrival.
                            let independent_proves = if same_output {
                                observed_proves || raw_arrival_proves
                            } else {
                                let fact_at_target = self
                                    .world
                                    .staged
                                    .facts
                                    .get(window)
                                    .and_then(|fact| fact.output.as_ref())
                                    == Some(&retained.target.target_output);
                                let receipt_ok = !self.connection.host_owned_workspace_domains()
                                    || observed_proves;
                                (fact_at_target && receipt_ok) || raw_arrival_proves
                            };
                            // With an outstanding predecessor and no latest
                            // consumption, a bare independent target fact
                            // never retires the latest transfer; an exact
                            // raw arrival (`raw_arrival_proves`) still
                            // settles via the untouched lane above.
                            let independent_proves = independent_proves
                                && !(independent_blocked_by_predecessors && !raw_arrival_proves);
                            if !independent_proves {
                                let mut held = retained;
                                // Any raw member reply (proven refusal
                                // included) with fallback homing at the
                                // target and no independent arrival proof
                                // latches held: the reply already spent
                                // its call, so the flight must never
                                // publish as live/re-dispatchable.
                                if raw_member.is_some() {
                                    held.target.held = true;
                                }
                                keep.push(held);
                            } else {
                                // Confirmed arrival retires this flight:
                                // hand the proof to any view follow this
                                // operation owns (the raw arrival proof
                                // or a fresh receipt there) before the
                                // flight drops.
                                // Proven arrival spends admission focus.
                                self.world
                                    .focus
                                    .admission_focus_spent
                                    .insert(window.0.clone());
                                self.latch_follow_from_member_arrival(
                                    &retained,
                                    raw_arrival_proves,
                                );
                            }
                        }
                        // Otherwise confirmed: the flight drops.
                    } else if closed {
                        // Explicit close settles; the sweep forgets the slot.
                    } else if raw_refused || no_call_home.is_some() {
                        // Proven refusal reconciles only against current
                        // readable complete source-unchanged proof: raw alone
                        // across missing facts never restores/deletes state.
                        // Target arrival already won above; gaps hold with
                        // the raw staged (as floats do), never settling from
                        // absence. Minimized/unreadable facts hold.
                        let gapped = !self.world.staged.observation.inventory_complete
                            || self.screen_complete(&call_output) != Some(true)
                            || self.screen_complete(&retained.target.target_output) != Some(true)
                            || self.world.staged.gesture_barrier;
                        if gapped {
                            let mut held = retained;
                            held.target.held = true;
                            keep.push(held);
                        } else {
                            let fact_ok = self.world.staged.facts.get(window).is_some_and(|fact| {
                                fact.rect.is_some()
                                    && fact.minimized != Some(true)
                                    && !self.world.staged.closes.contains(window)
                                    && no_call_home.is_none_or(|attempt| {
                                        matches!(
                                            &attempt.post,
                                            Some(WorkspaceRef::Native { output, workspace })
                                                if fact.output.as_ref() == Some(output)
                                                    && fact.native_workspace.as_deref()
                                                        == Some(workspace.as_str())
                                        )
                                    })
                            });
                            let pre_key = raw_member.and_then(|attempt| {
                                self.effective_member_pre(
                                    attempt,
                                    &call_output,
                                    self.connection.host_owned_workspace_domains(),
                                )
                                .map(|(out, ws)| DomainKey {
                                    output: out.clone(),
                                    workspace: crate::directional::WorkspaceId(ws.clone()),
                                })
                            });
                            let fresh_source =
                                retained.fresh_placement
                                    && raw_refused
                                    && call_output == retained.source_output
                                    && call_workspace == retained.source_workspace
                                    && self.world.staged.facts.get(window).is_some_and(|fact| {
                                        fact.output.as_ref() == Some(&call_output)
                                    });
                            if fact_ok
                                && (fresh_source
                                    || (pre_key.is_some() && pre_key.as_ref() == homing.as_ref())
                                    || (no_call_home.is_some()
                                        && homing.as_ref() == Some(&source_key)))
                            {
                                if fresh_source {
                                    let home =
                                        if self.known_workspace(&call_output, &call_workspace) {
                                            Some(source_key)
                                        } else {
                                            homing
                                        };
                                    if let Some(home) = home {
                                        self.commit_send_member(window, &home);
                                    }
                                }
                                // Settle to observed: the refused preimage
                                // survived unchanged on readable evidence.
                                // Deferred until after the sweep: the
                                // unshielded sweep may re-store the slot
                                // while converging back to observed.
                                self.scratch.pending_forget.push((
                                    DomainKey {
                                        output: retained.target.target_output.clone(),
                                        workspace: crate::directional::WorkspaceId(
                                            retained.target.target_workspace.clone(),
                                        ),
                                    },
                                    window.clone(),
                                ));
                                // A settled refusal retires its own follow
                                // grant: this mover never arrived. A newer
                                // selection keeps its own grant.
                                if retained.target.follow {
                                    self.retire_refused_follow(
                                        &retained.target.operation_id,
                                        retained.command_seq,
                                    );
                                }
                            } else {
                                // Missing/gapped echo, unreadable/minimized
                                // fact, or moved preimage: hold with the raw
                                // retained for later readable reconciliation.
                                let mut held = retained;
                                held.target.held = true;
                                keep.push(held);
                            }
                        }
                    } else if let Some(key) = homing {
                        // A translated native post readback proves the
                        // window reached the target even when the staged
                        // capture is intermediate (delayed capture at the
                        // source): the transfer settles on the proven write
                        // instead of holding or adopting the stale reading
                        // as outside input. A different known staged homing
                        // stays newer external input and wins below.
                        if key == source_key && raw_arrival_proves {
                            // Proven arrival spends admission focus.
                            self.world
                                .focus
                                .admission_focus_spent
                                .insert(window.0.clone());
                            self.latch_follow_from_member_arrival(&retained, raw_arrival_proves);
                        } else if key != source_key {
                            // Strict PrimaryOnly crossing continuation: an
                            // accepted monitor move out of a static
                            // secondary lands the window on the primary's
                            // active workspace before any workspace move is
                            // pin-safe. When the exact crossing flight's
                            // own attempt and the fresh capture prove that
                            // intermediate landing (readable `sticky:
                            // false` on the still-proved primary target),
                            // the flight stays live so the next reply
                            // re-dispatches the workspace move. A flight
                            // held while waiting out an unconsumed
                            // monitor leg (its readback still named the
                            // source) continues the same way: the latch
                            // clears here and only the workspace leg is
                            // re-dispatched, never the monitor move. Any
                            // doubt (stale roles, pinned or unreadable
                            // sticky, unrelated attempt evidence) falls
                            // through to the fences below.
                            if self.crossing_continuation(
                                window,
                                &retained,
                                raw_member,
                                &call_source,
                                &key,
                                raw_arrival_proves,
                            ) {
                                retained.target.held = false;
                                retained.source_output = key.output.clone();
                                retained.source_workspace = key.workspace.0.clone();
                                // Monitor leg spent: drop its attempt so
                                // it cannot stage as the workspace leg's
                                // evidence under the rewritten source.
                                retained.pending_member = None;
                                keep.push(retained);
                            } else if predecessor_own_write(&key) {
                                // When the current homing exactly matches a
                                // predecessor target backed by
                                // possibly-executed own evidence, the latest
                                // transfer is preserved: the window may
                                // have been left there by our own earlier write,
                                // so the location is not proven external
                                // supersession. No raw historical correlation
                                // falls through to the untouched external
                                // supersession below. Unconsumed/no-raw evidence
                                // keeps it unheld; ambiguous raw evidence latches
                                // held so spent calls cannot reauthorize
                                // actuation.
                                retained.source_output = key.output.clone();
                                retained.source_workspace = key.workspace.0.clone();
                                if ambiguous {
                                    retained.target.held = true;
                                }
                                keep.push(retained);
                            } else if retained.target.held {
                                // Only the readable recovery path above may
                                // abandon a held move without exact proof.
                                keep.push(retained);
                            } else if retained.policy {
                                // Newer external input off both transfer screens
                                // wins; a contradictory receipt on either screen
                                // holds (never proves arrival, never fought).
                                // Hotplug policy intents are the exception: the
                                // screen vanished under the member (no newer
                                // user input), so the intent holds instead of
                                // dropping, and the outstanding flight keeps the
                                // member homed until arrival proves it. SOURCE
                                // provenance narrows the hold: a fact still on
                                // a retained source native (or with unknown
                                // native) is stale topology evidence and holds;
                                // a fact on a different genuine native is newer
                                // external input and supersedes the flight
                                // (drop, so reconcile adopts the receipt through
                                // the existing path; no new ledger).
                                // Capability-gated SOURCE narrowing: without
                                // host-owned evidence no Value ever proves
                                // external input, so the policy holds.
                                if !self.connection.host_owned_workspace_domains() {
                                    keep.push(retained);
                                } else {
                                    let source_natives: BTreeSet<String> = self
                                        .world
                                        .settlement
                                        .native_map
                                        .iter()
                                        .filter(|((out, _), logical)| {
                                            out == &retained.source_output.0
                                                && *logical == &retained.source_workspace
                                        })
                                        .map(|((_, native), _)| native.clone())
                                        .collect();
                                    let stale = match self
                                        .world
                                        .staged
                                        .facts
                                        .get(window)
                                        .and_then(|fact| fact.native_workspace.as_deref())
                                    {
                                        Some(native) => {
                                            if !source_natives.is_empty() {
                                                source_natives.contains(native)
                                            } else {
                                                // Unbacked hosted unit (return source has
                                                // no lane yet): use the target binding
                                                // for the same logical as the stale
                                                // proxy. A backed source stays
                                                // authoritative so a genuine move
                                                // still supersedes.
                                                self.world
                                                    .settlement
                                                    .native_map
                                                    .iter()
                                                    .filter(|((out, _), logical)| {
                                                        out == &retained.target.target_output.0
                                                            && *logical
                                                                == &retained.source_workspace
                                                    })
                                                    .map(|((_, native_id), _)| native_id.clone())
                                                    .any(|id| id == native)
                                            }
                                        }
                                        None => true,
                                    };
                                    if stale {
                                        keep.push(retained);
                                    }
                                }
                            } else if key.output == target_key.output
                                || key.output == source_key.output
                            {
                                let mut held = retained;
                                if ambiguous {
                                    held.target.held = true;
                                }
                                keep.push(held);
                            } else if retained.target.follow {
                                // Third-output external supersession: the
                                // mover landed on neither transfer screen,
                                // so this flight drops without arrival.
                                // Retire its follow grant like a settled
                                // refusal; a newer selection keeps its own.
                                self.retire_refused_follow(
                                    &retained.target.operation_id,
                                    retained.command_seq,
                                );
                            }
                        } else if ambiguous {
                            let mut held = retained;
                            held.target.held = true;
                            keep.push(held);
                        } else {
                            keep.push(retained);
                        }
                    } else if ambiguous {
                        let mut held = retained;
                        held.target.held = true;
                        keep.push(held);
                    } else {
                        // Absent everywhere and not closed: never infer a
                        // close; retain across the gap.
                        keep.push(retained);
                    }
                }
                TransferKind::View => {
                    // Retained by the pre-stage view pass only when the
                    // echo is stale (refill children settle with their
                    // migration parent); nothing left to do here. One
                    // exception: a swap parent View retires when a
                    // sibling leg rolled back this report (recorded in
                    // scratch by the rollback itself), whatever the
                    // retained-vector order and whatever the other
                    // leg's state. Exact parent identity suffices:
                    // scratch only ever records swap parent operation
                    // ids. Arrival alone never retires it here: the
                    // view-proof lane owns that.
                    let rolled_back = self
                        .scratch
                        .swap_rollbacks
                        .contains(&retained.target.operation_id);
                    if !rolled_back {
                        keep.push(retained);
                    }
                }
                TransferKind::Migration => {
                    let lineage = self
                        .world
                        .settlement
                        .migration_lineages
                        .get_key_value(&retained.target.operation_id)
                        .map(|(op, _)| (op.clone(), retained.target.target_workspace.clone()));
                    self.settle_migration(retained, &mut keep);
                    if let Some((op, workspace)) = lineage
                        && keep.last().is_none_or(|row| row.target.operation_id != op)
                        && let Some(lineage) = self.world.settlement.migration_lineages.remove(&op)
                    {
                        for output in lineage.former_sources {
                            self.release_migrated_source_backing(&output, &workspace);
                        }
                    }
                }
            }
        }
        // Stamp peer-rollback fallbacks recorded this pass onto
        // the still-live peer flights, whatever order the legs
        // were processed in.
        if !self.scratch.swap_peer_fallbacks.is_empty() {
            for transfer in &mut keep {
                if let Some(flight) = &mut transfer.swap {
                    let key = (flight.parent_op.clone(), transfer.source_output.0.clone());
                    if let Some(view) = self.scratch.swap_peer_fallbacks.get(&key) {
                        flight.peer_rollback_view_on_source = Some(view.clone());
                    }
                }
            }
        }
        self.world.settlement.retained = keep;
        self.settle_floats();
    }

    /// Whether one retained window flight is an exact PrimaryOnly
    /// crossing continuation: host-owned primary-only scope, a
    /// non-policy flight with no outstanding predecessors, and a
    /// correlated accepted monitor-move attempt whose readable preimage
    /// is exactly the retained static-secondary source. The fresh
    /// capture must still prove the target output as primary, still
    /// hold the source as a valid non-held screen, and home the window
    /// on that primary's proved active native workspace with readable
    /// `sticky: false` - a monitor landing goes to the active
    /// workspace, so any other primary workspace is external input,
    /// never this crossing. A genuinely unreadable attempt post
    /// (`None`) is admissible; a present post that cannot translate or
    /// names anywhere else is contradictory evidence and fails. The
    /// flight may be held (latched while the consumed monitor leg was
    /// still landing with its readback naming the source): the
    /// retained attempt is the exact causal correlation, and the
    /// caller clears the latch so only the workspace leg re-dispatches.
    /// Stale roles fail closed here: a re-designated source or an
    /// undesignated primary never continues.
    fn crossing_continuation(
        &self,
        window: &WindowId,
        retained: &RetainedTransfer,
        attempt: Option<&crate::world_attempts::MemberAttemptEvidence>,
        call_source: &Option<(crate::directional::OutputId, String)>,
        observed: &DomainKey,
        raw_arrival_proves: bool,
    ) -> bool {
        if !self.connection.primary_only_native_selector()
            || retained.policy
            || raw_arrival_proves
            || !retained.member_predecessors.is_empty()
            || retained.predecessor_overflowed
        {
            return false;
        }
        let Some(attempt) = attempt.filter(|attempt| {
            attempt.disposition == MemberAttemptDisposition::Called(AttemptDisposition::Accepted)
        }) else {
            return false;
        };
        // Exact flight: the readable attempt preimage is the retained
        // source, never the unreadable-pre fallback.
        if call_source.as_ref().is_none_or(|(output, workspace)| {
            output != &retained.source_output || workspace != &retained.source_workspace
        }) {
            return false;
        }
        let target_output = &retained.target.target_output;
        // Fresh target authority: the incoming capture still proves
        // this target output as the primary.
        if Self::primary_only_authority_in(&self.world.staged) != Some(target_output)
            || observed.output != *target_output
        {
            return false;
        }
        // Fresh source role: still a valid, non-held, distinct screen.
        let source_output = &retained.source_output;
        if *source_output == *target_output
            || !self
                .world
                .staged
                .screens
                .iter()
                .any(|screen| &screen.output == source_output)
            || self
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| &held.output == source_output)
        {
            return false;
        }
        // The accepted call's readback names only where this crossing
        // could have put the window by readback time. A genuinely
        // unreadable post (`None`) carries no contradiction; a present
        // post that cannot translate on its own output, or names
        // anywhere else, is newer input, never this crossing.
        if attempt.post.is_some() {
            let Some(post) = self.effective_member_post(attempt, true) else {
                return false;
            };
            if post != (source_output.clone(), retained.source_workspace.clone())
                && post != (observed.output.clone(), observed.workspace.0.clone())
            {
                return false;
            }
        }
        // The observed home must be the target primary's proved active
        // native workspace in this capture: the only workspace a
        // monitor landing can produce. An unknown or inactive current
        // never continues.
        let active_ok = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|row| &row.output == target_output)
            .is_some_and(|row| {
                row.current_known
                    && row.current_native.as_deref().is_some_and(|active| {
                        self.world
                            .staged
                            .facts
                            .get(window)
                            .and_then(|fact| fact.native_workspace.as_deref())
                            == Some(active)
                            && self.native_logical(target_output, active).as_deref()
                                == Some(observed.workspace.0.as_str())
                    })
            });
        if !active_ok {
            return false;
        }
        // Readable unpinned evidence on the proved primary: only then
        // is the follow-up workspace move pin-safe to re-dispatch.
        let fact_ok = self.world.staged.facts.get(window).is_some_and(|fact| {
            fact.sticky == Some(false) && fact.output.as_ref() == Some(target_output)
        });
        fact_ok && self.held_transfer_home_readable(window, observed, true)
    }

    fn held_transfer_home_readable(
        &self,
        window: &WindowId,
        home: &DomainKey,
        host_owned: bool,
    ) -> bool {
        if !self.world.staged.observation.inventory_complete
            || self.world.staged.gesture_barrier
            || self.is_held_window(window)
            || self.is_excluded_window(window)
            || self.derived_for(window).hold
            || self.screen_complete(&home.output) != Some(true)
            || !self.known_workspace(&home.output, &home.workspace.0)
        {
            return false;
        }
        self.world.staged.facts.get(window).is_some_and(|fact| {
            fact.rect.is_some()
                && fact.minimized == Some(false)
                && fact.output.as_ref().is_some_and(|output| {
                    if host_owned {
                        // A floating receipt can name a logical home on
                        // another output without moving the physical frame.
                        self.effective_logical_receipt(fact).as_deref()
                            == Some(home.workspace.0.as_str())
                    } else {
                        output == &home.output
                    }
                })
        })
    }
}
