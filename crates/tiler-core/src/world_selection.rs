//! Selection visibility/readiness prerequisite plus terminal switch
//! settlement.
//!
//! Two narrow routes through planned view retention: a non-host-owned
//! engine with handshake `windowSuppression` support, where an explicit
//! `Select*` changes the view and resolves an eligible
//! focus target (focus-bearing: selected-home shows and departing-home hides
//! under the issuing revision plus one `awaitShown` focus grant), and a
//! focusless selection (no required focus: empty, minimized-only, or
//! native-owned without a focus candidate), which freezes the same
//! visibility scope with no focus effect. Window sends with `follow=true`
//! bind the same common frozen selection binding on the destination (same
//! frozen binding as an ordinary explicit selection, so one completion rule
//! covers every follow): `Window` membership settles independently with no
//! `{op}-follow` child, and the follow focus effect carries the arrival
//! grant until the destination is shown. Every other route (ordinary focus,
//! admission, hover, stay sends, ineligible follow movers) keeps
//! `awaitShown=false` with no visibility targets, exactly as before.
//!
//! This lane freezes every command-granted visibility target across all
//! affected outputs at publish, latches the first target-and-revision
//! correlated [`LastWrite`](crate::world_report::LastWrite) per frozen
//! member plus (focus-bearing only) the first exact-tuple correlated focus
//! feedback, and emits one terminal
//! [`SwitchEvent`](crate::world_report::SwitchEvent) on the existing parent
//! view operation when every frozen member has a verdict. Focusless bindings
//! report `focus:unproven` and complete once visibility obligations are
//! satisfied (zero members complete at the issuing reply); focus-bearing
//! bindings additionally require full frozen arrival readiness for a proven
//! focus. Completion releases the finite feedback binding and retires the
//! actual retained view parent flight (selection needs no logical attempt or
//! echo beyond the host-owned native readback gate); scopes and per-window
//! targets survive. Later admissions never join an old frozen arrival set;
//! they register their own revision at the next selection.
//!
//! Visibility authorization is per live lifetime (`shown`, issuing revision,
//! never fallback), stable across observation-only replies, disagreeing facts
//! and holds; only a new selection intent (or a genuinely new member under
//! one) grants a new revision. The frozen arrival snapshot is fixed at
//! publish from the final post-layout desire frames and never updated by
//! later layout changes or admissions. Feedback binds by the full opaque
//! `(id, target, issuing revision)` tuple with the first row latched: raw
//! evidence is preserved, later rows never upgrade the original attempt, and
//! the foreground verdict stays distinct from arrival readiness. No retries,
//! timers, fallback authority, or acceptance-memory rollback follow from
//! this lane.

mod command;
mod feedback;
mod freeze;
mod level_gate;
mod terminal;
mod types;
mod view;

pub(crate) use types::{
    PendingSelection, PendingViewTarget, RetainedSelection, SelectionScope, SelectionTarget,
};

#[cfg(test)]
pub(crate) use types::{
    FrozenArrivalMember, SelectionViewTarget, SwitchMember, SwitchMemberVerdict, ViewTargetVerdict,
};
