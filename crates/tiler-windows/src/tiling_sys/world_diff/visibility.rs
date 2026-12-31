//! Truthful per-window visibility lane: show/hide staging with
//! at-most-once tuple records over fresh reads.

use super::fresh::DiffGate;
use super::fresh::{FreshHost, lifetime_ok};
use super::native_ops::{BatchVisibilityError, HideBatchItem, NativeOps};
use super::proof::{ensure_fresh, view_transfer_yields_to_per_window_lane};
use super::state::ApplyStats;
use std::collections::{BTreeMap, HashSet};
use tiler_core::directional::OutputId;
use tiler_core::world_report::{
    AfterShownMember, ArrivalBracket, FocusFeedback, FocusNoCallReason, FrameSetter,
    ScopeAuthority, VisibilityAttempt, VisibilityDisposition, VisibilityReason, VisibilitySample,
    WindowDesire, WorldReplyV4,
};
use tiler_core::world_report::{
    ArrivalLocation, FocusDisposition, HoldReason, LastWritePath, TransferKind, VisibilityFact,
};

/// One truthful visibility read: the identity/lifetime/project-suppression
/// sample plus the native fullscreen fact used only to classify a bounded
/// hold reason. Missing facts stay `None` (unknown never proves).
#[derive(Debug, Clone, Copy)]
pub(super) struct VisibilityRead {
    sample: VisibilitySample,
    fullscreen: bool,
    /// Sticky windows stay visible on every workspace: the adapter never
    /// issues a hide for them, matching the combined-switch departure rule.
    sticky: bool,
    /// The live window carries the project's committed hide claim. Host
    /// facts stay authoritative for observed visibility; this claim only
    /// lets the show lane act on a window we already suppressed when those
    /// facts are unreadable.
    hidden_claim: bool,
    /// The committed hide claim is still unconfirmed: the async hide post
    /// is outstanding and may yet land over a window that already reads
    /// visible. Only an exact read proving the window hidden lifts this.
    hide_uncertain: bool,
}

pub(super) fn read_visibility(
    ops: &mut dyn NativeOps,
    fresh: &FreshHost,
    token: &str,
    obs: u64,
) -> Option<VisibilityRead> {
    let live = ops.read_window(token)?;
    let matched = fresh
        .baseline
        .get(token)
        .is_some_and(|base| base.key == live.key && lifetime_ok(&live, &fresh.stored_tags));
    let facts = live.facts;
    let visible = facts.map(|facts| facts.visible);
    // A committed hide claim is the only proof of project-owned
    // suppression. An unhidden invisible window (cloaked, occlusion) is
    // never claimed as ours.
    let suppression_owned = match visible {
        Some(_) if live.hidden => Some(true),
        Some(_) => Some(false),
        None => None,
    };
    Some(VisibilityRead {
        sample: VisibilitySample {
            obs,
            lifetime_matched: Some(matched),
            visibility: VisibilityFact {
                visible,
                suppression_owned,
            },
            minimized: if live.iconic {
                Some(true)
            } else {
                facts.map(|facts| facts.minimized)
            },
            host_hidden: facts.map(|facts| facts.cloaked),
        },
        fullscreen: facts.is_some_and(|facts| facts.captionless_fullscreen),
        sticky: live.sticky,
        hidden_claim: live.hidden,
        hide_uncertain: ops.hide_uncertain(token),
    })
}

/// Bounded mechanical reason carried by a not-called visibility row. The
/// core's hold/exclusion authority maps to the closed wire vocabulary; a
/// live fullscreen fact is always the more specific `Fullscreen`.
pub(super) fn visibility_reason(
    authority: ScopeAuthority,
    read: &VisibilityRead,
) -> VisibilityReason {
    if read.fullscreen {
        return VisibilityReason::Fullscreen;
    }
    match authority {
        ScopeAuthority::Controlled => {
            if read.sample.visibility.visible.is_none() {
                VisibilityReason::Unreadable
            } else if read.sample.minimized == Some(true) || read.sample.host_hidden == Some(true) {
                VisibilityReason::ShowBlocked
            } else if read.sample.visibility.visible == Some(false)
                && read.sample.visibility.suppression_owned != Some(true)
            {
                VisibilityReason::Unsupported
            } else {
                VisibilityReason::Empty
            }
        }
        ScopeAuthority::Untouched => VisibilityReason::Unsupported,
        ScopeAuthority::Hold(HoldReason::Unreadable | HoldReason::IncompleteInventory) => {
            VisibilityReason::Unreadable
        }
        ScopeAuthority::Hold(HoldReason::Minimized) => VisibilityReason::ShowBlocked,
        ScopeAuthority::Hold(_) => VisibilityReason::ScopeHeld,
    }
}

pub(super) fn frame_setter_for(outcome: Result<bool, ()>) -> FrameSetter {
    match outcome {
        Ok(true) => FrameSetter::Accepted,
        Ok(false) => FrameSetter::Refused,
        Err(()) => FrameSetter::Threw,
    }
}

/// Terminal show proof for one visibility sample: the identity/lifetime
/// matched, the window is visible, and no native fact blocks it (minimized
/// or host-hidden). Anything else is a hold, never a show verdict.
pub(super) fn show_sample_proven(sample: &VisibilitySample) -> bool {
    sample.lifetime_matched == Some(true)
        && sample.visibility.visible == Some(true)
        && sample.minimized == Some(false)
        && sample.host_hidden == Some(false)
}

pub(super) fn hide_sample_proven(sample: &VisibilitySample) -> bool {
    sample.lifetime_matched == Some(true)
        && sample.visibility.visible == Some(false)
        && sample.visibility.suppression_owned == Some(true)
        && sample.minimized == Some(false)
        && sample.host_hidden == Some(false)
}

/// True when the read carries an unconfirmed committed hide that has not
/// yet been proven hidden by this exact read (`visible == Some(false)`
/// under an exact lifetime match). A late landing post could still hide a
/// window that reads visible now, so no arrival may settle, reveal, or
/// switch over it while this holds. Unmarked reads are never affected.
pub(super) fn uncertain_hide_unproven_hidden(read: &VisibilityRead) -> bool {
    read.hide_uncertain
        && !(read.sample.visibility.visible == Some(false)
            && read.sample.lifetime_matched == Some(true))
}

/// Exact-fresh-read form of [`uncertain_hide_unproven_hidden`] for one
/// entering token: the shared hung-hide guard every combined view spend
/// (standalone, migration target/refill, follow) checks before arming.
/// The cheap durable mark decides first, so an unmarked token never pays
/// for a fresh read; a marked token holds unless an exact read proves it
/// hidden, and an unreadable window proves nothing, so the hold stands.
pub(super) fn token_uncertain_hide_unproven_hidden(
    ops: &mut dyn NativeOps,
    fresh: &FreshHost,
    token: &str,
    obs: u64,
) -> bool {
    if !ops.hide_uncertain(token) {
        return false;
    }
    read_visibility(ops, fresh, token, obs).is_none_or(|read| uncertain_hide_unproven_hidden(&read))
}

pub(super) fn visibility_call_pending(attempt: &VisibilityAttempt) -> bool {
    attempt.post.is_none()
        && matches!(
            attempt.disposition,
            VisibilityDisposition::Called {
                setter: FrameSetter::Accepted,
                ..
            }
        )
}

pub(super) fn focus_reason_from_visibility(
    disposition: VisibilityDisposition,
) -> FocusNoCallReason {
    match disposition {
        VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            ..
        } => FocusNoCallReason::ShowBlocked,
        VisibilityDisposition::Called {
            setter: FrameSetter::Refused,
            ..
        }
        | VisibilityDisposition::Called {
            setter: FrameSetter::Threw,
            ..
        } => FocusNoCallReason::NativeRefused,
        VisibilityDisposition::NotCalled { reason } => match reason {
            VisibilityReason::Unreadable => FocusNoCallReason::Unreadable,
            VisibilityReason::ScopeHeld => FocusNoCallReason::ScopeHeld,
            VisibilityReason::Unsupported => FocusNoCallReason::Unsupported,
            VisibilityReason::Fullscreen => FocusNoCallReason::Fullscreen,
            VisibilityReason::Game => FocusNoCallReason::Game,
            VisibilityReason::IdentityStale => FocusNoCallReason::IdentityStale,
            _ => FocusNoCallReason::ShowBlocked,
        },
    }
}

/// True when a combined single-shot view switch in this reply owns the
/// visibility of one row's output. That switch hides departing members and
/// reveals entering ones natively, so the per-window lane must never
/// actuate a duplicate setter for those rows. Ownership gates the setter
/// only: an already-proven sample still emits its read-only receipt, which
/// is what lets the retained core view settle. A transfer that yields to
/// the per-window lane (frozen selection arrival, or a floating
/// `Untouched` target with a shown desire) runs no switch here, so it never
/// owns visibility; deferred migration refills dispatch no switch here
/// either.
pub(super) fn combined_switch_owns_visibility(reply: &WorldReplyV4, row: &WindowDesire) -> bool {
    let migration_ops: HashSet<&str> = reply
        .transfers
        .iter()
        .filter(|transfer| matches!(transfer.kind, TransferKind::Migration))
        .map(|transfer| transfer.operation_id.as_str())
        .collect();
    reply.transfers.iter().any(|transfer| {
        matches!(transfer.kind, TransferKind::View)
            && transfer.target_output == row.output
            && !transfer
                .parent
                .as_deref()
                .is_some_and(|parent| migration_ops.contains(parent))
            && !view_transfer_yields_to_per_window_lane(reply, transfer)
    })
}

/// One pass's frozen-arrival scan: all members ready, or the first blocked
/// member with the bounded reason its truthful visibility row carries.
pub(super) struct ArrivalScan {
    pub(super) ready: bool,
    pub(super) blocked: Option<FocusNoCallReason>,
    pub(super) brackets: Vec<ArrivalBracket>,
}

pub(super) fn scan_arrival(
    members: &[AfterShownMember],
    attempts: &BTreeMap<String, VisibilityAttempt>,
    ops: &mut dyn NativeOps,
    fresh: &FreshHost,
    obs: u64,
) -> ArrivalScan {
    let mut all_ready = true;
    let mut blocked = None;
    let mut brackets = Vec::with_capacity(members.len());
    for member in members {
        let before = read_visibility(ops, fresh, &member.win.0, obs);
        let homing = ops.read_homing(&member.win.0);
        let affinity = ops.read_output_affinity(&member.win.0);
        let frame = ops.read_frame(&member.win.0);
        let after = read_visibility(ops, fresh, &member.win.0, obs);
        let ready_state = before.is_some_and(|read| {
            read.sample.lifetime_matched == Some(true)
                && read.sample.visibility.visible == Some(true)
                && read.sample.minimized == Some(false)
                && read.sample.host_hidden == Some(false)
                && !uncertain_hide_unproven_hidden(&read)
        }) && after.is_some_and(|read| {
            read.sample.lifetime_matched == Some(true)
                && read.sample.visibility.visible == Some(true)
                && read.sample.minimized == Some(false)
                && read.sample.host_hidden == Some(false)
                && !uncertain_hide_unproven_hidden(&read)
        }) && homing
            .as_ref()
            .is_some_and(|(out, ws)| out == &member.out.0 && ws == &member.ws)
            && affinity.as_deref() == Some(member.out.0.as_str())
            // A readable live frame is necessary; its value is never
            // compared to a requested frame (the bracket below rides
            // the observed live frame).
            && frame.is_some();
        if !ready_state {
            all_ready = false;
        }
        if blocked.is_none()
            && let Some(attempt) = attempts.get(&member.win.0)
            && attempt.target
        {
            match attempt.disposition {
                VisibilityDisposition::Called {
                    setter: FrameSetter::Accepted,
                    ..
                } => {}
                // A satisfied target is a truthful no-call success, not a
                // blocker: the member is already shown.
                VisibilityDisposition::NotCalled {
                    reason: VisibilityReason::Empty,
                } => {}
                _ => blocked = Some(focus_reason_from_visibility(attempt.disposition)),
            }
        }
        let unknown = VisibilitySample {
            obs,
            lifetime_matched: Some(false),
            visibility: VisibilityFact {
                visible: None,
                suppression_owned: None,
            },
            minimized: None,
            host_hidden: None,
        };
        // The output arm carries only the observed live affinity of the
        // member; an unreadable affinity yields no bracket at all (a null
        // output could never prove readiness, so it is not reported as if
        // it were observed evidence).
        if let Some(out) = affinity.as_deref() {
            brackets.push(ArrivalBracket {
                window: member.win.clone(),
                obs,
                before: before.map_or(unknown, |read| read.sample),
                location: ArrivalLocation::Output {
                    out: Some(OutputId(out.to_owned())),
                },
                frame,
                after: after.map_or(unknown, |read| read.sample),
            });
        }
    }
    ArrivalScan {
        ready: all_ready,
        blocked,
        brackets,
    }
}

/// Truthful show half of the visibility lane. Every desired shown row is
/// decided exactly once per `(window, target, revision)` tuple: an
/// unchanged tuple redelivers its original row without a setter, and a
/// and a satisfied target is a real not-called row. A non-Controlled target,
/// or an unreadable one with no committed hide claim of ours, emits no row (a
/// transient hold is never latchable), and only a Controlled, unsatisfied,
/// identity-clean target reaches one nonactivating reveal. An accepted reveal
/// whose readback does not prove stays pending and emits no row until a later
/// proving read. Setter booleans never prove: the post re-read is the row's
/// fact. A target whose committed hide is still unconfirmed likewise holds
/// with no row (tuple unspent) until an exact read proves it hidden, so a
/// late landing hide cannot strand a satisfied-looking show.
#[allow(clippy::too_many_arguments)]
pub(super) fn stage_visibility_shows(
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    gate: &mut DiffGate,
    entry_obs: u64,
    attempts: &mut BTreeMap<String, VisibilityAttempt>,
    records: &mut BTreeMap<String, VisibilityAttempt>,
    revealed: &mut HashSet<String>,
    stats: &mut ApplyStats,
) {
    let obs = gate.current_obs;
    // Decision pass first: every row decides exactly as the serial lane
    // did, but actual reveals collect here and run as ONE phase batch
    // after the loop (one freshness fence for the whole phase instead
    // of one per window). Non-candidate rows emit inline, in order.
    struct ShowCandidate {
        token: String,
        window: tiler_core::directional::WindowId,
        revision: u64,
        read: VisibilityRead,
    }
    let mut candidates: Vec<ShowCandidate> = Vec::new();
    for row in &reply.windows {
        let Some(target) = row.visibility else {
            continue;
        };
        if !target.shown {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        // A combined single-shot switch realizes this member's visibility
        // itself. Ownership gates the setter only: already-proven samples
        // still emit their read-only receipts so the core can settle.
        let switch_owned = combined_switch_owns_visibility(reply, row);
        let token = row.lifetime.0.as_str();
        if let Some(existing) = records.get(token) {
            // A reported row is a verdict for this tuple, called or not:
            // redeliver it without a new native decision. Only a new
            // target or authorization revision may re-decide.
            if existing.target == target.shown && existing.revision == target.revision {
                // An accepted reveal whose immediate readback did not prove
                // is still in flight: re-read (never the setter) and only a
                // proving sample may emit the row. Anything else holds with
                // no row so a later pass can still settle it.
                if visibility_call_pending(existing) {
                    let Some(read) = read_visibility(ops, fresh, token, obs) else {
                        stats.held += 1;
                        continue;
                    };
                    if !show_sample_proven(&read.sample) {
                        stats.held += 1;
                        continue;
                    }
                    let mut settled = existing.clone();
                    settled.post = Some(read.sample);
                    revealed.insert(token.to_owned());
                    records.insert(token.to_owned(), settled.clone());
                    attempts.insert(token.to_owned(), settled);
                    continue;
                }
                attempts.insert(token.to_owned(), existing.clone());
                continue;
            }
        }
        let Some(read) = read_visibility(ops, fresh, token, obs) else {
            // Unreadable is transient: emit no row so the core's first-match
            // latch cannot permanently fail a later readable pass.
            stats.held += 1;
            continue;
        };
        if uncertain_hide_unproven_hidden(&read) {
            // The committed hide may still land over this apparently shown
            // window. Hold with no row and the tuple unspent (never a
            // satisfied receipt, never a reveal) until an exact read proves
            // the window hidden; unmarked targets are unaffected.
            stats.held += 1;
            continue;
        }
        let satisfied = show_sample_proven(&read.sample);
        // Unreadable host facts hold, except under the project's own hide
        // claim: that claim names the window as one we suppressed, which is
        // exactly what a reveal undoes. The post re-read stays the row's
        // fact, so an unproven show still emits no row.
        let suppressed_unreadable = read.sample.visibility.visible.is_none() && read.hidden_claim;
        let (disposition, called) = if row.visibility_authority != ScopeAuthority::Controlled
            || (read.sample.visibility.visible.is_none() && !suppressed_unreadable)
        {
            // Held/excluded authority is transient: emit no row at all (the
            // core's first-match latch must not pin this pass's hold).
            stats.held += 1;
            continue;
        } else if satisfied {
            (
                VisibilityDisposition::NotCalled {
                    reason: VisibilityReason::Empty,
                },
                false,
            )
        } else if read.sample.lifetime_matched != Some(true) {
            (
                VisibilityDisposition::NotCalled {
                    reason: VisibilityReason::IdentityStale,
                },
                false,
            )
        } else if read.sample.visibility.visible == Some(false) || suppressed_unreadable {
            if read.sample.visibility.suppression_owned == Some(false) {
                (
                    VisibilityDisposition::NotCalled {
                        reason: VisibilityReason::Unsupported,
                    },
                    false,
                )
            } else {
                if switch_owned {
                    // The combined switch reveals this arrival
                    // synchronously; never duplicate its setter. Hold with
                    // no row so a later proving sample can settle it.
                    stats.held += 1;
                    continue;
                }
                candidates.push(ShowCandidate {
                    token: token.to_owned(),
                    window: row.lifetime.clone(),
                    revision: target.revision,
                    read,
                });
                continue;
            }
        } else {
            (
                VisibilityDisposition::NotCalled {
                    reason: visibility_reason(row.visibility_authority, &read),
                },
                false,
            )
        };
        let accepted = matches!(
            disposition,
            VisibilityDisposition::Called {
                setter: FrameSetter::Accepted,
                ..
            }
        );
        let post = if called {
            read_visibility(ops, fresh, token, gate.current_obs)
        } else {
            Some(read)
        };
        if accepted
            && post
                .as_ref()
                .is_none_or(|read| !show_sample_proven(&read.sample))
        {
            // Async reveal: the accepted setter has not proven yet. Store
            // the Called record with no post and emit no attempt (hold) so
            // the next pass re-reads without re-actuating; never latch a
            // premature visible:false for an accepted reveal.
            let attempt = VisibilityAttempt {
                window: row.lifetime.clone(),
                target: true,
                revision: target.revision,
                path: LastWritePath::Staged,
                disposition,
                pre: Some(read.sample),
                post: None,
            };
            records.insert(token.to_owned(), attempt);
            stats.held += 1;
            continue;
        }
        if accepted {
            revealed.insert(token.to_owned());
        }
        let attempt = VisibilityAttempt {
            window: row.lifetime.clone(),
            target: true,
            revision: target.revision,
            path: LastWritePath::Staged,
            disposition,
            pre: Some(read.sample),
            post: post.map(|read| read.sample),
        };
        if matches!(attempt.disposition, VisibilityDisposition::Called { .. }) {
            stats.held += usize::from(post.is_none());
        }
        records.insert(token.to_owned(), attempt.clone());
        attempts.insert(token.to_owned(), attempt);
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    // One freshness fence, then ONE reveal phase call for every
    // candidate in decision order; per-candidate post-reads and
    // records settle exactly like the serial tail above.
    if !candidates.is_empty() && !stats.stopped_mid_apply {
        if ensure_fresh(reply, gate, entry_obs, ops) {
            let tokens: Vec<&str> = candidates.iter().map(|c| c.token.as_str()).collect();
            let outcomes = ops.reveal_windows_batch(&tokens);
            for (candidate, outcome) in candidates.into_iter().zip(outcomes) {
                if gate.current_obs != entry_obs {
                    stats.stopped_mid_apply = true;
                    break;
                }
                // Interrupted: no post ran, so latch no record/attempt.
                let outcome = match outcome {
                    Err(BatchVisibilityError::Interrupted) => {
                        stats.stopped_mid_apply = true;
                        continue;
                    }
                    Err(BatchVisibilityError::Failed) => Err(()),
                    Ok(v) => Ok(v),
                };
                if outcome == Ok(true) {
                    stats.staged_reveals += 1;
                }
                let disposition = VisibilityDisposition::Called {
                    setter: frame_setter_for(outcome),
                    reason: VisibilityReason::Empty,
                };
                let accepted = matches!(
                    disposition,
                    VisibilityDisposition::Called {
                        setter: FrameSetter::Accepted,
                        ..
                    }
                );
                let post = read_visibility(ops, fresh, &candidate.token, gate.current_obs);
                if accepted
                    && post
                        .as_ref()
                        .is_none_or(|read| !show_sample_proven(&read.sample))
                {
                    let attempt = VisibilityAttempt {
                        window: candidate.window,
                        target: true,
                        revision: candidate.revision,
                        path: LastWritePath::Staged,
                        disposition,
                        pre: Some(candidate.read.sample),
                        post: None,
                    };
                    records.insert(candidate.token.clone(), attempt);
                    stats.held += 1;
                    continue;
                }
                if accepted {
                    revealed.insert(candidate.token.clone());
                }
                let attempt = VisibilityAttempt {
                    window: candidate.window,
                    target: true,
                    revision: candidate.revision,
                    path: LastWritePath::Staged,
                    disposition,
                    pre: Some(candidate.read.sample),
                    post: post.map(|read| read.sample),
                };
                if matches!(attempt.disposition, VisibilityDisposition::Called { .. }) {
                    stats.held += usize::from(attempt.post.is_none());
                }
                records.insert(candidate.token.clone(), attempt.clone());
                attempts.insert(candidate.token, attempt);
            }
        } else {
            stats.stopped_mid_apply = true;
        }
    }
}

/// Truthful hide half of the visibility lane, run after the focus lane.
/// Departing targets hide only under a proven live foreground (or the
/// target's explicit fallback authority); a non-Controlled or unreadable
/// target emits no row and is never actuated, so a transient hold never
/// latches. The same at-most-once tuple rule applies: a reported row,
/// called or not-called, is terminal for its `(window, target, revision)`
/// and is redelivered without re-deciding, while a pending decision emits
/// no row and may still re-decide on a later pass.
#[allow(clippy::too_many_arguments)]
pub(super) fn stage_visibility_hides(
    reply: &WorldReplyV4,
    fresh: &FreshHost,
    ops: &mut dyn NativeOps,
    gate: &mut DiffGate,
    entry_obs: u64,
    attempts: &mut BTreeMap<String, VisibilityAttempt>,
    records: &mut BTreeMap<String, VisibilityAttempt>,
    focus_records: &BTreeMap<String, FocusFeedback>,
    stats: &mut ApplyStats,
) {
    let obs = gate.current_obs;
    // Decision pass first (focus/fallback gates included, exactly as
    // the serial lane decided them); actual hides collect here and run
    // as ONE phase batch after the loop under one freshness fence.
    // Non-candidate rows emit inline, in order.
    struct HideCandidate {
        token: String,
        window: tiler_core::directional::WindowId,
        revision: u64,
        read: VisibilityRead,
        path: LastWritePath,
        release_foreground: bool,
        fallback: bool,
    }
    let mut candidates: Vec<HideCandidate> = Vec::new();
    for row in &reply.windows {
        let Some(target) = row.visibility else {
            continue;
        };
        if target.shown {
            continue;
        }
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
        // The combined single-shot switch hides departing members itself.
        // Ownership gates the setter only: a sample the switch already
        // proved still emits its read-only hide receipt so the retained
        // core view can settle.
        let switch_owned = combined_switch_owns_visibility(reply, row);
        let token = row.lifetime.0.as_str();
        if let Some(existing) = records.get(token) {
            // A reported row is a verdict for this tuple, called or not:
            // redeliver it without a new native decision. Pending decisions
            // emit no row above and may still re-decide on a later pass.
            if existing.target == target.shown && existing.revision == target.revision {
                if visibility_call_pending(existing) {
                    let Some(read) = read_visibility(ops, fresh, token, obs) else {
                        stats.held += 1;
                        continue;
                    };
                    if !hide_sample_proven(&read.sample) {
                        stats.held += 1;
                        continue;
                    }
                    let mut settled = existing.clone();
                    settled.post = Some(read.sample);
                    records.insert(token.to_owned(), settled.clone());
                    attempts.insert(token.to_owned(), settled);
                    stats.departures_hidden_mono_ms = Some(super::super::trace::log_mono_ms());
                    continue;
                }
                attempts.insert(token.to_owned(), existing.clone());
                continue;
            }
        }
        let Some(read) = read_visibility(ops, fresh, token, obs) else {
            // Unreadable is transient: emit no row so the core's first-match
            // latch cannot permanently fail a later readable pass.
            stats.held += 1;
            continue;
        };
        if row.visibility_authority != ScopeAuthority::Controlled
            || read.sample.visibility.visible.is_none()
        {
            // Held/excluded authority is transient: emit no row at all (the
            // core's first-match latch must not pin this pass's hold).
            stats.held += 1;
            continue;
        }
        if read.sticky {
            // Sticky windows are visible on every workspace; a hide would
            // contradict the adapter's own combined-switch departure rule.
            // Report the truthful no-call instead of actuating.
            let attempt = VisibilityAttempt {
                window: row.lifetime.clone(),
                target: false,
                revision: target.revision,
                path: LastWritePath::Staged,
                disposition: VisibilityDisposition::NotCalled {
                    reason: VisibilityReason::Empty,
                },
                pre: Some(read.sample),
                post: Some(read.sample),
            };
            records.insert(token.to_owned(), attempt.clone());
            attempts.insert(token.to_owned(), attempt);
            continue;
        }
        let hidden = hide_sample_proven(&read.sample);
        let mut path = LastWritePath::Staged;
        let mut release_foreground = false;
        let disposition = if hidden {
            VisibilityDisposition::NotCalled {
                reason: VisibilityReason::Empty,
            }
        } else if read.sample.lifetime_matched != Some(true) {
            VisibilityDisposition::NotCalled {
                reason: VisibilityReason::IdentityStale,
            }
        } else if read.sample.visibility.visible == Some(false) {
            VisibilityDisposition::NotCalled {
                reason: visibility_reason(row.visibility_authority, &read),
            }
        } else if read.sample.minimized == Some(true) || read.sample.host_hidden == Some(true) {
            VisibilityDisposition::NotCalled {
                reason: VisibilityReason::ShowBlocked,
            }
        } else {
            // The target is still visible: only a proven live foreground
            // authorizes hiding, or the target's own fallback authority
            // when the retained focus request cannot prove. Only a focus
            // request that froze an arrival (`after_shown`) and was issued
            // for this target revision gates the hide; an unrelated or
            // later request never blocks a departure.
            let request = reply.focus_request.as_ref().filter(|request| {
                request.after_shown.is_some() && request.issued_revision <= target.revision
            });
            let decision = match request {
                None => Some(true),
                Some(request) => focus_records
                    .get(&request.id)
                    .filter(|record| {
                        record.target == request.target.feedback_target()
                            && record.revision == request.issued_revision
                    })
                    .and_then(|record| match record.disposition {
                        FocusDisposition::Called {
                            setter: FrameSetter::Accepted,
                            ..
                        } => {
                            if request
                                .target
                                .window_id()
                                .is_some_and(|window| ops.is_foreground(&window.0))
                            {
                                Some(true)
                            } else if record.foreground_proven {
                                // Proven at dispatch but the live foreground
                                // is elsewhere now: a real not-called hold.
                                Some(false)
                            } else {
                                // Accepted but not landed yet (async focus):
                                // pending, never a NotCalled latch.
                                None
                            }
                        }
                        FocusDisposition::NotCalled {
                            reason: FocusNoCallReason::NoReason,
                        } if record.foreground_proven => Some(
                            request
                                .target
                                .window_id()
                                .is_some_and(|window| ops.is_foreground(&window.0)),
                        ),
                        // NotCalled, refused, or threw: the focus verdict is
                        // terminal for this tuple.
                        _ => Some(false),
                    }),
            };
            match decision {
                None => {
                    // The focus decision is still pending: hold without a
                    // row so a later pass can hide under real proof.
                    stats.held += 1;
                    continue;
                }
                Some(true) => {
                    release_foreground = reply.focus_request.is_none();
                    VisibilityDisposition::Called {
                        setter: FrameSetter::Accepted,
                        reason: VisibilityReason::Empty,
                    }
                }
                Some(false) if target.fallback => {
                    path = LastWritePath::Fallback;
                    VisibilityDisposition::Called {
                        setter: FrameSetter::Accepted,
                        reason: VisibilityReason::Empty,
                    }
                }
                Some(false) => VisibilityDisposition::NotCalled {
                    reason: VisibilityReason::FocusUnproven,
                },
            }
        };
        let called = matches!(disposition, VisibilityDisposition::Called { .. });
        if called && switch_owned {
            // The combined switch hides this departure synchronously; never
            // duplicate its setter. Hold with no row: only a later proven
            // sample (or the read-only receipt above) may settle.
            stats.held += 1;
            continue;
        }
        if called {
            // Fallback authority re-proved here, in the decision pass:
            // a vetoed fallback holds with no row, tuple unspent.
            if path == LastWritePath::Fallback && !ops.fallback_hide_allowed(token) {
                stats.held += 1;
                continue;
            }
            candidates.push(HideCandidate {
                token: token.to_owned(),
                window: row.lifetime.clone(),
                revision: target.revision,
                read,
                path,
                release_foreground,
                fallback: path == LastWritePath::Fallback,
            });
            continue;
        }
        // Only the not-called case reaches here: every called case
        // continued into the batch candidates above.
        let attempt = VisibilityAttempt {
            window: row.lifetime.clone(),
            target: false,
            revision: target.revision,
            path,
            disposition,
            pre: Some(read.sample),
            post: Some(read.sample),
        };
        records.insert(token.to_owned(), attempt.clone());
        attempts.insert(token.to_owned(), attempt);
        if gate.current_obs != entry_obs {
            stats.stopped_mid_apply = true;
            break;
        }
    }
    // One freshness fence, then ONE hide phase call for every
    // candidate in decision order (the implementor samples the entry
    // foreground once and posts the release item last inside the
    // same phase); per-candidate post-reads and records settle exactly
    // like the serial tail above.
    if !candidates.is_empty() && !stats.stopped_mid_apply {
        if ensure_fresh(reply, gate, entry_obs, ops) {
            let items: Vec<HideBatchItem> = candidates
                .iter()
                .map(|c| HideBatchItem {
                    token: c.token.clone(),
                    release_foreground: c.release_foreground,
                    fallback: c.fallback,
                })
                .collect();
            let outcomes = ops.hide_windows_batch(&items);
            for (candidate, outcome) in candidates.into_iter().zip(outcomes) {
                if gate.current_obs != entry_obs {
                    stats.stopped_mid_apply = true;
                    break;
                }
                // Interrupted: no post ran, so latch no record/attempt.
                let outcome = match outcome {
                    Err(BatchVisibilityError::Interrupted) => {
                        stats.stopped_mid_apply = true;
                        continue;
                    }
                    Err(BatchVisibilityError::Failed) => Err(()),
                    Ok(v) => Ok(v),
                };
                if outcome == Ok(true) {
                    stats.staged_hides += 1;
                }
                let disposition = VisibilityDisposition::Called {
                    setter: frame_setter_for(outcome),
                    reason: VisibilityReason::Empty,
                };
                let post = read_visibility(ops, fresh, &candidate.token, gate.current_obs);
                let accepted = matches!(
                    disposition,
                    VisibilityDisposition::Called {
                        setter: FrameSetter::Accepted,
                        ..
                    }
                );
                let pending = accepted
                    && post
                        .as_ref()
                        .is_none_or(|read| !hide_sample_proven(&read.sample));
                let attempt = VisibilityAttempt {
                    window: candidate.window,
                    target: false,
                    revision: candidate.revision,
                    path: candidate.path,
                    disposition,
                    pre: Some(candidate.read.sample),
                    post: post.filter(|_| !pending).map(|read| read.sample),
                };
                if pending {
                    records.insert(candidate.token.clone(), attempt);
                    stats.held += 1;
                    continue;
                }
                if accepted {
                    stats.departures_hidden_mono_ms = Some(super::super::trace::log_mono_ms());
                }
                records.insert(candidate.token.clone(), attempt.clone());
                attempts.insert(candidate.token, attempt);
            }
        } else {
            stats.stopped_mid_apply = true;
        }
    }
}
