//! Native state-target actuation: intent-storage reconciliation and
//! ordered property-phase writes with durable at-most-once records.

use super::fresh::DiffGate;
use super::fresh::FreshHost;
use super::native_ops::{IntentStorage, NativeOps, StateWrite};
use super::proof::{ensure_fresh, scope_controlled};
use super::state::{ApplyStats, StateWriteRecord};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tiler_core::world_report::{FrameSetter, ScopeAuthority};
use tiler_core::world_report::{StateAttempt, StateProperty, WorldReplyV4};

/// Map one setter disposition onto the mechanical attempt vocabulary.
/// `Some(true)` is an accepted call (never proof by itself), `Some(false)`
/// an explicit refusal, `None` a throwing/ambiguous call.
pub(super) fn frame_setter(wrote: Option<bool>) -> FrameSetter {
    match wrote {
        Some(true) => FrameSetter::Accepted,
        Some(false) => FrameSetter::Refused,
        None => FrameSetter::Threw,
    }
}

/// Ordered property phase rank: the paired publish from `ToggleMaximize`
/// while fullscreen carries `Fullscreen=false` plus `Maximized=true`, so the
/// clear must land before the dependent maximize. Sticky is last because its
/// marker lane may rehome; above sits between them as an independent bit.
pub(super) fn state_property_rank(property: StateProperty) -> u8 {
    match property {
        StateProperty::Fullscreen => 0,
        StateProperty::Maximized => 1,
        StateProperty::Above => 2,
        StateProperty::Sticky => 3,
        // The convention all core callers follow. Any new property must
        // decide its phase here deliberately.
    }
}

/// Reconcile every retained intent desire into durable marker storage before
/// any dependent write.
///
/// A desired row for a window outside this reply's fresh baseline owns no
/// native read: it is absorbed only when the last proven publish already
/// recorded exactly this storage (nothing is owed), and otherwise holds the
/// WHOLE reply. An unreadable current storage or a failed atomic publish
/// holds the same way: no visibility, state, frame, or membership write may
/// run while the marker preimage the core believes it changed is unproven,
/// and the next reply retries. Equal storage writes nothing. Absent rows
/// carry no authority and touch nothing.
#[allow(clippy::too_many_arguments)]
pub(super) fn reconcile_intent(
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    gate: &mut DiffGate,
    entry_obs: u64,
    persisted: &mut HashMap<String, IntentStorage>,
) -> Option<()> {
    for row in &reply.intent_desired {
        let desired = IntentStorage::from_data(row.data.clone());
        if !fresh.baseline.contains_key(&row.win.0) {
            if persisted.get(&row.win.0) == Some(&desired) {
                // A prior proven publish of exactly this storage proves the
                // absent window owes nothing: absorb with no read and no
                // write.
                continue;
            }
            return None;
        }
        let current = ops.read_intent_storage(&row.win.0)?;
        if current != desired {
            if !ensure_fresh(reply, gate, entry_obs, ops) {
                return None;
            }
            if ops
                .write_intent_storage(&row.win.0, row.data.clone())
                .is_err()
            {
                return None;
            }
        }
        persisted.insert(row.win.0.clone(), desired);
    }
    Some(())
}

/// Stage controlled native state targets in ordered property phases.
///
/// Only `StateTarget.authority == Controlled` actuates; anything else is the
/// core's explicit hold and reports nothing. Hidden/iconic rows are skipped
/// unless phase 0 revealed them this pass, and unreadable pre-reads hold with
/// no attempt and no native call, so a possibly-executed write is never
/// invented and an unreadable prerequisite is never papered over.
///
/// The durable `(value, command_seq)` record is checked BEFORE the
/// automatic-clear latch. A redelivery preserves the original evidence and
/// stamp (revision, millis, pre/post, disposition) and never touches native:
/// the core correlates the attempt against the revision it originally acted
/// on, so suppressing a lost-ack redelivery would strand the target. Only
/// then does the one-shot automatic-clear latch apply to requests that are
/// not a redelivery.
#[allow(clippy::too_many_arguments)]
pub(super) fn stage_state_targets(
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    gate: &mut DiffGate,
    entry_obs: u64,
    revealed: &HashSet<String>,
    state_writes: &mut BTreeMap<(String, StateProperty), StateWriteRecord>,
    auto_clear_spent: &mut BTreeSet<(String, StateProperty, bool)>,
    pending_state: &mut BTreeMap<(String, StateProperty), StateAttempt>,
    attempt_ms: u64,
    stats: &mut ApplyStats,
) {
    for row in &reply.windows {
        if row.state.is_empty() {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            return;
        }
        if !scope_controlled(reply, &row.output.0, &row.workspace) {
            continue;
        }
        let Some(base) = fresh.baseline.get(&row.lifetime.0) else {
            continue;
        };
        // A window shown by the visibility phase this pass may proceed from
        // its stale observation preimage; the show lane already proved the
        // live visibility transition.
        if !revealed.contains(&row.lifetime.0) && (base.hidden || base.iconic) {
            continue;
        }
        let mut targets = row.state.clone();
        targets.sort_by_key(|target| state_property_rank(target.property));
        for target in targets {
            if target.authority != ScopeAuthority::Controlled {
                continue;
            }
            let key = (row.lifetime.0.clone(), target.property);
            if let Some(record) = state_writes.get(&key)
                && record.value == target.value
                && record.command_seq == target.command_seq
            {
                // Acknowledgement lost: redeliver the original attempt
                // unchanged (revision, stamps, pre/post, disposition) and
                // never touch native again. This precedes the one-shot
                // automatic-clear latch so a redelivered automatic clear is
                // still reported and the core can correlate the revision it
                // originally acted on.
                pending_state.insert(key, record.attempt.clone());
                continue;
            }
            if target.automatic_clear
                && auto_clear_spent.contains(&(key.0.clone(), key.1, target.value))
            {
                // One-shot: this exact automatic clear already ran once and
                // the record above proves this is not a redelivery of it.
                continue;
            }
            let Some(pre) = ops.read_state(&row.lifetime.0, target.property) else {
                stats.held += 1;
                continue;
            };
            if pre == target.value {
                // Already at the target: no native call, no attempt row.
                // The reply's own observation proves the value.
                continue;
            }
            if !ensure_fresh(reply, gate, entry_obs, ops) {
                stats.stopped_mid_apply = true;
                return;
            }
            let disposition = match ops.write_state(&row.lifetime.0, target.property, target.value)
            {
                StateWrite::NotAttempted => {
                    stats.held += 1;
                    continue;
                }
                StateWrite::Called(accepted) => frame_setter(Some(accepted)),
                StateWrite::Threw => frame_setter(None),
            };
            let attempt = StateAttempt {
                window: row.lifetime.clone(),
                property: target.property,
                target: target.value,
                // The acted-on reply's revision, never a target-local one:
                // the core correlates against [binding revision, latest].
                revision: reply.state_revision,
                disposition,
                pre: Some(pre),
                post: ops.read_state(&row.lifetime.0, target.property),
                attempt_ms,
            };
            state_writes.insert(
                key.clone(),
                StateWriteRecord {
                    value: target.value,
                    command_seq: target.command_seq,
                    attempt: attempt.clone(),
                },
            );
            if target.automatic_clear {
                auto_clear_spent.insert((key.0.clone(), key.1, target.value));
            } else {
                // An honest explicit write re-arms the one-shot automatic
                // clear for this property.
                auto_clear_spent
                    .retain(|(token, property, _)| token != &key.0 || *property != key.1);
            }
            pending_state.insert(key, attempt);
        }
    }
}
