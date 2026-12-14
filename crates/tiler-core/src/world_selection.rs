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

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::world_attempts::{
    PropertyAttempt, RetentionPolicy, VisibilityAttemptEvidence, retain_candidate,
    retain_matching_attempt, view_evidence_matches, visibility_evidence_matches,
};
use crate::world_diagnostics::{DiagnosticSink, reborrow_sink};
use crate::world_engine::WorldState;
use crate::world_focus::{FocusVerdict, classify_focus_feedback};
use crate::world_report::{
    AfterShown, AfterShownMember, AfterShownScope, DetachedDestination, EffectKind, FocusFeedback,
    FocusRequestCause, HeldScreenRow, HoldReason, OneShotEffect, ScopeAuthority, ScreenReport,
    SwitchEvent, SwitchFocus, SwitchOutcome, TransferKind, ViewRef, VisibilityTarget, WindowDesire,
    WorldCommand, WorldReportV4,
};
use crate::world_transaction::WorldTransaction;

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
/// desire frame (`None` waives frame equality, never the need for a
/// readable live frame).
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
fn selection_known_outputs(
    screens: &[ScreenReport],
    held_screens: &[HeldScreenRow],
) -> BTreeSet<OutputId> {
    screens
        .iter()
        .map(|screen| screen.output.clone())
        .chain(held_screens.iter().map(|held| held.output.clone()))
        .collect()
}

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
        let derived = self.derived_for(window);
        !(derived.hold
            || derived.hidden
            || derived.overlay_fullscreen
            || derived.overlay_maximized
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
                warp.target == pending.target && warp.revision == pending.issued_revision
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

    /// A partial shared detached return replaces bindings on `admitted`.
    /// Move a displaced carrier to an output whose old view still needs
    /// proof; the new command owns neither that flight nor its scope.
    pub(crate) fn rekey_shared_view_siblings(&mut self, admitted: &[OutputId]) {
        let bindings = &mut self.world.settlement.retained_selection;
        for output in admitted {
            let sibling = bindings.get(output).and_then(|binding| {
                binding.view_targets.iter().find_map(|(sibling, target)| {
                    (target.is_pending()
                        && !admitted.contains(sibling)
                        && !bindings.contains_key(sibling))
                    .then(|| sibling.clone())
                })
            });
            if let Some(sibling) = sibling
                && let Some(mut binding) = bindings.remove(output)
            {
                // The old focus belonged to the displaced issuing output.
                // Only the remaining native view obligations move.
                binding.effect = None;
                binding.members.clear();
                binding.feedback = None;
                binding.arrival_ready = false;
                binding
                    .affected
                    .retain(|out| binding.view_targets.contains_key(out));
                binding
                    .selected
                    .retain(|home| binding.view_targets.contains_key(&home.output));
                bindings.insert(sibling, binding);
            }
        }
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
        if fact.minimized == Some(true) {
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
                    let stale = self
                        .world
                        .settlement
                        .selection_targets
                        .get(window)
                        .is_some_and(|entry| entry.home != *homed);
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
        for desire in windows.iter_mut() {
            if desire.visibility.is_some() {
                continue;
            }
            let window = desire.lifetime.clone();
            let Some(entry) = self.world.settlement.selection_targets.get(&window) else {
                continue;
            };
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
            let domain_readable = self
                .world
                .staged
                .domains
                .iter()
                .any(|domain| domain.key == entry.home && domain.readable);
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
                && self.world.staged.observation.inventory_complete
                && !self.world.staged.gesture_barrier
                && !held_scopes.contains(&entry.home)
                && !self.is_held_window(&window)
                && !excluded_lane
                && domain_readable
                && (homing_current || committed_mover)
                && view_current
                && (self.world.engine_knows_window_any(&window)
                    || self.world.workspace.members.contains_key(&window));
            match self.world.staged.facts.get(&window) {
                Some(fact) => {
                    if fact.suppression_available != Some(true) {
                        controlled = false;
                    }
                    if fact.visibility.visible.is_none()
                        || fact.visibility.suppression_owned.is_none()
                    {
                        controlled = false;
                    }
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
                    // `host_hidden`/`minimized`/`fullscreen` carry no
                    // unavailable-fact name, so their gates stay
                    // unconditional. `maximized` is capability-gated:
                    // unsupported `null` is the contract-valid absent
                    // value and must not hold the show; `Some(true)`
                    // still withholds via the overlay gate below.
                    if fact.minimized != Some(false)
                        || fact.host_hidden != Some(false)
                        || fact.fullscreen != Some(false)
                    {
                        controlled = false;
                    }
                    let maximize_supported = self
                        .connection
                        .capabilities()
                        .is_some_and(|caps| caps.maximize);
                    if maximize_supported && fact.maximized != Some(false) {
                        controlled = false;
                    }
                }
                None => controlled = false,
            }
            if derived.hold
                || derived.hidden
                || derived.overlay_fullscreen
                || derived.overlay_maximized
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
            } else if self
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

    /// Host-owned focus-bearing arrival snapshot: every managed member
    /// homed to the selected focus home, frozen with its final published
    /// desire frame (`None` waives frame equality, never the need for a
    /// readable live frame), independent of suppression targets (this lane
    /// mints none). Gates, precisely: staged homing must equal the frozen
    /// selected home (departing homes never arrive); the published row must
    /// name the focus output and home; held, excluded (including
    /// own-process), held-classified, hidden, and minimized windows never
    /// join (they cannot prove a controlled arrival). Native ownership,
    /// off-desktop `visibility.visible=false`, unknown suppression facts,
    /// and overlay/sticky carriage never exclude: the Native-arm proof
    /// still demands visible, non-minimized, non-host-hidden reads with a
    /// matching translated home and frame. The minted focus target always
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
            let home = if pending.follow_mover {
                Some(pending.focus_home.clone())
            } else {
                self.staged_homing(&focus)
            };
            if let Some(home) = home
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
            && slot.target == repr.target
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
                for row in windows {
                    if row.output != focus_output {
                        continue;
                    }
                    if row.visibility.is_none_or(|target| !target.shown) {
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
                        view_targets
                            .insert(output.clone(), SelectionViewTarget::pending(home, None));
                    }
                }
            }
        }
        let parent_op = pending.parent_op.clone();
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
                    && slot.target == focus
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

    /// Consume accepted-report focus feedback against the retained
    /// selection bindings, before the command-only rollback boundary and
    /// independent of sweep readability holds. First exact opaque
    /// `(id, target, issuing revision)` match wins per binding, within one
    /// report and across later ones; raw feedback is preserved and later
    /// contradictory rows never upgrade the original attempt. Fresh facts
    /// never upgrade the first row. Focusless bindings mint no effect and
    /// latch no feedback.
    pub(crate) fn settle_selection_feedback(&mut self) {
        let homing: BTreeMap<WindowId, DomainKey> = self
            .world
            .staged
            .homing
            .iter()
            .map(|(window, home)| (window.clone(), home.clone()))
            .collect();
        let report_obs = self.world.staged.observation.observation_seq;
        // The bracket is an independently observed native home. Translate
        // it only through the proved epoch on the shared slot route.
        let host_owned = self.connection.host_owned_workspace_domains();
        let settlement = &mut self.world.settlement;
        let matches_native = |output: &OutputId, native: &str, logical: &str| {
            if self.connection.shared_roster_slots() {
                settlement.shared_roster.settled_logical(output, native) == Some(logical)
            } else {
                settlement
                    .native_map
                    .get(&(output.0.clone(), native.to_owned()))
                    .is_some_and(|mapped| mapped == logical)
            }
        };
        let attempts = &self.world.staged.observation.property_attempts;
        for binding in settlement.retained_selection.values_mut() {
            // First exact-correlated canonical view evidence per obligated
            // output latches here (same pre-rollback position as feedback and
            // LastWrite): the sequencer pending map forgets acknowledged
            // receipts, and a held Refused receipt consumed on one report
            // must still prove on a later recovery that omits it.
            // Wrong-tuple rows never correlate and never latch.
            for (output, target) in binding.view_targets.clone() {
                if binding.view_raw.contains_key(&output) {
                    continue;
                }
                let operation_id = binding.parent_op.clone();
                let target_workspace = target.home.workspace.0.clone();
                let mut slot: Option<PropertyAttempt> = None;
                retain_matching_attempt(
                    attempts,
                    |attempt| {
                        attempt.as_view().is_some_and(|evidence| {
                            view_evidence_matches(
                                evidence,
                                &operation_id,
                                &output,
                                &target_workspace,
                            )
                        })
                    },
                    &mut slot,
                    RetentionPolicy::FirstMatch,
                );
                if let Some(attempt) = slot {
                    binding.view_raw.insert(output, attempt);
                }
            }
            let Some(effect) = binding.effect.as_ref() else {
                continue;
            };
            if binding.feedback.is_some() {
                continue;
            }
            for row in &self.world.staged.observation.focus_feedback {
                if row.id == effect.id
                    && row.target == effect.target
                    && row.revision == effect.issued_revision
                {
                    binding.arrival_ready = prove_selection_arrival(
                        &binding.members,
                        row,
                        &homing,
                        binding.obs,
                        report_obs,
                        host_owned,
                        matches_native,
                    );
                    // Host-owned invariant: the minted focus target always
                    // freezes with its actual staged home, so a binding that
                    // omits its own effect target never reads arrival-ready;
                    // unfrozen focus simply holds, never completes. The
                    // producer route always freezes the target, so this
                    // omission is not proven reachable (artificial invariant,
                    // not a product path).
                    if host_owned
                        && !binding
                            .members
                            .iter()
                            .any(|member| member.window == effect.target)
                    {
                        binding.arrival_ready = false;
                    }
                    binding.feedback = Some(row.clone());
                    break;
                }
            }
        }
    }

    /// Correlate canonical visibility evidence for all bindings in one pass.
    /// A temporary per-window reference index preserves the old keyed
    /// complexity: one traversal of the canonical attempt lane builds a
    /// `window -> first staged row` map (`or_insert`, so healthy-first and the
    /// first decodable held row keep precedence), and each member then does a
    /// keyed lookup plus exact revision/target check. This is a borrowed
    /// internal index, not a second evidence store; only matched candidates
    /// are cloned into the returned pending rows.
    fn index_visibility_switches(&self) -> BTreeMap<WindowId, &PropertyAttempt> {
        let mut index: BTreeMap<WindowId, &PropertyAttempt> = BTreeMap::new();
        for attempt in &self.world.staged.observation.property_attempts {
            if let Some(evidence) = attempt.as_visibility() {
                index.entry(evidence.window.clone()).or_insert(attempt);
            }
        }
        index
    }

    /// Exact (window, revision, target) correlation for one binding's
    /// unresolved members over the borrowed index, latching each candidate
    /// once through the shared `retain_candidate` FirstMatch primitive. A
    /// wrong-kind or wrong-tuple row reads as absent and never shadows a later
    /// exact row; the first retained receipt wins and later reports cannot
    /// upgrade it.
    fn correlate_visibility_switches(
        index: &BTreeMap<WindowId, &PropertyAttempt>,
        binding: &RetainedSelection,
    ) -> Vec<(WindowId, PropertyAttempt)> {
        let mut pending: Vec<(WindowId, PropertyAttempt)> = Vec::new();
        for member in &binding.switch_members {
            if binding.switch_evidence.contains_key(&member.window) {
                continue;
            }
            let Some(attempt) = index.get(&member.window) else {
                continue;
            };
            if !attempt.as_visibility().is_some_and(|evidence| {
                visibility_evidence_matches(evidence, &member.window, member.shown, member.rev)
            }) {
                continue;
            }
            let mut slot: Option<PropertyAttempt> = None;
            if retain_candidate(attempt, &mut slot, RetentionPolicy::FirstMatch)
                && let Some(attempt) = slot
            {
                pending.push((member.window.clone(), attempt));
            }
        }
        pending
    }

    /// Settle the frozen switch before the command rollback boundary.
    /// Exact-correlated visibility attempts latch a verdict first and never
    /// upgrade. Without a receipt, a fresh complete capture can confirm a
    /// member's desired visibility at its frozen home. Missing proof holds;
    /// a proven refusal reports failure without retry.
    ///
    /// Focusless bindings need only view and visibility verdicts. A
    /// focus-bearing binding first uses correlated feedback and its arrival
    /// brackets; otherwise it needs same-report proof of arrival and target
    /// foreground with no newer intent.
    ///
    /// Completion mints one [`SwitchEvent`] on the existing parent
    /// operation into the take-once store, releases the finite feedback
    /// binding, and retires the actual retained view parent flight as well
    /// (selection completes with no logical view attempt or echo beyond the
    /// host-owned native readback gate: views advance at retain time and
    /// history converges later in `converge_logical_post`, and neither is
    /// adopted here). Scopes and per-window
    /// targets survive the terminal. An explicit close of the focus target
    /// (focus-bearing) or any frozen member drops the binding without an
    /// event, like the existing grant prune. Empty native-free focusless
    /// bindings already complete at the issuing reply; they never reach
    /// this settle.
    pub(crate) fn settle_selection_switch(
        &mut self,
        report: Option<&WorldReportV4>,
        predecessor: Option<u64>,
    ) {
        if self.world.settlement.retained_selection.is_empty() {
            return;
        }
        let held_scopes = self.selection_held_scopes();
        let report_obs = self.world.staged.observation.observation_seq;
        let closed: BTreeSet<WindowId> = self.world.staged.closes.iter().cloned().collect();
        let outputs: Vec<OutputId> = self
            .world
            .settlement
            .retained_selection
            .keys()
            .cloned()
            .collect();
        // Keyed intake for the whole phase: build the borrowed window index
        // once, prepare each binding's pending rows, then drop the borrow before
        // any per-output mutable policy work. Per-output policy order below is
        // unchanged.
        let index = self.index_visibility_switches();
        let mut pending_by_output: BTreeMap<OutputId, Vec<(WindowId, PropertyAttempt)>> =
            BTreeMap::new();
        for output in &outputs {
            if let Some(binding) = self.world.settlement.retained_selection.get(output) {
                let pending = Self::correlate_visibility_switches(&index, binding);
                if !pending.is_empty() {
                    pending_by_output.insert(output.clone(), pending);
                }
            }
        }
        drop(index);
        for output in outputs {
            let issuing_obs = match self.world.settlement.retained_selection.get(&output) {
                Some(binding) => binding.obs,
                None => continue,
            };
            // Latch first-correlated canonical evidence before the terminal
            // below. Staging already ordered healthy facts before held rows
            // (malformed held raw skipped), so FirstMatch preserves the exact
            // graded/held precedence and latches once at this receipt.
            let pending = pending_by_output.remove(&output).unwrap_or_default();
            // Latch every still-pending per-output view verdict before any
            // flight removal or terminal staging: the latched verdict is the
            // only record that survives sibling/refusal reconciliation.
            self.latch_selection_view_verdicts(&output);
            let Some(binding) = self.world.settlement.retained_selection.get_mut(&output) else {
                continue;
            };
            let focus_closed = binding
                .effect
                .as_ref()
                .is_some_and(|effect| closed.contains(&effect.target));
            if focus_closed
                || binding
                    .switch_members
                    .iter()
                    .any(|member| closed.contains(&member.window))
            {
                continue;
            }
            for (window, attempt) in pending {
                // Verdict latches once at receipt: the historical post bound
                // is checked against this report only, never re-evaluated
                // against a later watermark. Property proof policy sits above
                // the common retention; it reads only canonical raw facts.
                let member = binding
                    .switch_members
                    .iter()
                    .find(|member| member.window == window)
                    .cloned();
                let Some(member) = member else {
                    continue;
                };
                let confirmed = attempt.as_visibility().is_some_and(|evidence| {
                    switch_confirms_target(&member, evidence, issuing_obs, report_obs)
                });
                binding.switch_evidence.insert(
                    window,
                    if confirmed {
                        SwitchMemberVerdict::Confirmed
                    } else {
                        SwitchMemberVerdict::Failed
                    },
                );
            }
            // Observed-state convergence (Rule 1): only members with no
            // correlated attempt verdict latch from this fresh, complete,
            // unbarred capture. A latched correlated failure above is never
            // upgraded here.
            let Some(current) = self.world.settlement.retained_selection.get(&output) else {
                continue;
            };
            let fresh = self.selection_obs_fresh_and_complete(current, &held_scopes);
            let observed_members: Vec<WindowId> = if fresh {
                current
                    .switch_members
                    .iter()
                    .filter(|member| !current.switch_evidence.contains_key(&member.window))
                    .filter(|member| self.observed_member_confirms(member, &closed))
                    .map(|member| member.window.clone())
                    .collect()
            } else {
                Vec::new()
            };
            if !observed_members.is_empty()
                && let Some(current) = self.world.settlement.retained_selection.get_mut(&output)
            {
                for window in observed_members {
                    current
                        .switch_evidence
                        .entry(window)
                        .or_insert(SwitchMemberVerdict::Confirmed);
                }
            }
            let Some(current) = self.world.settlement.retained_selection.get(&output) else {
                continue;
            };
            // Snapshot proof lives only on this report. Correlated focus
            // feedback keeps precedence and its own retained arrival.
            let mut diagnostics = self.diagnostics.take();
            let observed_focus = fresh
                && current.feedback.is_none()
                && report.is_some_and(|report| {
                    self.observed_selection_focus_ready(
                        current,
                        report,
                        predecessor,
                        reborrow_sink(&mut diagnostics),
                    )
                });
            self.diagnostics = diagnostics;
            let Some(event) = selection_terminal(&output, current, observed_focus) else {
                continue;
            };
            let binding = self.stage_selection_terminal(&output, event);
            if observed_focus
                && let (Some(effect), Some(report)) =
                    (binding.and_then(|binding| binding.effect), report)
            {
                // Consume the exact grant, preserving pending warp.
                self.retire_observed_selection_focus(&effect, report);
            }
        }
    }

    /// Report-local held scopes available at the visibility phase: unreadable
    /// or held staged domains, held-window homes and held visibility rows,
    /// the host-owned unproved-affinity fence, native-order ambiguity, and
    /// incomplete-inventory migration scopes. Mirrors the publish-time hold
    /// sources that are knowable before the sweep runs.
    fn selection_held_scopes(&self) -> BTreeSet<DomainKey> {
        let mut held: BTreeSet<DomainKey> = self
            .world
            .staged
            .domains
            .iter()
            .filter(|domain| !domain.readable || domain.hold.is_some())
            .map(|domain| domain.key.clone())
            .collect();
        if self.connection.host_owned_workspace_domains() {
            for (window, fact) in &self.world.staged.facts {
                let authoritative = match fact.output.as_ref() {
                    Some(_) => self.native_authoritative(),
                    None => self.connection.host_owned_workspace_domains(),
                };
                if !authoritative || self.effective_logical_receipt(fact).is_some() {
                    continue;
                }
                if let Some(key) = self.world.staged.homing.get(window) {
                    let all_desktop = fact.sticky == Some(true)
                        && fact.native_workspace.as_deref().is_none()
                        && self.core_homing(window).is_some();
                    let retained_detached = self.retained_detached_home(window) == Some(key);
                    if !all_desktop && !retained_detached {
                        held.insert(key.clone());
                    }
                }
            }
            if self.native_order_conflict() {
                held.extend(
                    self.world
                        .staged
                        .domains
                        .iter()
                        .map(|domain| domain.key.clone()),
                );
            }
        }
        for row in &self.world.staged.held_windows {
            if let Some(key) = self
                .core_homing(&row.window)
                .or_else(|| self.staged_homing(&row.window))
            {
                held.insert(key);
            }
        }
        for row in &self.world.staged.held_attempts {
            if row.lane == crate::world_report::AttemptLaneV4::Visibility
                && let Some(win) = row.identity.first().map(|id| WindowId(id.clone()))
                && let Some(key) = self.core_homing(&win).or_else(|| self.staged_homing(&win))
            {
                held.insert(key);
            }
        }
        if !self.world.staged.observation.inventory_complete {
            for retained in &self.world.settlement.retained {
                if matches!(retained.target.kind, TransferKind::Migration) {
                    held.insert(DomainKey {
                        output: retained.source_output.clone(),
                        workspace: WorkspaceId(retained.source_workspace.clone()),
                    });
                    held.insert(DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: WorkspaceId(retained.target.target_workspace.clone()),
                    });
                }
            }
        }
        held
    }

    /// Shared fresh, complete observation gate for observed-state
    /// convergence: strictly newer than the issuing report, complete
    /// inventory with no gesture barrier, every affected screen complete,
    /// no selected home held, and no unsettled window/migration transfer or
    /// shared-roster plan covering the parent operation or a frozen member.
    fn selection_obs_fresh_and_complete(
        &self,
        binding: &RetainedSelection,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        let observation = &self.world.staged.observation;
        if observation.observation_seq <= binding.obs
            || !observation.inventory_complete
            || self.world.staged.gesture_barrier
        {
            return false;
        }
        if binding
            .affected
            .iter()
            .any(|output| self.screen_complete(output) != Some(true))
        {
            return false;
        }
        if binding
            .selected
            .iter()
            .any(|home| held_scopes.contains(home))
        {
            return false;
        }
        let staged = &self.world.staged;
        if binding.selected.iter().any(|home| {
            !staged
                .screens
                .iter()
                .any(|screen| screen.output == home.output)
                && !staged
                    .held_screens
                    .iter()
                    .any(|screen| screen.output == home.output)
        }) {
            return false;
        }
        let owns_window = |window: &WindowId| {
            binding
                .members
                .iter()
                .any(|member| &member.window == window)
                || binding
                    .switch_members
                    .iter()
                    .any(|member| &member.window == window)
        };
        let blocked_by_transfer = self.world.settlement.retained.iter().any(|transfer| {
            if transfer.target.operation_id == binding.parent_op {
                return matches!(
                    transfer.target.kind,
                    TransferKind::Window(_) | TransferKind::Migration
                );
            }
            match &transfer.target.kind {
                TransferKind::Window(window) => owns_window(window),
                TransferKind::Migration => transfer.members.iter().any(owns_window),
                TransferKind::View => false,
            }
        });
        if blocked_by_transfer {
            return false;
        }
        if self.connection.shared_roster_slots()
            && let Some(plan) = self.world.settlement.shared_roster.pending_plan()
            && (plan.operation_id == binding.parent_op
                || plan.members.iter().any(|step| {
                    binding
                        .members
                        .iter()
                        .any(|member| member.window == step.window)
                }))
        {
            return false;
        }
        true
    }

    /// One frozen switch member's observed convergence: still at its frozen
    /// home this capture, readable and non-minimized/non-hidden, shown with
    /// native visibility for a show, or hidden with project-owned
    /// suppression for a hide. The caller applies this only to members with
    /// no correlated attempt verdict.
    fn observed_member_confirms(&self, member: &SwitchMember, closed: &BTreeSet<WindowId>) -> bool {
        if closed.contains(&member.window)
            || self.is_held_window(&member.window)
            || self.is_excluded_window(&member.window)
        {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(&member.window) else {
            return false;
        };
        if self.staged_homing(&member.window).as_ref() != Some(&member.home) {
            return false;
        }
        if fact.minimized != Some(false) || fact.host_hidden != Some(false) {
            return false;
        }
        if member.shown {
            fact.visibility.visible == Some(true)
        } else {
            fact.visibility.visible == Some(false)
                && fact.visibility.suppression_owned == Some(true)
        }
    }

    /// Rule 3 Path B: every frozen obligation and the same-report foreground
    /// must prove on one fresh complete capture, with no superseding focus
    /// interval or selector change and no wrong-destination landing.
    fn observed_selection_focus_ready(
        &self,
        binding: &RetainedSelection,
        report: &WorldReportV4,
        predecessor: Option<u64>,
        mut sink: Option<&mut dyn DiagnosticSink>,
    ) -> bool {
        let Some(effect) = binding.effect.as_ref() else {
            return false;
        };
        if binding
            .view_targets
            .values()
            .any(|target| target.verdict != ViewTargetVerdict::Settled)
        {
            return false;
        }
        if !binding.switch_members.iter().all(|member| {
            binding.switch_evidence.get(&member.window) == Some(&SwitchMemberVerdict::Confirmed)
        }) {
            return false;
        }
        if !report.foreground_known
            || report.focused_global != effect.target.0
            || self.observed_selection_focus_superseded(
                report,
                predecessor,
                binding,
                reborrow_sink(&mut sink),
            )
        {
            return false;
        }
        self.observed_selection_arrival_ready(binding, effect)
    }

    /// DC.1 observed arrival: every frozen focus-output member is readably
    /// visible at its frozen home with the frozen frame exact, or with the
    /// recorded clamp pair when the final desired frame was clamped.
    fn observed_selection_arrival_ready(
        &self,
        binding: &RetainedSelection,
        effect: &OneShotEffect,
    ) -> bool {
        if binding.members.is_empty() {
            return false;
        }
        let host_owned = self.connection.host_owned_workspace_domains();
        if host_owned
            && !binding
                .members
                .iter()
                .any(|member| member.window == effect.target)
        {
            return false;
        }
        binding.members.iter().all(|member| {
            if self.world.staged.closes.contains(&member.window)
                || self.is_held_window(&member.window)
                || self.is_excluded_window(&member.window)
            {
                return false;
            }
            let Some(fact) = self.world.staged.facts.get(&member.window) else {
                return false;
            };
            if self.staged_homing(&member.window).as_ref() != Some(&member.home) {
                return false;
            }
            if fact.minimized != Some(false)
                || fact.host_hidden != Some(false)
                || fact.visibility.visible != Some(true)
                || fact.visibility.suppression_owned == Some(true)
            {
                return false;
            }
            if fact.output.as_ref() != Some(&member.home.output) {
                return false;
            }
            if host_owned
                && self.effective_logical_receipt(fact).as_deref()
                    != Some(member.home.workspace.0.as_str())
            {
                return false;
            }
            let Some(live) = fact.rect else {
                return false;
            };
            let Some(desired) = member.frame else {
                return true;
            };
            if live == desired {
                return true;
            }
            self.world
                .settlement
                .frames
                .get(&member.window)
                .is_some_and(|memory| {
                    memory.clamped && memory.desired == desired && memory.observed == live
                })
        })
    }

    /// Latch every still-pending per-output view verdict on one binding from
    /// this report's coherent facts and correlated evidence. Runs before any
    /// flight removal or terminal staging, and for both effect-bearing and
    /// focusless bindings (the no-effect path reconciles exactly the same
    /// way). A malformed, missing, or wrong-tuple row never proves, never
    /// retries, and never replaces a latched verdict.
    fn latch_selection_view_verdicts(&mut self, output: &OutputId) {
        let Some(binding) = self.world.settlement.retained_selection.get(output) else {
            return;
        };
        let parent_op = binding.parent_op.clone();
        let targets: Vec<(OutputId, SelectionViewTarget)> = binding
            .view_targets
            .iter()
            .filter(|(_, target)| target.is_pending())
            .map(|(out, target)| (out.clone(), target.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        // Predecessor proof for each pending obligation runs before its
        // verdict (settle_views_pre already ran it this report on the
        // independent path; this covers flights it did not reach and is
        // idempotent): a proved predecessor rebases the frozen preimage
        // the verdicts below read, and unresolved positive predecessor
        // evidence blocks the exact-current shortcut without blocking a
        // genuine accepted-post proof.
        let latched: BTreeMap<OutputId, PropertyAttempt> = binding.view_raw.clone();
        let mut exact_blocked: BTreeMap<OutputId, bool> = BTreeMap::new();
        for (out, _) in &targets {
            let blocked = self.process_view_predecessors_for(&parent_op, out);
            exact_blocked.insert(out.clone(), blocked);
        }
        // Re-read the targets so verdicts see any predecessor-rebased
        // preimage rather than the pre-proof snapshot cloned above.
        let targets: Vec<(OutputId, SelectionViewTarget)> = self
            .world
            .settlement
            .retained_selection
            .get(output)
            .map(|binding| {
                binding
                    .view_targets
                    .iter()
                    .filter(|(_, target)| target.is_pending())
                    .map(|(out, target)| (out.clone(), target.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let verdicts: BTreeMap<OutputId, ViewTargetVerdict> = targets
            .into_iter()
            .filter_map(|(out, target)| {
                let attempt = latched
                    .get(&out)
                    .and_then(PropertyAttempt::as_view)
                    .or_else(|| {
                        self.fresh_view_attempt(&parent_op, &out, &target.home.workspace.0)
                    });
                let verdict = self.selection_view_verdict(
                    &out,
                    &target,
                    attempt,
                    exact_blocked.get(&out).copied().unwrap_or(false),
                );
                (verdict != ViewTargetVerdict::Pending).then_some((out, verdict))
            })
            .collect();
        if verdicts.is_empty() {
            return;
        }
        let mut refusals: Vec<(OutputId, crate::world_report::ViewRef)> = Vec::new();
        if let Some(binding) = self.world.settlement.retained_selection.get_mut(output) {
            for (out, verdict) in verdicts {
                if let Some(target) = binding.view_targets.get_mut(&out)
                    && target.is_pending()
                {
                    if let ViewTargetVerdict::Refused(pre) = &verdict {
                        refusals.push((out.clone(), pre.clone()));
                    }
                    target.verdict = verdict;
                }
            }
        }
        for (out, pre) in &refusals {
            self.note_detached_cursor_refusal(out, pre);
        }
        // Genuine latest called refusal with a readable unchanged pair:
        // the retained view settles to the observed source and the
        // logical toggle reconciles from observed history. A homed
        // detached-surface preimage settles the same way, to the
        // surface's unique retained logical home. An unhomed (or
        // ambiguously homed) surface names no logical source: it creates
        // no history entry and leaves the view untouched. Idempotent with
        // the ordinary refusal exit in settle_views_pre, which runs
        // earlier in the same report when a flight survives.
        for (out, pre) in &refusals {
            if let crate::world_report::ViewRef::Native { workspace, .. } = pre
                && let Some(logical) = self.native_logical(out, workspace.as_str())
                && self.known_workspace(out, &logical)
            {
                self.record_proved_observed_view_and_reconcile_logical(out, &logical);
            } else if let crate::world_report::ViewRef::Detached(surface) = pre
                && let Some(logical) = self.unique_detached_member_home(surface)
                && self.known_workspace(out, &logical)
            {
                self.record_proved_observed_view_and_reconcile_logical(out, &logical);
            }
        }
    }

    /// First exact-tuple fresh correlated view evidence for one frozen
    /// obligation (never a substitute for the latched first-match row when
    /// that exists; the caller prefers the latched row).
    fn fresh_view_attempt(
        &self,
        parent_op: &str,
        output: &OutputId,
        target_workspace: &str,
    ) -> Option<&crate::world_attempts::ViewAttemptEvidence> {
        self.world
            .staged
            .observation
            .property_attempts
            .iter()
            .filter_map(PropertyAttempt::as_view)
            .find(|evidence| {
                evidence.operation_id == parent_op
                    && evidence.target_output == *output
                    && evidence.target_workspace == target_workspace
            })
    }

    /// Verdict for one frozen obligation: detached destinations prove only
    /// through Branch A (exact fresh physical current plus grounded member)
    /// or Branch B (accepted exact detached post with the frozen intended
    /// member), while ordinary Desktop obligations keep the native selector
    /// readback. A refusal latches only the exact unchanged readable typed
    /// preimage; everything else holds.
    fn selection_view_verdict(
        &self,
        output: &OutputId,
        target: &SelectionViewTarget,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        match target.detached_destination.as_ref() {
            Some(destination) => self.detached_view_verdict(
                output,
                destination,
                target.preimage.as_ref(),
                attempt,
                exact_blocked,
            ),
            None => self.native_view_verdict(output, target, attempt, exact_blocked),
        }
    }

    /// Detached Branch A/B proof. Branch B is historical: once the exact
    /// accepted post and frozen member latch, no current membership recheck
    /// ever runs, so a later non-target read never unproves it.
    fn detached_view_verdict(
        &self,
        output: &OutputId,
        destination: &DetachedDestination,
        preimage: Option<&ViewRef>,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        let frozen = ViewRef::Detached(destination.surface.clone());
        if !exact_blocked && self.detached_current_proves(output, destination) {
            return ViewTargetVerdict::Settled;
        }
        let Some(evidence) = attempt else {
            return ViewTargetVerdict::Pending;
        };
        if evidence.disposition == crate::world_attempts::AttemptDisposition::Accepted
            && evidence.post.as_ref() == Some(&frozen)
            && evidence.post_member.as_ref() == Some(&destination.member)
        {
            return ViewTargetVerdict::Settled;
        }
        if evidence.disposition == crate::world_attempts::AttemptDisposition::Refused
            && let Some(pre) = evidence.pre.clone()
            && pre.output() == output
            && evidence.post.as_ref() == Some(&pre)
            && pre != frozen
            && preimage == Some(&pre)
            && self.physical_current_ref(output).as_ref() == Some(&pre)
            && !self.world.staged.gesture_barrier
        {
            return ViewTargetVerdict::Refused(pre);
        }
        // A refused row with an unreadable post never latches here: it
        // cannot distinguish a never-issued select from a called switch
        // the native side refused with an unreadable readback.
        ViewTargetVerdict::Pending
    }

    /// Ordinary Desktop obligation: the exact fresh native echo proves, an
    /// accepted translated post proves, and a proven refusal (unchanged
    /// readable preimage that still echoes on a complete readable report)
    /// latches `Refused`. Anything else holds.
    fn native_view_verdict(
        &self,
        output: &OutputId,
        target: &SelectionViewTarget,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        let host_owned = self.connection.host_owned_workspace_domains();
        let workspace = target.home.workspace.0.as_str();
        // Production view_targets freeze host-owned only: native proof
        // only, never logical echoes.
        let echo = self.native_echo_for(output);
        // The exact-current shortcut yields to unresolved positive
        // predecessor evidence or sticky overflow; a genuine accepted
        // post proof below still settles.
        if !exact_blocked && echo.as_deref() == Some(workspace) {
            return ViewTargetVerdict::Settled;
        }
        let Some(evidence) = attempt else {
            return ViewTargetVerdict::Pending;
        };
        if self.view_post_proves_target(evidence, host_owned) {
            return ViewTargetVerdict::Settled;
        }
        // Only a genuine refusal proves the target was not reached: the
        // unchanged readable preimage must match the frozen preimage. A
        // refused row with an unreadable post (`post: None`) holds here:
        // it cannot distinguish a never-issued select from a called
        // switch the native side refused with an unreadable readback.
        if let Some(frozen_preimage) = target.preimage.as_ref() {
            let genuine = evidence.pre.as_ref() == Some(frozen_preimage)
                && evidence.post.as_ref() == Some(frozen_preimage);
            if !genuine {
                return ViewTargetVerdict::Pending;
            }
            // A refused Desktop selection can leave a detached source
            // current. It has no Desktop receipt to translate below.
            if matches!(frozen_preimage, ViewRef::Detached(_)) {
                return if evidence.disposition == crate::world_attempts::AttemptDisposition::Refused
                    && self.physical_current_ref(output).as_ref() == Some(frozen_preimage)
                    && !self.world.staged.gesture_barrier
                {
                    ViewTargetVerdict::Refused(frozen_preimage.clone())
                } else {
                    ViewTargetVerdict::Pending
                };
            }
        }
        if !self.view_refused(evidence, workspace, host_owned) {
            return ViewTargetVerdict::Pending;
        }
        let Some(pre) = evidence.pre.clone() else {
            return ViewTargetVerdict::Pending;
        };
        if pre.output() != output || evidence.post.as_ref() != Some(&pre) {
            return ViewTargetVerdict::Pending;
        }
        let pre_logical = self.effective_view_pre(evidence, host_owned);
        let complete_screen = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == *output)
            .map(|screen| screen.complete);
        if pre_logical.is_some()
            && echo.as_deref() == pre_logical.as_deref()
            && self.world.staged.observation.inventory_complete
            && complete_screen == Some(true)
            && !self.world.staged.gesture_barrier
        {
            ViewTargetVerdict::Refused(pre)
        } else {
            ViewTargetVerdict::Pending
        }
    }

    /// Same-reply physical adoption when a detached obligation terminates.
    /// Branch B (proven then abandoned) and a true refusal both leave a newer
    /// known Desktop current: adopt it as external input so the reply never
    /// echoes the stale detached target for a turn. Shared mode adopts only a
    /// coherent common logical across every live sibling; a non-Desktop or
    /// gapped read keeps the existing later observation lane and focus stays
    /// whatever the terminal already decided.
    fn adopt_terminal_detached_desktop_views(&mut self, binding: &RetainedSelection) {
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        if shared {
            let terminal_desktop = binding.view_targets.iter().any(|(out, target)| {
                target.detached_destination.is_some()
                    && target.verdict != ViewTargetVerdict::Pending
                    && matches!(
                        self.physical_current_ref(out),
                        Some(crate::world_report::ViewRef::Native { .. })
                    )
            });
            if !terminal_desktop {
                return;
            }
            if let Some(common) = self.shared_common_desktop_logical() {
                self.adopt_shared_logical_view(&common);
            }
            return;
        }
        for (out, target) in &binding.view_targets {
            if target.detached_destination.is_none() || target.verdict == ViewTargetVerdict::Pending
            {
                continue;
            }
            let Some(crate::world_report::ViewRef::Native { workspace, .. }) =
                self.physical_current_ref(out)
            else {
                continue;
            };
            let Some(logical) = self.native_logical(out, workspace.as_str()) else {
                continue;
            };
            if self.known_workspace(out, &logical) {
                self.adopt_observed_logical_view(out, &logical);
            }
        }
    }

    /// Stage one settled switch terminal: release the finite feedback
    /// binding, retire the actual retained view parent flight, and update
    /// the output's retained `switch_settled` slot latest-wins. The single
    /// stager for both the normal settle path and the zero-obligation
    /// issuing point.
    fn stage_selection_terminal(
        &mut self,
        output: &OutputId,
        event: SwitchEvent,
    ) -> Option<RetainedSelection> {
        let parent = event.operation_id.clone();
        let binding = self.world.settlement.retained_selection.remove(output);
        if let Some(binding) = &binding {
            self.adopt_terminal_detached_desktop_views(binding);
        }
        self.world.settlement.retained.retain(|retained| {
            !(retained.target.operation_id == parent
                && matches!(retained.target.kind, TransferKind::View))
        });
        self.world
            .settlement
            .switch_settled
            .insert(output.clone(), event);
        binding
    }
}

impl WorldState {
    /// Count of `(output_count, total_failed_rows)` for retained and
    /// simultaneous switch outcomes across `switch_settled` and
    /// `retained_selection`.
    pub(crate) fn switch_settle_counts(&self) -> (usize, usize) {
        if self.settlement.retained_selection.is_empty()
            && self.settlement.switch_settled.is_empty()
        {
            return (0, 0);
        }
        let mut count = 0usize;
        let mut failed = 0usize;
        for (output, binding) in &self.settlement.retained_selection {
            count += 1;
            let existing = self
                .settlement
                .switch_settled
                .get(output)
                .map_or(0, |event| event.failed.len());
            failed = failed.saturating_add(binding.switch_members.len().max(existing));
        }
        for (output, event) in &self.settlement.switch_settled {
            if !self.settlement.retained_selection.contains_key(output) {
                count += 1;
                failed = failed.saturating_add(event.failed.len());
            }
        }
        (count, failed)
    }

    /// Count of zero-obligation issuing terminals (`0` or `1`) a
    /// select-family or whole-workspace migration command can mint while old
    /// bindings settle.
    pub(crate) fn switch_issuing_count(&self, command: Option<&WorldCommand>) -> usize {
        let selects = matches!(
            command,
            Some(
                WorldCommand::SelectWorkspace { .. }
                    | WorldCommand::SelectDetached { .. }
                    | WorldCommand::SelectNumbered { .. }
                    | WorldCommand::SelectRelative { .. }
                    | WorldCommand::SelectPrevious { .. }
                    | WorldCommand::SelectTrailing { .. }
                    | WorldCommand::MigrateWorkspace { .. }
                    | WorldCommand::MigrateDirectional { .. }
            )
        );
        usize::from(selects)
    }

    /// Count of policy-view terminal switch events knowable before
    /// convergence over one v4 report's screen lane.
    pub(crate) fn policy_terminal_count_v4(
        &self,
        report: &crate::world_report::WorldReportV4,
        workspace_mode: crate::workspace_scope::WorkspaceMode,
    ) -> usize {
        let live: BTreeSet<&str> = report
            .screens
            .iter()
            .map(|screen| screen.output.0.as_str())
            .collect();
        self.policy_terminal_count_for_live(&live, workspace_mode)
    }

    fn policy_terminal_count_for_live(
        &self,
        live: &BTreeSet<&str>,
        workspace_mode: crate::workspace_scope::WorkspaceMode,
    ) -> usize {
        if workspace_mode == crate::workspace_scope::WorkspaceMode::Shared {
            return 0;
        }
        let mut bound: usize = 0;
        for (origin, entry) in &self.workspace.displaced {
            if live.contains(origin.as_str()) {
                bound = bound.saturating_add(entry.workspaces.len());
            }
        }
        for (output, ring) in &self.workspace.mapping {
            if !live.contains(output.as_str()) {
                bound = bound.saturating_add(ring.len());
            }
        }
        bound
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

/// Shared switch terminal predicate for both optional-focus states (the
/// one event construction): returns the terminal [`SwitchEvent`] once
/// every frozen switch member and every frozen per-output view obligation
/// has a latched verdict, `None` while any of them is still pending. Zero
/// obligations are vacuously terminal. The feedback gate applies only when
/// an effect was minted; without one the focus reports
/// [`SwitchFocus::Unproven`]. A focus-bearing binding without correlated
/// feedback terminates only on same-report observed foreground convergence;
/// otherwise it holds. One output's refusal or settled verdict never
/// retires a sibling's pending obligation: the terminal waits for every
/// planned output. Outcome is [`SwitchOutcome::Complete`] iff nothing
/// failed, no focus proof was required-or-missing, and no native refusal
/// latched.
fn selection_terminal(
    output: &OutputId,
    binding: &RetainedSelection,
    observed_focus: bool,
) -> Option<SwitchEvent> {
    if binding
        .switch_members
        .iter()
        .any(|member| !binding.switch_evidence.contains_key(&member.window))
    {
        return None;
    }
    let mut failed: Vec<WindowId> = Vec::new();
    for member in &binding.switch_members {
        let verdict = binding.switch_evidence.get(&member.window)?;
        if *verdict != SwitchMemberVerdict::Confirmed {
            failed.push(member.window.clone());
        }
    }
    let focus = match binding.effect.as_ref() {
        None => SwitchFocus::Unproven,
        Some(effect) => {
            if let Some(feedback) = binding.feedback.as_ref() {
                match classify_focus_feedback(&effect.target, feedback) {
                    FocusVerdict::Proven if binding.arrival_ready => SwitchFocus::Proven,
                    FocusVerdict::Proven => SwitchFocus::Unproven,
                    FocusVerdict::Refused => SwitchFocus::Refused,
                    FocusVerdict::Unproven => SwitchFocus::Unproven,
                }
            } else if observed_focus {
                SwitchFocus::Proven
            } else {
                return None;
            }
        }
    };
    let mut view_refused = false;
    for target in binding.view_targets.values() {
        match target.verdict {
            ViewTargetVerdict::Pending => return None,
            ViewTargetVerdict::Settled => {}
            ViewTargetVerdict::Refused(_) => view_refused = true,
        }
    }
    let complete = failed.is_empty()
        && (binding.effect.is_none() || focus == SwitchFocus::Proven)
        && !view_refused;
    let outcome = if complete {
        SwitchOutcome::Complete
    } else {
        SwitchOutcome::CompletedWithFailures
    };
    Some(SwitchEvent {
        output: output.clone(),
        operation_id: binding.parent_op.clone(),
        outcome,
        failed,
        focus,
        fallback: false,
    })
}

/// Target postcondition proof for one frozen switch member against its
/// first-correlated canonical visibility attempt: the identity-bound post
/// sample names the same live lifetime, shows the granted state with clean
/// native facts, and sits inside the frozen issuing-to-receipt observation
/// bracket. Acceptance alone never confirms; an unreadable or mismatched post
/// is a correlated failure, never a confirmation. Only the enclosing row
/// (exact target/revision, latched by the caller) reaches this proof. The
/// caller latches the verdict once at receipt; later watermarks never
/// re-evaluate it. This is the property proof policy above the shared
/// visibility retention, reading only canonical raw facts.
fn switch_confirms_target(
    member: &SwitchMember,
    evidence: &VisibilityAttemptEvidence,
    issuing_obs: u64,
    receipt_obs: u64,
) -> bool {
    let Some(post) = evidence.post else {
        return false;
    };
    if post.obs < issuing_obs || post.obs > receipt_obs {
        return false;
    }
    if post.lifetime_matched != Some(true) {
        return false;
    }
    if post.visibility.visible != Some(member.shown) {
        return false;
    }
    if post.minimized != Some(false) || post.host_hidden != Some(false) {
        return false;
    }
    true
}

/// Arrival proof over one frozen snapshot against one feedback row: every
/// frozen required shown member needs a coherent bracket matching its
/// retained logical home and output plus its frozen frame. The location
/// arm is capability-exclusive: host-owned bindings demand the Native
/// arm with the observed native home translated through this engine's
/// own bindings on the carried output and compared to the frozen core
/// target (never a logical echo); native-free bindings demand the
/// Output arm naming the frozen output. Mixed, wrong-host, wrong-home,
/// or null arms never prove. Both reads must show a matched lifetime
/// with visible, non-minimized, non-hidden state; the bracket watermark
/// must equal its own before/after watermarks (never the later report
/// watermark), must not predate the frozen issuing observation, and must
/// not postdate the feedback report watermark. A null desired frame
/// waives equality only, never the need for a readable live frame.
/// Unknown facts, wrong homes/outputs/frames, mismatched watermarks,
/// lifetime tags, and reused lifetimes never prove readiness.
fn prove_selection_arrival(
    members: &[FrozenArrivalMember],
    row: &FocusFeedback,
    homing: &BTreeMap<WindowId, DomainKey>,
    issuing_obs: u64,
    report_obs: u64,
    host_owned: bool,
    matches_native: impl Fn(&OutputId, &str, &str) -> bool,
) -> bool {
    if members.is_empty() {
        return false;
    }
    members.iter().all(|member| {
        if homing.get(&member.window) != Some(&member.home) {
            return false;
        }
        row.arrival.iter().any(|bracket| {
            if bracket.window != member.window {
                return false;
            }
            if bracket.obs < issuing_obs || bracket.obs > report_obs {
                return false;
            }
            if bracket.obs != bracket.before.obs || bracket.after.obs != bracket.obs {
                return false;
            }
            if host_owned {
                let crate::world_report::ArrivalLocation::Native { home } = &bracket.location
                else {
                    return false;
                };
                let Some(home) = home.as_ref() else {
                    return false;
                };
                let crate::world_report::WorkspaceRef::Native { output, workspace } = home else {
                    return false;
                };
                if output != &member.home.output {
                    return false;
                }
                if !matches_native(output, workspace.as_str(), &member.home.workspace.0) {
                    return false;
                }
            } else {
                let crate::world_report::ArrivalLocation::Output { out } = &bracket.location else {
                    return false;
                };
                if out.as_ref() != Some(&member.home.output) {
                    return false;
                }
            }
            for sample in [&bracket.before, &bracket.after] {
                if sample.lifetime_matched != Some(true) {
                    return false;
                }
                if sample.visibility.visible != Some(true) {
                    return false;
                }
                if sample.minimized != Some(false) || sample.host_hidden != Some(false) {
                    return false;
                }
            }
            let Some(live) = bracket.frame else {
                return false;
            };
            if let Some(desired) = member.frame
                && live != desired
            {
                return false;
            }
            true
        })
    })
}
