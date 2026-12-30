//! Shared read-only stage classifier for v4 census, initial accepted
//! staging, and classification-only restage.

use std::collections::{BTreeMap, BTreeSet};

use crate::app_rules::AppRules;
use crate::connection::{FactName, HostCapabilities, NativeSelectorScope};
use crate::directional::{OutputId, WindowId};
use crate::intent_data::IntentData;
use crate::session::DomainKey;
use crate::size_hints::FixedSizePredicate;
use crate::window_classify::{ClassifiedWindow, ClassifyInput, classify_window};
use crate::workspace_scope::DisplacedEntry;
use crate::world_attempts::PropertyAttempt;
use crate::world_connection_state::WorldConnectionState;
use crate::world_engine::{ExcludedIntent, RetainedFloat, WorldState};
use crate::world_layout::WorldLayout;
use crate::world_members::MemberState;
use crate::world_report::{
    AttemptLaneV4, AuthorityScope, HeldAttemptRow, HeldNativeRow, HeldScreenRow, HeldWindowRow,
    PresentationRowV4, RowDiagnostic, RowDiagnosticLane, ScreenReport, StateAttempt, StateProperty,
    WindowFact,
};
use crate::world_state::{state_offroute_diagnostic_in, state_property_supported};

/// Narrow immutable classification context borrowing only connection policy and
/// retained world ownership needed to classify staged rows.
pub(crate) struct StageClassificationContext<'a> {
    pub(crate) capabilities: Option<&'a HostCapabilities>,
    pub(crate) app_rules: &'a AppRules,
    pub(crate) explicit_unfloat: Option<&'a WindowId>,
    pub(crate) own_process_id: Option<&'a str>,
    pub(crate) fixed_predicate: FixedSizePredicate,
    pub(crate) layout: &'a WorldLayout,
    pub(crate) members: &'a BTreeMap<WindowId, MemberState>,
    pub(crate) mapping: &'a BTreeMap<String, Vec<String>>,
    pub(crate) displaced: &'a BTreeMap<String, DisplacedEntry>,
    pub(crate) excluded_intent: &'a BTreeMap<WindowId, ExcludedIntent>,
    pub(crate) pending_intent: &'a BTreeMap<WindowId, IntentData>,
    pub(crate) intent_conflicts: &'a BTreeSet<WindowId>,
    pub(crate) retained_floats: &'a [RetainedFloat],
    pub(crate) restored_floats: &'a BTreeSet<WindowId>,
    pub(crate) restored_sticky: &'a BTreeMap<WindowId, bool>,
    live_rule_only_sticky: &'a BTreeSet<WindowId>,
    pub(crate) prior_homing: &'a BTreeMap<WindowId, DomainKey>,
}

impl<'a> StageClassificationContext<'a> {
    #[must_use]
    pub(crate) fn new(connection: &'a WorldConnectionState, world: &'a WorldState) -> Self {
        Self {
            capabilities: connection.capabilities(),
            app_rules: connection.app_rules_setting(),
            explicit_unfloat: None,
            own_process_id: connection
                .application_identity()
                .and_then(|identity| identity.process_id.as_deref()),
            fixed_predicate: connection.fixed_size_predicate_setting(),
            layout: &world.layout,
            members: &world.workspace.members,
            mapping: &world.workspace.mapping,
            displaced: &world.workspace.displaced,
            excluded_intent: &world.intent.excluded_intent,
            pending_intent: &world.intent.pending_intent,
            intent_conflicts: &world.intent.intent_conflicts,
            retained_floats: world.settlement.retained_floats.as_slice(),
            restored_floats: &world.intent.restored_floats,
            restored_sticky: &world.intent.restored_sticky,
            live_rule_only_sticky: &world.intent.live_rule_only_sticky,
            prior_homing: &world.staged.homing,
        }
    }
}

impl ClassifiedWindow {
    /// Preserve the admitted rule-only float through a healthy native pin.
    /// This is not a semantic sticky import and cannot relax a fact hold.
    pub(crate) fn keep_adopted_rule_float(&mut self) {
        self.floating = true;
        self.fixed_auto = false;
        self.fixed_suppress = false;
        self.retained_tile_pin = false;
    }
}

/// Source of state-attempt rows for offroute diagnostics: initial effective
/// report rows vs already-normalized observation attempts on restage.
pub(crate) enum StateAttemptSource<'a> {
    Report(&'a [StateAttempt]),
    Normalized(&'a [PropertyAttempt]),
}

/// Borrowed stable inputs for one read-only stage classification pass.
pub(crate) struct StageClassificationInput<'a> {
    pub(crate) windows: &'a [WindowFact],
    pub(crate) closed: &'a [WindowId],
    /// Incoming report's valid screens and host primary designation,
    /// borrowed from the same capture as `windows`. Primary-only
    /// sticky-null relaxation proves its primary from these lanes, never
    /// from the previously staged capture.
    pub(crate) screens: &'a [ScreenReport],
    pub(crate) primary_output: Option<&'a OutputId>,
    pub(crate) held_screens: &'a [HeldScreenRow],
    pub(crate) held_windows: &'a [HeldWindowRow],
    pub(crate) held_native: &'a [HeldNativeRow],
    pub(crate) held_attempts: &'a [HeldAttemptRow],
    pub(crate) presentation: Option<&'a PresentationRowV4>,
    pub(crate) state_attempts: StateAttemptSource<'a>,
}

/// Derived classification, diagnostics, and index carriers produced by
/// [`classify_stage`].
pub(crate) struct StageDerived {
    pub(crate) held_window_diagnostics: Vec<Option<RowDiagnostic>>,
    pub(crate) diagnostics: Vec<RowDiagnostic>,
    pub(crate) excluded: BTreeSet<WindowId>,
    pub(crate) fact_output: BTreeMap<WindowId, Option<OutputId>>,
    pub(crate) facts: BTreeMap<WindowId, WindowFact>,
    pub(crate) derived: BTreeMap<WindowId, ClassifiedWindow>,
    pub(crate) has_rule_floats: bool,
    pub(crate) closes: BTreeSet<WindowId>,
}

/// One native identity field for app-rule lookup: present and not
/// declared unavailable, never aliased from another field.
fn identity_field<'v>(
    unavailable: &[FactName],
    name: FactName,
    value: &'v Option<String>,
) -> Option<&'v str> {
    if unavailable.contains(&name) {
        None
    } else {
        value.as_deref()
    }
}

fn resolve_held_window_diagnostic(
    ctx: &StageClassificationContext<'_>,
    held: &HeldWindowRow,
) -> Option<RowDiagnostic> {
    let scope = match &held.output {
        Some(out) => Some(AuthorityScope::Output(out.clone())),
        None => ctx
            .layout
            .retained_home_any(&held.window)
            .or_else(|| {
                ctx.prior_homing
                    .get(&held.window)
                    .map(|key| key.output.clone())
            })
            .map(AuthorityScope::Output),
    };
    scope.map(|scope| RowDiagnostic {
        scope,
        row: RowDiagnosticLane::Window,
        id: Some(held.window.0.clone()),
        kind: held.kind,
    })
}

fn collect_state_offroute_diagnostics(
    ctx: &StageClassificationContext<'_>,
    input: &StageClassificationInput<'_>,
) -> Vec<RowDiagnostic> {
    let mut offroute = Vec::new();
    match input.state_attempts {
        StateAttemptSource::Report(attempts) => {
            for attempt in attempts {
                if !state_property_supported(ctx.capabilities, attempt.property)
                    && let Some(diag) = state_offroute_diagnostic_in(
                        input.windows,
                        input.held_windows,
                        ctx.members,
                        ctx.mapping,
                        ctx.displaced,
                        ctx.layout,
                        &attempt.window,
                    )
                {
                    offroute.push(diag);
                }
            }
        }
        StateAttemptSource::Normalized(attempts) => {
            for evidence in attempts.iter().filter_map(PropertyAttempt::as_state) {
                if !state_property_supported(ctx.capabilities, evidence.property)
                    && let Some(diag) = state_offroute_diagnostic_in(
                        input.windows,
                        input.held_windows,
                        ctx.members,
                        ctx.mapping,
                        ctx.displaced,
                        ctx.layout,
                        &evidence.window,
                    )
                {
                    offroute.push(diag);
                }
            }
        }
    }
    offroute
}

/// Shared secondary proof for a `sticky: null` fact: the reported
/// output is a distinct valid non-held secondary under a positively
/// proved non-held primary (host-owned primary-only selector scope,
/// or a non-host-owned host with native sticky support). A missing,
/// held, or unknown designation across multiple screens proves no
/// primary, so no output relaxes `sticky: null`. Callers supply one
/// capture's lanes (classification: the incoming report; commands:
/// the current staged report) and the fact's current reported output,
/// never a retained homing latch.
pub(crate) fn sticky_null_unobservable_on_secondary(
    capabilities: Option<&HostCapabilities>,
    screens: &[ScreenReport],
    held_screens: &[HeldScreenRow],
    primary_output: Option<&OutputId>,
    reported_output: Option<&OutputId>,
) -> bool {
    // The same proved-primary proof admits `sticky: null` on a static
    // secondary for a non-host-owned host with native sticky support
    // (contract amendment 2026-12-24): ownership does not change what a
    // proved primary proves about the secondary's unobservable pin.
    let proved_primary: Option<&OutputId> = if capabilities.is_some_and(|caps| {
        caps.host_owned_selector_scope() == Some(NativeSelectorScope::PrimaryOnly)
            || (!caps.host_owned && caps.native_sticky)
    }) {
        crate::world_transaction::WorldTransaction::primary_only_authority_in_parts(
            screens,
            held_screens,
            primary_output,
        )
        .filter(|primary| !held_screens.iter().any(|held| held.output == **primary))
    } else {
        None
    };
    proved_primary.is_some_and(|primary| {
        reported_output.is_some_and(|out| {
            out != primary
                && screens.iter().any(|screen| &screen.output == out)
                && !held_screens.iter().any(|held| &held.output == out)
        })
    })
}

/// Run read-only stage classification over borrowed stable inputs without
/// mutating world state or copying raw/effective capture lanes.
#[must_use]
pub(crate) fn classify_stage(
    ctx: &StageClassificationContext<'_>,
    input: StageClassificationInput<'_>,
) -> StageDerived {
    let held_window_diagnostics: Vec<Option<RowDiagnostic>> = input
        .held_windows
        .iter()
        .map(|held| resolve_held_window_diagnostic(ctx, held))
        .collect();

    let mut diagnostics: Vec<RowDiagnostic> = input
        .held_screens
        .iter()
        .map(|held| held.diagnostic.clone())
        .chain(held_window_diagnostics.iter().flatten().cloned())
        .collect();
    diagnostics.extend(input.held_native.iter().map(|held| held.diagnostic.clone()));
    let mut vis_window_outputs: Option<BTreeMap<&WindowId, Option<&OutputId>>> = None;
    diagnostics.extend(input.held_attempts.iter().filter_map(|held| {
        if held.lane == AttemptLaneV4::Visibility {
            let win_str = held.identity.first()?;
            let win = WindowId(win_str.clone());
            let index = vis_window_outputs.get_or_insert_with(|| {
                let mut map = BTreeMap::new();
                for fact in input.windows {
                    map.insert(&fact.window, fact.output.as_ref());
                }
                for row in input.held_windows {
                    map.entry(&row.window).or_insert(row.output.as_ref());
                }
                map
            });
            let &fact_output = index.get(&win)?;
            let output = fact_output
                .cloned()
                .or_else(|| {
                    crate::world_members::core_homing_in(
                        ctx.members,
                        ctx.mapping,
                        ctx.displaced,
                        &win,
                    )
                    .map(|home| home.output)
                })
                .or_else(|| ctx.layout.retained_home_any(&win))
                .or_else(|| ctx.prior_homing.get(&win).map(|key| key.output.clone()))?;
            Some(RowDiagnostic {
                scope: AuthorityScope::Output(output),
                row: RowDiagnosticLane::Attempt,
                id: Some(win.0),
                kind: held.kind,
            })
        } else {
            held.diagnostic.clone()
        }
    }));
    diagnostics.extend(collect_state_offroute_diagnostics(ctx, &input));
    if let Some(PresentationRowV4::Held(held)) = input.presentation
        && let Some(diagnostic) = &held.diagnostic
    {
        diagnostics.push(diagnostic.clone());
    }

    let unavailable: &[FactName] = ctx
        .capabilities
        .map(|capabilities| capabilities.unavailable_facts.as_slice())
        .unwrap_or(&[]);
    let maximize_supported = state_property_supported(ctx.capabilities, StateProperty::Maximized);
    let native_sticky_supported = state_property_supported(ctx.capabilities, StateProperty::Sticky);
    let mut excluded = BTreeSet::new();
    let mut fact_output = BTreeMap::new();
    let mut facts = BTreeMap::new();
    let mut derived = BTreeMap::new();
    let mut has_rule_floats = false;

    for fact in input.windows {
        let member_tiled = ctx
            .members
            .get(&fact.window)
            .is_some_and(|state| !state.floating);
        let engine_exception = ctx.layout.is_exception_window_any(&fact.window);
        // S3 retained fixed-hint pin: a lifetime admitted tiled under
        // fixed hints keeps the retained-tile lane across a rule-only
        // float, so rule removal retiles it instead of reclassifying
        // it as an automatic fixed float. The pin is provenance only
        // (never an explicit tile override input), so a live `Float`
        // rule still floats the window below.
        let fixed_pinned = ctx.layout.is_fixed_pinned_any(&fact.window);
        let retained_tiled = (member_tiled && !engine_exception) || fixed_pinned;
        // App-rule matching (S3): each native identity field is looked
        // up only when present and not declared unavailable; fields are
        // never aliased into one another. The default empty index
        // returns `None` without basename or map work.
        let mut app_rule_action = if ctx.app_rules.is_empty() {
            None
        } else {
            ctx.app_rules.lookup(
                identity_field(unavailable, FactName::AppId, &fact.app_id),
                identity_field(unavailable, FactName::Class, &fact.class),
                identity_field(unavailable, FactName::Executable, &fact.executable),
            )
        };
        // An explicit unfloat in progress beats a Float rule even before
        // its retained tile override can be committed. Exclude still wins.
        if app_rule_action == Some(crate::app_rules::AppRuleAction::Float)
            && ctx.explicit_unfloat == Some(&fact.window)
        {
            app_rule_action = None;
        }
        let automatic_fixed = ctx.layout.is_automatic_fixed_float_any(&fact.window)
            || ctx
                .excluded_intent
                .get(&fact.window)
                .is_some_and(|intent| intent.automatic_fixed);
        let tile_override = ctx.layout.has_fixed_tile_override_any(&fact.window)
            || ctx
                .excluded_intent
                .get(&fact.window)
                .is_some_and(|intent| intent.tile_override)
            || ctx.pending_intent.get(&fact.window).is_some_and(|data| {
                data.float == Some(false)
                    && data.sticky_prior.is_none()
                    && !ctx.intent_conflicts.contains(&fact.window)
            });
        let explicit_float = ctx
            .retained_floats
            .iter()
            .any(|retained| retained.window == fact.window)
            || ctx.restored_floats.contains(&fact.window)
            || ctx.pending_intent.get(&fact.window).is_some_and(|data| {
                data.float == Some(true)
                    && data.sticky_prior.is_none()
                    && !ctx.intent_conflicts.contains(&fact.window)
            });
        let semantic_sticky = ctx.restored_sticky.contains_key(&fact.window)
            || ctx.pending_intent.get(&fact.window).is_some_and(|data| {
                data.sticky_prior.is_some() && !ctx.intent_conflicts.contains(&fact.window)
            });
        // `sticky: null` relaxes only on a distinct valid non-held
        // secondary under the proved incoming primary. The primary
        // itself, held outputs, and unproved-primary reports keep the
        // fail-closed hold.
        let sticky_unobservable_static_secondary = fact.sticky.is_none()
            && sticky_null_unobservable_on_secondary(
                ctx.capabilities,
                input.screens,
                input.held_screens,
                input.primary_output,
                fact.output.as_ref(),
            );
        let mut classified = classify_window(ClassifyInput {
            fact,
            unavailable,
            fixed_predicate: ctx.fixed_predicate,
            maximize_supported,
            native_sticky_supported,
            retained_tiled,
            automatic_fixed,
            tile_override,
            explicit_float,
            semantic_sticky,
            sticky_unobservable_static_secondary,
            app_rule_action,
            own_process_id: ctx.own_process_id,
        });
        // A grounded detached lifetime with no retained same-output home
        // has only a window-local hold. It is not an ordinary newcomer and
        // its physical surface cannot fence an unrelated Desktop domain.
        if fact.detached_surface.as_ref().is_some_and(|surface| {
            ctx.members
                .get(&fact.window)
                .is_none_or(|member| member.home.output != surface.output)
        }) {
            classified.hold_for_missing_detached_home = !classified.hold;
            classified.hold = true;
        }
        if classified.own_excluded {
            excluded.insert(fact.window.clone());
            continue;
        }
        if classified.excluded {
            excluded.insert(fact.window.clone());
        } else if native_sticky_supported
            && fact.sticky == Some(true)
            && !classified.hold
            && ctx.live_rule_only_sticky.contains(&fact.window)
        {
            classified.keep_adopted_rule_float();
        }
        fact_output.insert(fact.window.clone(), fact.output.clone());
        facts.insert(fact.window.clone(), fact.clone());
        has_rule_floats |= classified.app_rule_float && !classified.hold;
        derived.insert(fact.window.clone(), classified);
    }

    let closes: BTreeSet<WindowId> = input.closed.iter().cloned().collect();

    StageDerived {
        held_window_diagnostics,
        diagnostics,
        excluded,
        fact_output,
        facts,
        derived,
        has_rule_floats,
        closes,
    }
}
