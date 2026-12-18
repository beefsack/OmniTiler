//! Diff-unit state carried across one apply pass: at-most-once
//! dispatch fences, the in-flight focus flight, `HostDiff` tables, and
//! the honest `ApplyStats` outcome.

use super::focus_diag::MAX_VISIBILITY_DIAG;
use super::focus_diag::{
    FocusDispatchDiag, InFlightEventDiag, MAX_INFLIGHT_DIAG, MAX_PENDING_FOREGROUND_META,
};
use super::fresh::{DiffGate, FreshHost};
use super::native_ops::IntentStorage;
use super::state_targets::state_property_rank;
use crate::native_guards::WindowKey;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tiler_core::world_report::{
    FocusFeedback, StateAttempt, StateProperty, VisibilityAttempt, WorldReplyV4,
};

/// At-most-once dispatch fences for transfers, floats, views, and focus
/// requests. All entries are mechanical transport state, never policy verdicts:
/// completion, refusal, and ambiguity all live in the core over reported
/// raw facts plus native observation. Operation-scoped entries live and
/// die with the core generation; [`HostDiff::reset_generation`] clears
/// them.
#[derive(Debug, Default)]
pub(in super::super) struct DispatchFences {
    /// Membership phases already dispatched, per operation window:
    /// a possibly-executed write never repeats without fresh unambiguous
    /// proof. Retired only by [`HostDiff::prune`] (operation left the
    /// reply) or generation reset. Distinct from core `held`: this blocks
    /// the duplicate dispatch itself, the core owns the verdict.
    pub(in super::super) attempted_members: HashSet<(String, String)>,
    /// Retained focus request ids already dispatched: the transport never
    /// re-actuates the same request, and a retired request never inherits
    /// the spent mark of a newer one.
    pub(in super::super) spent_focus: HashSet<String>,
    pub(in super::super) spent_floats: HashSet<String>,
    /// Identity minted for one fresh native attempt row: strictly
    /// increasing, saturating, and reset with the core generation. Staged
    /// rows keep their id across report resends, so the core filters
    /// redeliveries by this counter alone.
    next_attempt_id: u64,
    /// Distinct local view-phase memory per owning core id: the retained
    /// view id itself for standalone views, the window parent for follow,
    /// the migration parent for the target view, and the actual refill id
    /// for refill. Never cleared by membership arrival; only operation
    /// retirement/reset retires a phase. Every view phase is armed (marked)
    /// immediately before its setter; exact target proof may settle without
    /// a dispatch.
    pub(in super::super) spent_views: HashSet<String>,
    /// Cursor-warp spend fence (C3 exact-once): request ids for which this
    /// adapter already made its one real setter attempt. Duplicate
    /// deliveries and later passes never re-attempt the same id. Cleared
    /// only by generation reset (warp ids are generation-scoped).
    pub(in super::super) spent_warps: HashSet<String>,
    /// Last exact warp request id this generation attempted: the report's
    /// `warpSpent`, which tells the core to retire that retained request.
    /// Set immediately before the setter (a refusal or throw still spends
    /// the id) and cleared on generation reset.
    pub(in super::super) warp_spent: Option<String>,
    /// Trace-only hover emission cursor (stage 4b FFC oracle): the
    /// `(cursor-hit, focused, ffc-enabled)` triple of the last emitted
    /// `world-apply` row. Lets a changed hover observation log even when
    /// it minted no effect and dispatched nothing, so absent-hit versus
    /// suppressed-effect stays distinguishable without a competing focus
    /// command. `None` until the first emitted row. Never a policy input,
    /// never pruned, and intentionally kept across generation reset (a
    /// reset alone is not new hover evidence).
    last_hover_trace: Option<(Option<String>, String, bool)>,
}

impl DispatchFences {
    /// Membership-phase fence: true once this operation window attempted
    /// its membership setter. A possibly-executed write never repeats.
    pub(in super::super) fn is_member_attempted(&self, op: &str, window: &str) -> bool {
        self.attempted_members
            .contains(&(op.to_owned(), window.to_owned()))
    }
    /// Arm one membership phase immediately before its setter.
    pub(in super::super) fn mark_member_attempted(&mut self, op: &str, window: &str) {
        self.attempted_members
            .insert((op.to_owned(), window.to_owned()));
    }
    /// Mark one retained focus request spent BEFORE dispatch. Returns false
    /// when already spent: a request never re-actuates.
    pub(in super::super) fn mark_focus_spent(&mut self, id: &str) -> bool {
        self.spent_focus.insert(id.to_owned())
    }
    /// Mint the identity for one fresh native attempt row. Every fresh
    /// attempt takes one id; the same staged row keeps it across resends.
    /// Strictly increasing from 1, reset with the core generation.
    pub(in super::super) fn next_attempt_id(&mut self) -> u64 {
        let id = self.next_attempt_id.max(1);
        self.next_attempt_id = id.saturating_add(1);
        id
    }
    /// Mark one float placement spent BEFORE dispatch. Returns false when
    /// already spent for this operation: the transport never dispatches the
    /// same placement twice. This is strictly at-most-once dispatch, never
    /// a policy verdict: completion, refusal, and ambiguity all live in the
    /// core over the reported raw attempt plus native observation.
    pub(in super::super) fn mark_float_spent(&mut self, op: &str) -> bool {
        self.spent_floats.insert(op.to_owned())
    }
    /// View-phase fence: true once the owning core id attempted its view
    /// setter (follow parent, migration parent, refill id, or retained view
    /// id). Late membership arrival never clears this.
    pub(in super::super) fn is_view_spent(&self, owning: &str) -> bool {
        self.spent_views.contains(owning)
    }
    /// Arm one view phase immediately before its setter. Returns false when
    /// already spent: duplicates never reapply.
    pub(in super::super) fn mark_view_spent(&mut self, owning: &str) -> bool {
        self.spent_views.insert(owning.to_owned())
    }
    /// Spend one exact cursor-warp request id. Marked before the setter
    /// call (or before an already-there satisfaction with no call) and
    /// recorded as the generation's `warpSpent` acknowledgement. Returns
    /// false when this generation already spent that id: never re-attempt.
    pub(in super::super) fn mark_warp_spent(&mut self, id: &str) -> bool {
        if !self.spent_warps.insert(id.to_owned()) {
            return false;
        }
        self.warp_spent = Some(id.to_owned());
        true
    }
    /// The last exact warp id spent in this generation, if any.
    #[must_use]
    pub(in super::super) fn warp_spent(&self) -> Option<&str> {
        self.warp_spent.as_deref()
    }
    /// Trace-only hover-change oracle: true when `(cursor-hit, focused,
    /// ffc-enabled)` differs from the last emitted row (or no row has been
    /// emitted yet). Pure comparison over already-captured values: no
    /// native reads, no policy input.
    pub(in super::super) fn hover_trace_changed(
        &self,
        hit: Option<&str>,
        focused: &str,
        ffc: bool,
    ) -> bool {
        self.last_hover_trace
            .as_ref()
            .is_none_or(|(prev_hit, prev_focused, prev_ffc)| {
                prev_hit.as_deref() != hit || prev_focused != focused || *prev_ffc != ffc
            })
    }
    /// Record the hover triple of an emitted row. Call only when a
    /// `world-apply` row is actually emitted, never on quiet ticks, so a
    /// changed hover keeps triggering until its row is on the trace.
    pub(in super::super) fn note_hover_traced(
        &mut self,
        hit: Option<String>,
        focused: String,
        ffc: bool,
    ) {
        self.last_hover_trace = Some((hit, focused, ffc));
    }
    // Reset the generation-scoped tables together.
    #[allow(dead_code)]
    fn clear_generation(&mut self) {
        self.attempted_members.clear();
        self.spent_focus.clear();
        self.spent_floats.clear();
        self.spent_views.clear();
        self.next_attempt_id = 0;
        self.spent_warps.clear();
        self.warp_spent = None;
    }
}

/// Event-driven in-flight focus target: the exact full native identity
/// (HWND plus PID plus process creation) plus the visible-membership
/// lifetime tag of the last accepted focus setter whose async activation
/// may still land. Set only on an accepted setter that does not prove
/// immediately, cleared on its landing, on any other foreground
/// supersession, on target lifetime end, on a newer accepted setter, and
/// on generation reset. Minimal transport state, never a policy input:
/// the core alone decides the target and every existing fullscreen,
/// game, lifetime, and at-most-once gate stays unchanged. A simultaneous
/// same-window user click landing on the same identity is accepted as an
/// indistinguishable tradeoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct InFlightFocus {
    pub(in super::super) token: String,
    pub(in super::super) key: WindowKey,
    pub(in super::super) tag: String,
    /// Originating one-shot focus request whose accepted setter armed this
    /// flight: joins the dispatch row (`focus_dispatch[].id`) to the later
    /// landing or clearing row (`inflight_events[].effect`; field name kept
    /// for trace compatibility).
    pub(in super::super) effect: String,
    /// Shared monotonic stamp of the arming setter's return (same `mono_ms`
    /// basis as the log rows): joins dispatch to landing without claiming
    /// the setter call itself took, or caused, the later arrival.
    pub(in super::super) set_mono_ms: u64,
}

/// One offline diff unit: freshness gate plus the at-most-once tables
/// behind [`apply_world_reply`]. Frame anti-fighting lives in the core
/// (attempt rows out, suppression in the next desire); this side keeps no
/// refusal memory. All maps stay bounded: [`Self::prune`] retains entries
/// against the current reply and baseline every pass, and
/// [`Self::reset_generation`] clears generation-scoped state.
/// (Native workspace lifecycle needs no table: the core owns logical
/// workspaces outright, so the adapter never creates or removes them.)
#[derive(Debug)]
pub(in super::super) struct HostDiff {
    pub(in super::super) gate: DiffGate,
    pub(in super::super) effects: DispatchFences,
    pub(in super::super) in_flight: Option<InFlightFocus>,
    /// Drained `EVENT_SYSTEM_FOREGROUND` HWNDs awaiting resolution at the
    /// next apply entry, in delivery order. The owner loop drains hook
    /// callbacks before every apply and no message pump runs between that
    /// drain and the focus setter, so every entry here strictly predates
    /// the pass's setter: a stale queued edge can never be processed
    /// against a newer in-flight. Consumed (taken) at each apply entry,
    /// cleared on generation reset and on every accepted focus setter.
    pub(in super::super) pending_foreground: Vec<u64>,
    /// Trace-only delivery/owner timestamps parallel to
    /// `pending_foreground`, in the same delivery order (joined by index,
    /// tolerating a shorter sidecar). Capped at
    /// [`MAX_PENDING_FOREGROUND_META`]; excess folds into
    /// `pending_foreground_omitted`. Diagnostic only: resolution matches on
    /// live identity plus lifetime, never on these stamps.
    pub(in super::super) pending_foreground_meta: Vec<super::super::observe::ForegroundEdgeMeta>,
    /// Drained foreground edges whose metadata exceeded the sidecar cap:
    /// honest omission, never a silent loss (the production
    /// `pending_foreground` HWNDs above still resolve).
    pub(in super::super) pending_foreground_omitted: u64,
    /// Trace-only in-flight clearing rows recorded where no [`ApplyStats`]
    /// is in scope (generation reset): drained into the next pass's stats
    /// at apply entry. Bounded with honest omission folded into the pass
    /// total there.
    pub(in super::super) inflight_stash: Vec<InFlightEventDiag>,
    pub(in super::super) inflight_stash_omitted: u64,
    /// Latest-wins visibility evidence per window lifetime, produced by
    /// this apply pass and drained into the next report by the owner.
    /// Only target-matching live readbacks enter: a mismatched read is no
    /// verdict and must hold, never latch a failure.
    pub(super) pending_visibility: BTreeMap<String, VisibilityAttempt>,
    /// Durable at-most-once visibility decisions per window lifetime. An
    /// unchanged `(target, revision)` tuple redelivers the original row and
    /// never reaches a native setter again; only a new target/revision
    /// authorizes a new write. Cleared on generation reset.
    pub(super) visibility_writes: BTreeMap<String, VisibilityAttempt>,
    /// Durable at-most-once focus decisions per request id. Exact
    /// `(id, target, revision)` tuples redeliver; a reused id with a new
    /// tuple replaces the old record. Cleared on generation reset.
    pub(super) focus_records: BTreeMap<String, FocusFeedback>,
    /// Focus feedback produced this apply pass, drained by the owner into
    /// the sequencer for the next report.
    pub(super) pending_focus: BTreeMap<String, FocusFeedback>,
    /// One-shot desktop-exception authority for exactly this apply pass:
    /// the owner arms it only when the latest accepted command is one of
    /// the five explicit workspace-selection variants and the reply's
    /// retained explicit focus request is that command's exact outcome.
    /// Consumed at apply entry; observation ticks and every other command
    /// leave it false.
    pub(super) selection_focus_authority: bool,
    /// Durable at-most-once state writes per `(lifetime, property)`. An
    /// unchanged `(value, command_seq)` redelivers the stored attempt with
    /// zero native calls, so a lost acknowledgement can never re-run a
    /// native write. A new value or command sequence replaces the record.
    /// Retained for departed lifetimes (bounded by windows ever toggled in
    /// the session) so an observation gap cannot re-run a write; cleared on
    /// generation reset.
    pub(super) state_writes: BTreeMap<(String, StateProperty), StateWriteRecord>,
    /// One-shot automatic maximize clears already applied, per
    /// `(lifetime, property, value)`: an automatic clear is at most once per
    /// tuple, and a later honest opposite non-automatic write re-arms it.
    pub(super) auto_clear_spent: BTreeSet<(String, StateProperty, bool)>,
    /// Latest-wins state attempts per `(lifetime, property)` produced by
    /// this apply pass, drained into the next report by the owner. Keyed by
    /// the property so a paired Fullscreen→Maximized publish keeps both.
    pub(super) pending_state: BTreeMap<(String, StateProperty), StateAttempt>,
    /// Last-persisted marker snapshot per lifetime. An absent-baseline
    /// desired row owns no native read, so only a proven publish of this
    /// exact storage proves nothing is owed; anything else holds the reply.
    /// Updated only on a successful publish and cleared on generation
    /// reset.
    pub(super) intent_persisted: HashMap<String, IntentStorage>,
}

/// Durable at-most-once record for one `(lifetime, property)` state slot.
#[derive(Debug, Clone)]
pub(super) struct StateWriteRecord {
    pub(super) value: bool,
    pub(super) command_seq: Option<u64>,
    pub(super) attempt: StateAttempt,
}

impl HostDiff {
    pub(in super::super) fn new(adapter: &str, generation: &str) -> Self {
        Self {
            gate: DiffGate {
                adapter: adapter.to_owned(),
                generation: generation.to_owned(),
                current_obs: 0,
                last_rev: 0,
                has_accepted: false,
            },
            effects: DispatchFences::default(),
            in_flight: None,
            pending_foreground: Vec::new(),
            pending_foreground_meta: Vec::new(),
            pending_foreground_omitted: 0,
            inflight_stash: Vec::new(),
            inflight_stash_omitted: 0,
            pending_visibility: BTreeMap::new(),
            visibility_writes: BTreeMap::new(),
            focus_records: BTreeMap::new(),
            pending_focus: BTreeMap::new(),
            selection_focus_authority: false,
            state_writes: BTreeMap::new(),
            auto_clear_spent: BTreeSet::new(),
            pending_state: BTreeMap::new(),
            intent_persisted: HashMap::new(),
        }
    }

    /// Last exact warp id spent in the current core generation, if any:
    /// the next report's `warpSpent`. `None` before any attempt and after
    /// a generation reset.
    pub(in super::super) fn warp_spent(&self) -> Option<String> {
        self.effects.warp_spent().map(str::to_owned)
    }

    /// Drain this pass's state attempts for the next report, ordered by
    /// lifetime and then property for deterministic correlation.
    pub(in super::super) fn take_state_attempts(&mut self) -> Vec<StateAttempt> {
        let mut rows: Vec<StateAttempt> = std::mem::take(&mut self.pending_state)
            .into_values()
            .collect();
        rows.sort_by(|a, b| {
            a.window
                .0
                .cmp(&b.window.0)
                .then_with(|| state_property_rank(a.property).cmp(&state_property_rank(b.property)))
        });
        rows
    }

    /// Arm the one-shot desktop exception for the next apply pass. The
    /// owner derives the bool from the accepted command variant plus the
    /// reply's exact explicit focus correlation; `apply` consumes it.
    pub(in super::super) fn arm_selection_focus(&mut self, authority: bool) {
        self.selection_focus_authority = authority;
    }

    /// Drain the latest target-matching visibility evidence for the next
    /// report. Entries are one per window lifetime; a newer pass replaces
    /// an older row for the same window.
    pub(in super::super) fn take_visibility_attempts(&mut self) -> Vec<VisibilityAttempt> {
        std::mem::take(&mut self.pending_visibility)
            .into_values()
            .collect()
    }

    /// Drain the focus feedback produced by this pass for the next report.
    /// One row per decided request id; latest pass wins.
    pub(in super::super) fn take_focus_feedback(&mut self) -> Vec<FocusFeedback> {
        std::mem::take(&mut self.pending_focus)
            .into_values()
            .collect()
    }

    /// Stash drained foreground HWNDs for the next apply entry, in delivery
    /// order. Called by the owner loop right after the hook-edge drain,
    /// before observation and apply run.
    #[allow(dead_code)]
    pub(in super::super) fn push_foreground_events(&mut self, hwnds: Vec<u64>) {
        self.pending_foreground.extend(hwnds);
    }

    /// Stash drained foreground edges with their delivery/owner timestamps
    /// for the next apply entry, in delivery order. The production drain
    /// calls this with the full pass detail; offline tests keep the
    /// HWND-only entry above. Metadata caps at
    /// [`MAX_PENDING_FOREGROUND_META`] with the excess counted, never
    /// silently dropped from the production queue. The sidecar stays
    /// prefix-aligned: once a gap opens (a drain without detail, a full
    /// sidecar, or an HWND mismatch) later detail never joins an earlier
    /// production HWND by index; the gap counts as honest omission and
    /// missing metadata reads as unknown at resolution, never a wrong
    /// stamp.
    #[allow(dead_code)]
    pub(in super::super) fn push_foreground_drain(
        &mut self,
        hwnds: Vec<u64>,
        meta: Vec<super::super::observe::ForegroundEdgeMeta>,
    ) {
        self.push_foreground_drain_traced(hwnds, meta, 0);
    }

    /// Traced drain entry carrying the upstream [`EdgeDrain`] detail-cap
    /// omission for the same pass (production only; tests use `0`). The
    /// production queue extends exactly as before; only the diagnostic
    /// prefix attaches. `upstream_omitted` never double-counts: the
    /// per-drain gap already covers it, so the increment takes the max.
    pub(in super::super) fn push_foreground_drain_traced(
        &mut self,
        hwnds: Vec<u64>,
        meta: Vec<super::super::observe::ForegroundEdgeMeta>,
        upstream_omitted: usize,
    ) {
        let hwnd_len = hwnds.len();
        let base_fg = self.pending_foreground.len();
        let base_meta = self.pending_foreground_meta.len();
        self.pending_foreground.extend(hwnds);
        let mut attached = 0usize;
        if base_fg == base_meta {
            let room = MAX_PENDING_FOREGROUND_META.saturating_sub(base_meta);
            for m in meta.iter().take(room) {
                if self.pending_foreground[base_fg + attached] != m.hwnd {
                    break;
                }
                self.pending_foreground_meta.push(m.clone());
                attached += 1;
            }
        }
        let gap_missing = hwnd_len.saturating_sub(meta.len()).max(upstream_omitted);
        let cap_missing = meta.len().saturating_sub(attached);
        self.pending_foreground_omitted = self
            .pending_foreground_omitted
            .saturating_add(gap_missing.saturating_add(cap_missing) as u64);
    }

    /// Generation reset: new core namespace clears operation-scoped tables
    /// (reused operation ids must never inherit spent/ambiguous/applied
    /// state). The caller re-derives the watermark from the new bootstrap.
    #[allow(dead_code)]
    pub(in super::super) fn reset_generation(&mut self, generation: &str) {
        self.gate.reset_generation(generation);
        self.effects.clear_generation();
        if let Some(flight) = self.in_flight.take() {
            // No ApplyStats in scope here: stash the clearing cause for the
            // next pass's stats so the reset never loses the flight's end.
            // No `ops` here, so no GUI read: `gui` stays `None`.
            let row = InFlightEventDiag {
                token: flight.token,
                effect: flight.effect,
                cause: "reset-generation",
                edge_event_ms: None,
                edge_queued_mono_ms: None,
                edge_drain_mono_ms: None,
                resolve_mono_ms: super::super::trace::log_mono_ms(),
                gui: None,
                hwnd: Some(flight.key.hwnd),
                pid: Some(flight.key.pid),
                creation: Some(flight.key.creation),
            };
            if self.inflight_stash.len() < MAX_INFLIGHT_DIAG {
                self.inflight_stash.push(row);
            } else {
                self.inflight_stash_omitted = self.inflight_stash_omitted.saturating_add(1);
            }
        }
        self.pending_foreground.clear();
        self.pending_foreground_meta.clear();
        self.pending_foreground_omitted = 0;
        self.visibility_writes.clear();
        self.focus_records.clear();
        self.pending_visibility.clear();
        self.pending_focus.clear();
        self.state_writes.clear();
        self.auto_clear_spent.clear();
        self.pending_state.clear();
        self.intent_persisted.clear();
    }

    /// Bound every table against the current reply and baseline: spent and
    /// attempted entries survive only for operation ids the reply still
    /// carries. Attempted membership survives on the live operation alone:
    /// pruning against the fresh baseline would erase the at-most-once
    /// dispatch fence across observation gaps (unreadable/incomplete
    /// inventory) and acknowledgement loss, allowing a possibly-executed
    /// write to repeat. Departed lifetimes retire with the operation id
    /// (the core forgets them on close when the reply drops the transfer).
    ///
    /// State tables prune against the union of the fresh baseline and the
    /// reply's listed lifetimes. A listed lifetime that publishes no state
    /// target for a property drops that `(lifetime, property)` write record,
    /// so a later target at a higher revision performs a fresh native write
    /// instead of redelivering an inert revision forever. A live lifetime
    /// with no row at all (whole-window absence, an observation gap) keeps
    /// its records: absence is never proof a possibly-executed write did not
    /// run. The automatic-clear latch follows the same policy against the
    /// automatic targets alone. Authority is not a prune input: a Hold or
    /// Untouched row still publishes the property and protects its record.
    pub(super) fn prune(&mut self, reply: &WorldReplyV4, fresh: &FreshHost) {
        let mut live_ops: HashSet<&str> = HashSet::new();
        if let Some(request) = reply.focus_request.as_ref() {
            live_ops.insert(request.id.as_str());
        }
        for transfer in &reply.transfers {
            live_ops.insert(transfer.operation_id.as_str());
        }
        for row in &reply.windows {
            if let Some(op) = row.frame_operation.as_deref()
                && !op.is_empty()
            {
                live_ops.insert(op);
            }
        }
        self.effects
            .spent_focus
            .retain(|id| live_ops.contains(id.as_str()));
        self.effects
            .spent_floats
            .retain(|op| live_ops.contains(op.as_str()));
        self.effects
            .spent_views
            .retain(|op| live_ops.contains(op.as_str()));
        self.effects
            .attempted_members
            .retain(|key| live_ops.contains(key.0.as_str()));
        let live_windows: HashSet<&str> = reply
            .windows
            .iter()
            .map(|row| row.lifetime.0.as_str())
            .collect();
        self.visibility_writes
            .retain(|token, _| live_windows.contains(token.as_str()));
        let live_focus = reply
            .focus_request
            .as_ref()
            .map(|request| request.id.as_str());
        self.focus_records
            .retain(|id, _| live_focus == Some(id.as_str()));
        // State records outlive a whole-window observation gap but never a
        // departed lifetime, and a listed lifetime's published property set
        // is the exact re-arm boundary: a property that disappeared from the
        // row retires its record so a re-issued target writes natively.
        let mut live_state_tokens: HashSet<&str> =
            fresh.baseline.keys().map(String::as_str).collect();
        live_state_tokens.extend(reply.windows.iter().map(|row| row.lifetime.0.as_str()));
        let mut listed_props: HashMap<&str, HashSet<StateProperty>> = HashMap::new();
        let mut listed_auto: HashMap<&str, HashSet<(StateProperty, bool)>> = HashMap::new();
        for row in &reply.windows {
            let token = row.lifetime.0.as_str();
            let props = listed_props.entry(token).or_default();
            let autos = listed_auto.entry(token).or_default();
            for target in &row.state {
                props.insert(target.property);
                if target.automatic_clear {
                    autos.insert((target.property, target.value));
                }
            }
        }
        self.state_writes.retain(|(token, property), _| {
            live_state_tokens.contains(token.as_str())
                && listed_props
                    .get(token.as_str())
                    .is_none_or(|props| props.contains(property))
        });
        self.auto_clear_spent.retain(|(token, property, value)| {
            live_state_tokens.contains(token.as_str())
                && listed_auto
                    .get(token.as_str())
                    .is_none_or(|targets| targets.contains(&(*property, *value)))
        });
        live_state_tokens.extend(reply.intent_desired.iter().map(|row| row.win.0.as_str()));
        self.intent_persisted
            .retain(|token, _| live_state_tokens.contains(token.as_str()));
    }
}

/// Honest outcome of one diff pass. `partial` is true when at least one
/// write landed while at least one row held: never atomic.
/// `migration_total`/`migration_proven` bound the migration membership
/// phase per pass (members carried vs members proven at the actuation
/// gates): the deferred target/refill views actuate only after every
/// member proves, so a stuck migration reads as proven < total with
/// held > 0 instead of silent zero-write ambiguity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in super::super) struct ApplyStats {
    pub(in super::super) geometry_writes: usize,
    pub(in super::super) membership_writes: usize,
    pub(in super::super) view_writes: usize,
    pub(in super::super) creations: usize,
    pub(in super::super) removals: usize,
    pub(in super::super) effects: usize,
    /// Mechanical cursor warps actually dispatched this pass (no-op
    /// already-there skips and duplicate-observation skips count nothing).
    pub(in super::super) cursor_warps: usize,
    pub(in super::super) held: usize,
    pub(in super::super) migration_total: usize,
    pub(in super::super) migration_proven: usize,
    /// Staged workspace-switch phases dispatched this pass: arrival reveals
    /// that proved ready, arrival-ready focuses dispatched, and departure
    /// hides that completed with view proof. Observability only; the
    /// at-most-once fences live in [`DispatchFences`].
    pub(in super::super) staged_reveals: usize,
    pub(in super::super) staged_focus: usize,
    pub(in super::super) staged_hides: usize,
    pub(in super::super) stopped_mid_apply: bool,
    pub(in super::super) partial: bool,
    /// Trace-only per-effect focus dispatch rows (see [`FocusDispatchDiag`]).
    /// Bounded to [`MAX_FOCUS_DIAG`] entries in reply order.
    pub(in super::super) focus_dispatch: Vec<FocusDispatchDiag>,
    /// Trace-only in-flight clearing/landing rows (see [`InFlightEventDiag`]):
    /// why each remembered focus flight ended this pass. Bounded to
    /// [`MAX_INFLIGHT_DIAG`] entries; the unbounded total rides
    /// `inflight_total` below so the tick diag reports an honest omitted
    /// count past the cap.
    pub(in super::super) inflight_events: Vec<InFlightEventDiag>,
    /// Trace-only count of every in-flight clearing attribution this pass,
    /// including rows past the [`MAX_INFLIGHT_DIAG`] storage cap.
    pub(in super::super) inflight_total: usize,
    /// Trace-only count of drained foreground edges whose metadata exceeded
    /// the [`MAX_PENDING_FOREGROUND_META`] sidecar cap this pass (drained
    /// from the HostDiff counter at apply entry, same point the pending
    /// queue itself is taken). The production `pending_foreground` HWNDs
    /// still resolve; only this diagnostic sidecar folds.
    pub(in super::super) foreground_meta_omitted: u64,
    /// Trace-only executed visibility posts this pass (see
    /// [`crate::product_hide::sys::VisibilityPostDiag`]): the actual host
    /// API that ran per hide/reveal post, in execution order. Bounded to
    /// [`MAX_VISIBILITY_DIAG`] entries; the unbounded total rides
    /// `visibility_total` below so the tick diag reports an honest
    /// omitted count past the cap. Empty unless trace is armed; arrivals
    /// still prove only through the visibility readback, never these rows.
    pub(in super::super) visibility_posts: Vec<crate::product_hide::sys::VisibilityPostDiag>,
    /// Trace-only count of every executed visibility post this pass,
    /// including rows past the [`MAX_VISIBILITY_DIAG`] storage cap.
    pub(in super::super) visibility_total: usize,
    /// Trace-only shared batch attribution this pass: one join note
    /// per batch phase (in batch order) for the posts whose rows
    /// carry `poll_outcome: "batch"`. The shared wait is counted
    /// here once, never stamped onto per-row poll fields. Ranges
    /// are offset to pass-stream ordinals at drain time.
    pub(in super::super) visibility_batch_polls: Vec<crate::product_hide::sys::BatchPollNote>,
    /// Trace-only summed bulk ledger time of this pass's batch
    /// phases, counted once at batch level (per-row `ledger_ms`
    /// stays zero for batch posts).
    pub(in super::super) visibility_batch_ledger_ms: u64,
    /// Trace-only all-show post boundary: the latest accepted show
    /// `ret_mono_ms` across the drained post rows (`hide == false` with a
    /// posted verdict) this pass. `None` when no show posted (empty arrival,
    /// fully held, or hides-only): never fabricated. Hides alone and
    /// refused shows never stamp this; per-row `posted` verdicts stay
    /// authoritative. Clock-only trace data riding the existing rows; no
    /// new native query.
    pub(in super::super) show_posts_done_mono_ms: Option<u64>,
    /// Trace-only pre-focus all-arrivals-visible proof time: owner-clock
    /// stamp immediately after the existing `staged_arrival_ready` fresh
    /// re-reads prove all required arrivals visible (staged lane only).
    /// `None` on the current-order path (no pre-focus arrival gate) and on
    /// empty targets (no arrival means no authority): never fabricated.
    /// The post-apply homing map (`receipt_homing` at `receipt_proof_mono_ms`)
    /// is the current-order equivalent arrival proof. Clock-only; the
    /// proof itself is the unchanged existing re-reads.
    pub(in super::super) arrivals_visible_mono_ms: Option<u64>,
    /// Trace-only departure-hidden proof time: owner-clock stamp immediately
    /// after an existing successful view `read_view` proof (single-shot
    /// switch, staged hide, migration/follow views). `None` when no view
    /// proof completed this pass. Clock-only alongside the existing proof;
    /// the setter boolean never decides.
    pub(in super::super) departures_hidden_mono_ms: Option<u64>,
    /// Trace-only post-apply arrival map: fresh homing proven by the
    /// existing `receipt_updates` read, captured before merged applied
    /// transfers (fresh-only). Triples `(token, output, view)`, sorted and
    /// bounded; empty means zero fresh arrival proof, never an echo.
    pub(in super::super) receipt_homing: Vec<(String, String, String)>,
    /// Trace-only count of every fresh proven homing entry this pass,
    /// including rows past the cap.
    pub(in super::super) receipt_homing_total: usize,
    /// Trace-only synchronous geometry setter rows this pass: one row per
    /// executed `set_outer` (`SetWindowPos`) call in `frame_write_inner`,
    /// with call/return stamps on the shared log `mono_ms` basis and the
    /// microsecond call duration. Bounded to [`MAX_FRAME_POST_DIAG`]
    /// entries; the unbounded total rides `frame_post_total` below so the
    /// tick diag reports an honest omitted count past the cap. Empty
    /// unless trace is armed; the setter verdict never proves arrival.
    pub(in super::super) frame_posts: Vec<FramePostDiag>,
    /// Trace-only count of every executed geometry setter call this pass,
    /// including rows past the [`MAX_FRAME_POST_DIAG`] storage cap.
    pub(in super::super) frame_post_total: usize,
}

impl ApplyStats {
    /// Trace-only in-flight clearing attribution: counts every clearing in
    /// `inflight_total` and retains only the first [`MAX_INFLIGHT_DIAG`]
    /// rows. Never a policy input: the flight already ended before this
    /// records why.
    pub(in super::super) fn note_inflight(&mut self, row: InFlightEventDiag) {
        self.inflight_total = self.inflight_total.saturating_add(1);
        if self.inflight_events.len() < MAX_INFLIGHT_DIAG {
            self.inflight_events.push(row);
        }
    }

    /// Trace-only executed visibility post: counts every post in
    /// `visibility_total` and retains only the first
    /// [`MAX_VISIBILITY_DIAG`] rows. Never a policy input: the post
    /// already ran before this records which host API executed.
    pub(in super::super) fn note_visibility_post(
        &mut self,
        row: crate::product_hide::sys::VisibilityPostDiag,
    ) {
        self.visibility_total = self.visibility_total.saturating_add(1);
        if self.visibility_posts.len() < MAX_VISIBILITY_DIAG {
            self.visibility_posts.push(row);
        }
    }

    /// Trace-only executed geometry setter: counts every call in
    /// `frame_post_total` and retains only the first
    /// [`MAX_FRAME_POST_DIAG`] rows. Never a policy input: the call
    /// already ran before this records its stamps.
    pub(in super::super) fn note_frame_post(&mut self, row: FramePostDiag) {
        self.frame_post_total = self.frame_post_total.saturating_add(1);
        if self.frame_posts.len() < MAX_FRAME_POST_DIAG {
            self.frame_posts.push(row);
        }
    }
}

/// Bound for retained executed-geometry-setter rows per pass. Production
/// writes themselves are never capped; only this diagnostic storage caps,
/// with the unbounded total above keeping the omission honest.
pub(in super::super) const MAX_FRAME_POST_DIAG: usize = 16;

/// Trace-only record of one executed synchronous geometry setter call
/// (`frame_write_inner`'s `set_outer`, the `SetWindowPos` with
/// `SWP_NOACTIVATE | SWP_NOZORDER`): the target HWND (the join key to
/// the pass's `FrameAttempt` rows), call/return stamps strictly around
/// the primitive on the shared log `mono_ms` basis, and the microsecond
/// call-to-return duration. Call-to-return alone never proves arrival;
/// the immediate readback does. Recorded only when the seam runs
/// trace-armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) struct FramePostDiag {
    pub(in super::super) hwnd: u64,
    pub(in super::super) call_mono_ms: u64,
    pub(in super::super) ret_mono_ms: u64,
    pub(in super::super) duration_us: u64,
}
