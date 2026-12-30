use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::world_attempts::PropertyAttempt;
use crate::world_report::{
    AfterShown, AfterShownMember, AfterShownScope, DetachedDestination, FocusFeedback,
    HeldScreenRow, OneShotEffect, ScreenReport, ViewRef,
};

/// Minimal carrier between the real selection command and publish only:
/// the dispatching command, the resolved focus target (if any) and its
/// selected home, the newly selected and departing homes per affected
/// output, and the issuing world revision and observation watermark.
/// `focus` is `None` for focusless selections (no required focus: empty,
/// minimized-only, ineligible focus, or native-owned without a focus
/// candidate); the target selected home is still carried in `focus_home`
/// for scope freezing and binding identity. `command_seq` is `None` for
/// commandless policy selections, which carry their existing `op-dpv-*`
/// parent in `parent_op` instead of inventing a sequence. Dropped
/// unadopted on envelope failure; restored away on command refusal via
/// the pre-command image.
#[derive(Debug, Clone)]
pub(crate) struct PendingSelection {
    pub command_seq: Option<u64>,
    pub parent_op: String,
    pub focus: Option<WindowId>,
    pub focus_home: DomainKey,
    pub selected: Vec<DomainKey>,
    pub departing: Vec<DomainKey>,
    pub affected_outputs: Vec<OutputId>,
    pub rev: u64,
    pub obs: u64,
    /// Follow sends move the focus target to the retained destination, so
    /// the focus fallback freezes the retained target instead of the
    /// target's actual staged home at grant (ordinary sticky selections
    /// keep the actual home).
    pub follow_mover: bool,
    /// Level-triggered pick lane only (never wire): freeze scopes
    /// readiness to the target's modal family.
    pub scoped_pick: bool,
    /// Per-output frozen native view obligations computed atomically before
    /// the command: each output that admitted an eligible view flight, its
    /// logical home, and the exact detached destination the adapter was
    /// granted (ordinary Desktop obligations stay `None`). Empty for
    /// capability-false and native-free carriers, which keep their existing
    /// per-selected-home obligations.
    pub view_plan: BTreeMap<OutputId, PendingViewTarget>,
}

/// One output's frozen view obligation before grant: the selected logical
/// home plus the exact detached destination, when the plan named one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingViewTarget {
    pub home: DomainKey,
    pub detached_destination: Option<DetachedDestination>,
    /// Grant-time typed physical preimage for this output (`None` for legacy
    /// carriers). A detached refusal proves only when the attempt's
    /// `pre == post` equals this exact frozen ref.
    pub preimage: Option<ViewRef>,
}

impl PendingSelection {
    #[must_use]
    pub(crate) fn uses_workspace(&self, workspace: &str) -> bool {
        self.focus_home.workspace.0 == workspace
            || self.selected.iter().any(|k| k.workspace.0 == workspace)
            || self.departing.iter().any(|k| k.workspace.0 == workspace)
    }
}

/// One retained per-window selection visibility authorization: the logical
/// home at grant, the desired shown state, and the issuing selection world
/// revision. Stable across observations, holds, and disagreeing facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectionTarget {
    pub home: DomainKey,
    pub shown: bool,
    pub rev: u64,
}

impl SelectionTarget {
    #[must_use]
    pub(crate) fn uses_workspace(&self, workspace: &str) -> bool {
        self.home.workspace.0 == workspace
    }
}

/// One frozen switch member: every command-granted visibility target
/// across all affected outputs, frozen at publish from the retained
/// per-window map. Separate from [`FrozenArrivalMember`] (the focus-output
/// controlled shown set driving arrival readiness only): hides and
/// non-focus-output targets settle the switch through canonical visibility
/// attempt verdicts without proving arrival. Late admissions never join: only the
/// granting report's targets freeze, later revisions register against the
/// surviving scopes instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SwitchMember {
    pub window: WindowId,
    pub home: DomainKey,
    pub shown: bool,
    pub rev: u64,
}
/// One frozen arrival member: a controlled desired-shown window on the
/// focus effect output with its retained logical home and final published
/// desire frame, carried for the `afterShown` wire projection only;
/// arrival readiness requires a readable live frame but never compares
/// its value to this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrozenArrivalMember {
    pub window: WindowId,
    pub home: DomainKey,
    pub frame: Option<Rect>,
}

/// One retained active selection scope for one output: the selected and
/// departing homes registered by the latest focus-bearing selection on
/// that output, plus the issuing world revision. Scopes outlive the
/// finite arrival grant: a closed frozen member drops the grant, never
/// the surviving output policy, so later in-scope admissions still
/// register their own revision. Cleared only by a superseding view
/// selection, the central view reconcile, or true output loss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectionScope {
    pub selected: Vec<DomainKey>,
    pub departing: Vec<DomainKey>,
    pub rev: u64,
}

impl SelectionScope {
    #[must_use]
    pub(crate) fn uses_workspace(&self, workspace: &str) -> bool {
        self.selected.iter().any(|k| k.workspace.0 == workspace)
            || self.departing.iter().any(|k| k.workspace.0 == workspace)
    }
}

/// One latched per-member switch verdict: either a correlated canonical
/// visibility attempt confirmed the granted state at receipt, or a newer
/// complete, unbarred observation proved the member still readably at its
/// frozen home with the granted polarity. A correlated `Failed` verdict is
/// terminal and later observed convergence never upgrades it; the first
/// verdict latches once and later reports never re-evaluate the historical
/// post bound against a newer watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwitchMemberVerdict {
    Confirmed,
    Failed,
}

/// One frozen native view obligation per output: the selected logical home,
/// the exact detached destination the adapter was granted (if any), and the
/// latched per-output verdict. Ordinary Desktop obligations carry no
/// detached destination and keep the existing native selector readback
/// proof; a detached obligation proves only through the exact fresh current
/// or the accepted correlated post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectionViewTarget {
    pub home: DomainKey,
    pub detached_destination: Option<DetachedDestination>,
    /// Grant-time typed physical preimage, carried from the pending plan.
    pub preimage: Option<ViewRef>,
    pub verdict: ViewTargetVerdict,
    /// Stamped at freeze only for an already-shown static follow
    /// destination (follow mover onto a primary-only static output):
    /// no native view flight exists for it, so its verdict may settle
    /// on the fresh static proof instead of an echo/attempt. Ordinary
    /// and mutable-output obligations never carry this stamp.
    pub static_follow: bool,
    /// The physical view a mutable-output follow is waiting to replace.
    /// Idle adoption stays suppressed while this obligation is pending,
    /// so every non-arrival drop of the flight must retire it too.
    pub follow_departing_view: Option<ViewRef>,
}

impl SelectionViewTarget {
    #[must_use]
    pub(crate) fn pending(
        home: DomainKey,
        detached_destination: Option<DetachedDestination>,
    ) -> Self {
        Self::pending_with_preimage(home, detached_destination, None)
    }

    #[must_use]
    pub(crate) fn pending_with_preimage(
        home: DomainKey,
        detached_destination: Option<DetachedDestination>,
        preimage: Option<ViewRef>,
    ) -> Self {
        Self {
            home,
            detached_destination,
            preimage,
            verdict: ViewTargetVerdict::Pending,
            static_follow: false,
            follow_departing_view: None,
        }
    }

    #[must_use]
    pub(crate) fn is_pending(&self) -> bool {
        self.verdict == ViewTargetVerdict::Pending
    }
}

/// Latched per-output view verdict. `Pending` holds the whole binding;
/// `Settled` retires this output's obligation; `Refused` carries the exact
/// readable typed preimage that proved the refusal and never retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ViewTargetVerdict {
    Pending,
    Settled,
    Refused(ViewRef),
}

/// Retained selection binding: the focus carrier (`None`
/// for focusless selections, which mint no focus effect), sharing the
/// winning global request's frozen tuple where feedback correlates; the parent view
/// operation identity (`op-<cmdseq>`, for the follow-on switch dependency;
/// recorded from the dispatching command, never a new wire id), the focus
/// selected home, the issuing revision and observation, the frozen arrival
/// snapshot, the frozen switch target set, the first exact-tuple correlated
/// feedback row (if any), the first-correlated canonical visibility attempt
/// per frozen switch member, the two distinct readiness facts, and
/// the native view targets (host-owned focus-bearing and focusless alike:
/// per affected output
/// the selected home proving via the native selector readback). Bounded to
/// the latest selection per focus output; observation-only revisions keep
/// the binding. The minimal active selected/departing home scope lives in
/// [`SelectionScope`] per output instead (late admissions register against
/// scopes, never the frozen set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedSelection {
    pub effect: Option<OneShotEffect>,
    pub parent_op: String,
    pub home: DomainKey,
    pub rev: u64,
    pub obs: u64,
    pub members: Vec<FrozenArrivalMember>,
    pub switch_members: Vec<SwitchMember>,
    pub switch_evidence: BTreeMap<WindowId, SwitchMemberVerdict>,
    pub feedback: Option<FocusFeedback>,
    pub arrival_ready: bool,
    /// Latched same-report observed-focus proof (no correlated
    /// feedback): set at the report that proves the target foreground
    /// at its frozen arrival, before the all-member switch terminal
    /// gate, so a later user foreground move cannot erase proof that
    /// already happened while an unrelated member was still pending.
    pub observed_focus: bool,
    /// Frozen `scoped_pick`: proof covers the modal family, settlement
    /// still waits every switch member.
    pub scoped_pick: bool,
    pub view_targets: BTreeMap<OutputId, SelectionViewTarget>,
    pub view_raw: BTreeMap<OutputId, PropertyAttempt>,
    /// Frozen selected homes plus affected outputs from the granting
    /// [`PendingSelection`]. Ordinary selections carry one home per
    /// affected output with a shared workspace id; a native-free
    /// whole-workspace migration carries distinct selected workspaces on
    /// the target (migrated id) and the source (refill). Used only for
    /// internal scope coverage (departing-echo tolerance on the exact
    /// selected home, supersession of the whole covering binding from a
    /// non-focus output). Never published; no wire or observable reply
    /// effect beyond which binding survives.
    pub selected: Vec<DomainKey>,
    pub affected: Vec<OutputId>,
}

impl RetainedSelection {
    #[must_use]
    pub(crate) fn uses_workspace(&self, workspace: &str) -> bool {
        self.home.workspace.0 == workspace
            || self.members.iter().any(|m| m.home.workspace.0 == workspace)
            || self
                .switch_members
                .iter()
                .any(|m| m.home.workspace.0 == workspace)
            || self
                .view_targets
                .values()
                .any(|target| target.home.workspace.0 == workspace)
            || self.selected.iter().any(|k| k.workspace.0 == workspace)
    }
}

impl RetainedSelection {
    /// Exact `afterShown` projection of this frozen binding: the existing
    /// parent operation and issuing observation, the frozen arrival members
    /// with lifetime/home/frame, the frozen native view targets (host-owned
    /// only; native-free bindings carry empty `views`), and the frozen
    /// selected/departing scopes. No caps, no truncation, no row
    /// re-derivation: the frozen state is already exact. Departing scopes
    /// come from the surviving per-output scopes at the binding revision.
    pub(crate) fn after_shown_projection(
        &self,
        scopes: &BTreeMap<OutputId, SelectionScope>,
    ) -> AfterShown {
        let members: Vec<AfterShownMember> = self
            .members
            .iter()
            .map(|member| AfterShownMember {
                win: member.window.clone(),
                out: member.home.output.clone(),
                ws: member.home.workspace.0.clone(),
                frame: member.frame,
            })
            .collect();
        // Native-free bindings obligate no native view: empty views.
        // Host-owned bindings prove via the frozen native view targets.
        let views: Vec<AfterShownScope> = self
            .view_targets
            .values()
            .map(|target| AfterShownScope {
                out: target.home.output.clone(),
                ws: target.home.workspace.0.clone(),
            })
            .collect();
        let selected: Vec<AfterShownScope> = self
            .selected
            .iter()
            .map(|home| AfterShownScope {
                out: home.output.clone(),
                ws: home.workspace.0.clone(),
            })
            .collect();
        let mut departing: Vec<AfterShownScope> = Vec::new();
        for output in &self.affected {
            if let Some(scope) = scopes.get(output)
                && scope.rev == self.rev
            {
                for home in &scope.departing {
                    let row = AfterShownScope {
                        out: home.output.clone(),
                        ws: home.workspace.0.clone(),
                    };
                    if !departing
                        .iter()
                        .any(|kept| kept.out == row.out && kept.ws == row.ws)
                    {
                        departing.push(row);
                    }
                }
            }
        }
        AfterShown {
            op: self.parent_op.clone(),
            obs: self.obs,
            members,
            views,
            selected,
            departing,
        }
    }
}

/// Live outputs for selection retention: reported live screens plus held
/// (narrowly unreadable yet still known) screens. A held screen is never
/// true output loss: scopes, targets, and finite grants survive under it
/// with held authority until true loss or supersession. Recovery never
/// renews an unchanged target; legacy rehoming can change its home/polarity
/// and therefore require a fresh authorization.
pub(super) fn selection_known_outputs(
    screens: &[ScreenReport],
    held_screens: &[HeldScreenRow],
) -> BTreeSet<OutputId> {
    screens
        .iter()
        .map(|screen| screen.output.clone())
        .chain(held_screens.iter().map(|held| held.output.clone()))
        .collect()
}
