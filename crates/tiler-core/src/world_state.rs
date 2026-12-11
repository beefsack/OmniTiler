//! Internal native-state attempt settlement.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::intent_data::IntentData;
use crate::session::DomainKey;
use crate::world_attempts::{AttemptDisposition, PropertyAttempt, StateAttemptEvidence};
use crate::world_report::{
    AttemptOutcome, AuthorityScope, HeldWindowRow, RowDiagnostic, RowDiagnosticKind,
    RowDiagnosticLane, StateProperty, WindowFact,
};

pub(crate) const MAX_RETAINED_STATE_BINDINGS: usize = crate::world_report::MAX_WORLD_FACTS * 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedStateTarget {
    pub(crate) window: WindowId,
    pub(crate) property: StateProperty,
    pub(crate) value: bool,
    pub(crate) revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeStickyMeta {
    pub(crate) command_seq: Option<u64>,
    pub(crate) prior_saved: Option<IntentData>,
    pub(crate) prior_restored_sticky: Option<bool>,
    pub(crate) prior_restored_floats: bool,
    /// Pre-command live rule-only sticky origin snapshot (S3 D3), so a
    /// proven refusal restores the exact marker: ON refusal drops the
    /// marker its transition inserted, OFF/`ToggleFloat` refusal keeps
    /// it (the window is still sticky).
    pub(crate) prior_live_rule_only_sticky: bool,
    pub(crate) prior_float: bool,
    pub(crate) home: DomainKey,
    pub(crate) dest: DomainKey,
    pub(crate) requested: bool,
    /// Exact producer intent-desired payload: `Some(data)` saves the
    /// record, `None` clears the slot (live rule-only sticky-off, S3 D3).
    pub(crate) requested_save: Option<IntentData>,
    pub(crate) is_toggle_float_clear: bool,
    pub(crate) followup_done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedStateBinding {
    pub(crate) target: RetainedStateTarget,
    pub(crate) pending: Option<PropertyAttempt>,
    pub(crate) spent: bool,
    pub(crate) disposition: AttemptOutcome,
    /// Observation sequence that issued this binding (`WorldReportV4::
    /// observation_seq` at mint; internal, never a wire field). Observed
    /// convergence/supersession requires a strictly later report, so the
    /// capture that authorized the write can never prove its own outcome.
    pub(crate) issued_obs: u64,
    pub(crate) meta: StateBindingMeta,
}

/// One typed producer carrier per retained state binding. The five carriers
/// used to be independent `Option` fields, permitting impossible
/// multi-carrier states; the closed enum makes those unrepresentable.
/// `Unattributed` preserves the pre-existing legal manual/settlement-era
/// shape carrying no producer metadata (it never publishes a state target
/// and never enters a typed lane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StateBindingMeta {
    Sticky(NativeStickyMeta),
    Fullscreen(NativeFullscreenMeta),
    Maximize(NativeMaximizeMeta),
    Above(NativeAboveMeta),
    Clear(ClearProvenance),
    Unattributed,
}

impl RetainedStateBinding {
    pub(crate) fn sticky_meta(&self) -> Option<&NativeStickyMeta> {
        match &self.meta {
            StateBindingMeta::Sticky(meta) => Some(meta),
            _ => None,
        }
    }

    pub(crate) fn sticky_meta_mut(&mut self) -> Option<&mut NativeStickyMeta> {
        match &mut self.meta {
            StateBindingMeta::Sticky(meta) => Some(meta),
            _ => None,
        }
    }

    pub(crate) fn fullscreen_meta(&self) -> Option<&NativeFullscreenMeta> {
        match &self.meta {
            StateBindingMeta::Fullscreen(meta) => Some(meta),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn fullscreen_meta_mut(&mut self) -> Option<&mut NativeFullscreenMeta> {
        match &mut self.meta {
            StateBindingMeta::Fullscreen(meta) => Some(meta),
            _ => None,
        }
    }

    pub(crate) fn maximize_meta(&self) -> Option<&NativeMaximizeMeta> {
        match &self.meta {
            StateBindingMeta::Maximize(meta) => Some(meta),
            _ => None,
        }
    }

    pub(crate) fn above_meta(&self) -> Option<&NativeAboveMeta> {
        match &self.meta {
            StateBindingMeta::Above(meta) => Some(meta),
            _ => None,
        }
    }

    pub(crate) fn clear_meta(&self) -> Option<&ClearProvenance> {
        match &self.meta {
            StateBindingMeta::Clear(meta) => Some(meta),
            _ => None,
        }
    }
}

/// Retained directional maximize-clear continuation metadata stored on the
/// `(window, StateProperty::Maximized)` state binding (`target.value = false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectionalClearMeta {
    pub(crate) operation_id: String,
    pub(crate) command_seq: u64,
    pub(crate) direction: String,
    pub(crate) home: DomainKey,
    pub(crate) view: Option<String>,
    pub(crate) focus: String,
    /// True when the original subject routes float (floating or sticky);
    /// false for the tiled route.
    pub(crate) float_route: bool,
    /// Original same-axis mode for the tiled resume path.
    pub(crate) same_axis: crate::directional::SameAxisMove,
    pub(crate) ambiguous: bool,
}

/// Retained commandless born maximize-clear metadata stored on the
/// `(window, StateProperty::Maximized)` state binding (`target.value = false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BornClearMeta {
    pub(crate) operation_id: String,
    pub(crate) home: DomainKey,
    pub(crate) ambiguous: bool,
}

/// Provenance for maximize-to-false clear continuations on `retained_states`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClearProvenance {
    Directional(DirectionalClearMeta),
    Born(BornClearMeta),
}

/// Typed native fullscreen command-sequence carrier. Separate from
/// [`NativeStickyMeta`]: fullscreen production mints no intent saves and
/// performs no composed landing, so only the originating typed command
/// sequence (for publication) and the issuing home scope (for lifetime
/// isolation) are retained. The authorizing revision stays internal to
/// the retained target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeFullscreenMeta {
    pub(crate) command_seq: u64,
    pub(crate) home: DomainKey,
}

/// Typed native maximize command-sequence carrier. Separate from
/// [`NativeFullscreenMeta`]: only the originating typed command sequence,
/// the issuing home scope, and whether the authorizing command also clears
/// fullscreen (paired fullscreen replacement) are retained. The paired
/// flag lets publication require the exact matching fullscreen-false leg
/// (same command sequence and revision) while raw fullscreen stays true.
/// The authorizing revision stays internal to the retained target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeMaximizeMeta {
    pub(crate) command_seq: u64,
    pub(crate) home: DomainKey,
    pub(crate) clear_fullscreen: bool,
}

/// Commandless native above owner carrier. No command sequence:
/// acquisition is policy-driven, never an explicit command. Only the
/// issuing home scope is retained for lifetime isolation plus one
/// external-clear latch bit: external below or a cleared proven true
/// relinquishes ownership and blocks reacquisition until lifetime end or native
/// preowned-above reset. The authorizing revision stays internal to the
/// retained target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NativeAboveMeta {
    pub(crate) home: DomainKey,
    pub(crate) latched: bool,
}

#[must_use]
pub(crate) fn state_property_supported(
    capabilities: Option<&crate::connection::HostCapabilities>,
    property: StateProperty,
) -> bool {
    match capabilities {
        None => false,
        Some(capabilities) => match property {
            StateProperty::Fullscreen => capabilities.fullscreen,
            StateProperty::Maximized => capabilities.maximize,
            StateProperty::Sticky => capabilities.native_sticky,
            StateProperty::Above => capabilities.above,
        },
    }
}

#[must_use]
pub(crate) fn state_fact_value(
    fact: &crate::world_report::WindowFact,
    property: StateProperty,
) -> Option<bool> {
    match property {
        StateProperty::Fullscreen => fact.fullscreen,
        StateProperty::Maximized => fact.maximized,
        StateProperty::Sticky => fact.sticky,
        StateProperty::Above => fact.above,
    }
}

/// Shared scope precedence for unsupported state attempts, slice-based so
/// the legacy and v4 intakes cannot drift: carried valid window output,
/// carried held output, retained core home, retained session home. `None`
/// when unresolved: no invented scope.
pub(crate) fn state_offroute_scope_in(
    windows: &[WindowFact],
    held_windows: &[HeldWindowRow],
    members: &BTreeMap<WindowId, crate::world_members::MemberState>,
    mapping: &BTreeMap<String, Vec<String>>,
    displaced: &BTreeMap<String, crate::workspace_scope::DisplacedEntry>,
    layout: &crate::world_layout::WorldLayout,
    window: &WindowId,
) -> Option<OutputId> {
    if let Some(out) = windows
        .iter()
        .find(|fact| fact.window == *window)
        .and_then(|fact| fact.output.clone())
    {
        return Some(out);
    }
    if let Some(out) = held_windows
        .iter()
        .find(|held| held.window == *window)
        .and_then(|held| held.output.clone())
    {
        return Some(out);
    }
    if let Some(home) = crate::world_members::core_homing_in(members, mapping, displaced, window) {
        return Some(home.output);
    }
    layout.retained_home_any(window)
}

/// Shared typed diagnostic for one unsupported state attempt: `None` when
/// the scope is unresolvable, so callers emit nothing and never fabricate
/// a scope. Preserves input order at the call site; never a held row.
pub(crate) fn state_offroute_diagnostic_in(
    windows: &[WindowFact],
    held_windows: &[HeldWindowRow],
    members: &BTreeMap<WindowId, crate::world_members::MemberState>,
    mapping: &BTreeMap<String, Vec<String>>,
    displaced: &BTreeMap<String, crate::workspace_scope::DisplacedEntry>,
    layout: &crate::world_layout::WorldLayout,
    window: &WindowId,
) -> Option<RowDiagnostic> {
    state_offroute_scope_in(
        windows,
        held_windows,
        members,
        mapping,
        displaced,
        layout,
        window,
    )
    .map(|output| RowDiagnostic {
        scope: AuthorityScope::Output(output),
        row: RowDiagnosticLane::Attempt,
        id: Some(window.0.clone()),
        kind: RowDiagnosticKind::ConflictingFact,
    })
}

impl WorldTransaction<'_> {
    /// Pending unattempted native fullscreen entry: an unspent retained
    /// `Fullscreen=true` binding with no observed attempt yet. While one
    /// is outstanding, the core-composed overlay withholds every frame
    /// write, so a queued native entry never shares a reply with an
    /// overlay or restore write. After the attempt is observed, the first
    /// readable exit releases the overlay with no fullscreen retry.
    pub(crate) fn fullscreen_entry_pending(&self, window: &WindowId) -> bool {
        self.world
            .settlement
            .retained_states
            .get(&(window.clone(), StateProperty::Fullscreen))
            .is_some_and(|binding| {
                !binding.spent
                    && binding.pending.is_none()
                    && binding.target.value
                    && matches!(binding.meta, StateBindingMeta::Fullscreen(_))
            })
    }

    /// Shared composed-frame gate while a native fullscreen entry pends
    /// (unattempted): no composed frame write shares a reply with the
    /// queued native entry. Covers the tiled overlay/base write, the
    /// float restore token, and max-off bit removal; the queued native
    /// entry itself still publishes, and raw-true/raw-exit withholding is
    /// unchanged.
    pub(crate) fn composed_frame_gated(&self, window: &WindowId) -> bool {
        !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
            && self.world.runtime.composed_maximized.contains(window)
            && self.fullscreen_entry_pending(window)
    }

    /// Policy hook for the shared engine: a terminal attempt verdict
    /// (applied or proven refusal) is never reclassified from a later
    /// attempt row. This fences attempt classification only, not
    /// observed-state convergence: R1/R2, including a `RefusedProven`
    /// Above release whose native value later reads false, may promote the
    /// disposition without rewriting the retained attempt evidence.
    /// Continuations that need the retained row read it from
    /// `retained_states` directly.
    pub(crate) fn state_binding_terminal(&self, key: &(WindowId, StateProperty)) -> bool {
        self.world
            .settlement
            .retained_states
            .get(key)
            .is_some_and(|binding| {
                matches!(
                    binding.disposition,
                    AttemptOutcome::Applied | AttemptOutcome::RefusedProven
                )
            })
    }

    /// Native-state verdict policy. Readability stays here: incomplete
    /// inventory, gesture, minimize, held/excluded subjects and unreadable
    /// domains deny current-state proof, while the raw attempt still latches
    /// first at intake. An accepted setter alone never proves completion.
    pub(crate) fn classify_state_attempt(
        &self,
        target: &RetainedStateTarget,
        pending: &StateAttemptEvidence,
    ) -> AttemptOutcome {
        let current = self.state_readable_value(&target.window, target.property);
        match pending.disposition {
            AttemptDisposition::Refused => match (pending.pre, pending.post, current) {
                (Some(pre), Some(post), Some(current))
                    if pre == post && pre != target.value && current == pre =>
                {
                    AttemptOutcome::RefusedProven
                }
                _ => AttemptOutcome::PossiblyExecuted,
            },
            AttemptDisposition::Accepted => match (pending.post, current) {
                (Some(post), Some(current)) if post == target.value && current == target.value => {
                    AttemptOutcome::Applied
                }
                _ => AttemptOutcome::PossiblyExecuted,
            },
            AttemptDisposition::Threw => AttemptOutcome::PossiblyExecuted,
        }
    }

    /// Observed-target convergence and external supersession for retained
    /// state bindings, independently of recovery epochs and retry counters. Runs
    /// after exact attempt classification, so a fresh correlated verdict
    /// keeps precedence. Only a spent binding with exact state evidence and
    /// a strictly newer complete readable report participates:
    /// - R1: `PossiblyExecuted` promotes to `Applied` when the observed
    ///   property equals the target, regardless of a lagging/missing post.
    ///   Sticky then runs its ordinary two-phase followup; Above keeps the
    ///   binding as owned state.
    /// - R2: `RefusedProven` explicit rows retire once inert (sticky only
    ///   after its followup completed), and `PossiblyExecuted` rows whose
    ///   call preimage already equalled the target retire when the host
    ///   later reads the other value (external supersession). A refused
    ///   Above release instead converges to `Applied` once the host reads
    ///   the refused false target, so the policy lane's normal
    ///   latch-before-reacquire ordering still decides any resume.
    ///
    /// No native write is issued from either rule. Clear continuations and
    /// latched Above rows are excluded.
    pub(crate) fn converge_state_bindings(&mut self) {
        let obs = self.world.staged.observation.observation_seq;
        let keys: Vec<(WindowId, StateProperty)> = self
            .world
            .settlement
            .retained_states
            .keys()
            .cloned()
            .collect();
        for key in keys {
            let (
                window,
                property,
                value,
                disposition,
                pre,
                clear_lane,
                sticky_followup_done,
                above_latched,
            ) = {
                let Some(binding) = self.world.settlement.retained_states.get(&key) else {
                    continue;
                };
                if !binding.spent || binding.issued_obs >= obs {
                    continue;
                }
                if !matches!(
                    binding.disposition,
                    AttemptOutcome::PossiblyExecuted | AttemptOutcome::RefusedProven
                ) {
                    continue;
                }
                // Exact state evidence only: a refusal/execution verdict is
                // never inferred from a foreign attempt arm.
                let Some(evidence) = binding.pending.as_ref().and_then(PropertyAttempt::as_state)
                else {
                    continue;
                };
                let clear_lane = matches!(binding.meta, StateBindingMeta::Clear(_));
                let sticky_followup_done = match &binding.meta {
                    StateBindingMeta::Sticky(meta) => meta.followup_done,
                    _ => true,
                };
                let above_latched = binding.above_meta().is_some_and(|meta| meta.latched);
                (
                    binding.target.window.clone(),
                    binding.target.property,
                    binding.target.value,
                    binding.disposition,
                    evidence.pre,
                    clear_lane,
                    sticky_followup_done,
                    above_latched,
                )
            };
            if clear_lane {
                continue;
            }
            // Reuse the exact same readability/exclusion gates as attempt
            // proof: complete inventory, no gesture barrier, readable
            // non-minimized non-held non-excluded subject.
            let Some(current) = self.state_readable_value(&window, property) else {
                continue;
            };
            match disposition {
                AttemptOutcome::PossiblyExecuted => {
                    if current == value {
                        if let Some(binding) = self.world.settlement.retained_states.get_mut(&key) {
                            binding.disposition = AttemptOutcome::Applied;
                        }
                    } else if property != StateProperty::Above && pre == Some(value) {
                        // The retained call preimage already equalled the
                        // target: the host now reading the other value is
                        // newer external input, not our unknown write.
                        self.world.settlement.retained_states.remove(&key);
                    }
                }
                AttemptOutcome::RefusedProven => match property {
                    StateProperty::Fullscreen | StateProperty::Maximized => {
                        self.world.settlement.retained_states.remove(&key);
                    }
                    StateProperty::Sticky if sticky_followup_done => {
                        self.world.settlement.retained_states.remove(&key);
                    }
                    StateProperty::Above if !above_latched && !value && !current => {
                        if let Some(binding) = self.world.settlement.retained_states.get_mut(&key) {
                            binding.disposition = AttemptOutcome::Applied;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn state_readable_value(&self, window: &WindowId, property: StateProperty) -> Option<bool> {
        if !self.world.staged.observation.inventory_complete || self.world.staged.gesture_barrier {
            return None;
        }
        let fact = self.world.staged.facts.get(window)?;
        if fact.minimized == Some(true) {
            return None;
        }
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return None;
        }
        let homing = self.staged_homing(window)?;
        let readable = self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == homing && domain.readable);
        if !readable {
            return None;
        }
        state_fact_value(fact, property)
    }

    pub(crate) fn prune_state_bindings(&mut self) {
        // Lifetime presence reads the staged raw capture, never the
        // classified facts alone: only own-process subjects are dropped
        // from classification, while safety-excluded facts stay classified
        // but ineligible. Both stay lifetime evidence here.
        let observation = &self.world.staged.observation;
        if !observation.closed.is_empty() {
            let closed: BTreeSet<WindowId> = observation.closed.iter().cloned().collect();
            self.world
                .settlement
                .retained_states
                .retain(|(window, _), _| !closed.contains(window));
            self.world
                .settlement
                .above_recovery_retries
                .retain(|window, _| !closed.contains(window));
        }
        let own: BTreeSet<WindowId> = match (
            self.connection
                .application_identity()
                .and_then(|identity| identity.process_id.clone()),
            self.connection.capabilities(),
        ) {
            (Some(own), Some(caps))
                if !caps
                    .unavailable_facts
                    .contains(&crate::connection::FactName::ProcessId) =>
            {
                observation
                    .raw_windows
                    .iter()
                    .filter(|fact| fact.process_id.as_deref() == Some(own.as_str()))
                    .map(|fact| fact.window.clone())
                    .collect()
            }
            _ => BTreeSet::new(),
        };
        if !own.is_empty() {
            self.world
                .settlement
                .retained_states
                .retain(|(window, _), _| !own.contains(window));
            self.world
                .settlement
                .above_recovery_retries
                .retain(|window, _| !own.contains(window));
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
        self.world
            .settlement
            .above_recovery_retries
            .retain(|window, _| live.contains(window) || held.contains(window));
        let excluded = self.world.staged.excluded.clone();
        let known: BTreeSet<WindowId> = self
            .world
            .settlement
            .retained_states
            .keys()
            .map(|(window, _)| window.clone())
            .filter(|window| {
                self.world.engine_knows_window_any(window)
                    || self.world.workspace.members.contains_key(window)
            })
            .collect();
        self.world
            .settlement
            .retained_states
            .retain(|(window, _), _| {
                live.contains(window)
                    || held.contains(window)
                    || excluded.contains(window)
                    || known.contains(window)
            });
    }
}
