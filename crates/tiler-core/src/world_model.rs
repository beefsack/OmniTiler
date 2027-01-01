//! Logical lifecycle and convergence for the world transition.
//!
//! Split from [crate::world_engine]: same impl WorldEngine ownership,
//! only relocated for source size. Owns ring/view/lifecycle convergence,
//! admission focus, and the layout sweep over staged domains.
//! No behavior change.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain};
#[cfg(test)]
use crate::world_engine::WorldEngine;
use crate::world_engine::{RetainedTransfer, StagedDomain, StagedReport, inset_world_domain};
use crate::world_publish::SweepFailure;
use crate::world_report::{
    EffectCause, EffectKind, HeldScreenRow, HoldReason, OneShotEffect, ScreenReport, TilingMode,
    TransferKind, TransferTarget,
};

#[cfg(test)]
thread_local! {
    static TEST_SWEEP_SKIP_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl WorldTransaction<'_> {
    /// Use the host designation when valid, otherwise the first valid
    /// screen in report order. Incomplete screens may name a role; held
    /// screens cannot.
    pub(crate) fn primary_output_in(staged: &StagedReport) -> Option<&OutputId> {
        if let Some(designated) = staged.observation.primary_output.as_ref()
            && staged
                .screens
                .iter()
                .any(|screen| screen.output == *designated)
        {
            return Some(designated);
        }
        staged.screens.first().map(|screen| &screen.output)
    }

    /// Selector-authority output for host-owned primary-only: the host
    /// designation only when it names a valid staged screen. A sole valid
    /// screen with no held screens is the compatibility fallback for hosts
    /// that cannot designate one. Anything ambiguous (a missing, held, or
    /// unknown designation across multiple live screens, or any held screen
    /// beside the fallback) fails closed: no output owns selector authority.
    pub(crate) fn primary_only_authority_in(staged: &StagedReport) -> Option<&OutputId> {
        Self::primary_only_authority_in_parts(
            &staged.screens,
            &staged.held_screens,
            staged.observation.primary_output.as_ref(),
        )
    }

    /// Same authority rule over one incoming report's lanes, before that
    /// report replaces the staged capture. Classification must use the
    /// incoming lanes: a role-change capture reclassifies under the new
    /// primary, never the previous capture's.
    pub(crate) fn primary_only_authority_in_parts<'a>(
        screens: &'a [ScreenReport],
        held_screens: &[HeldScreenRow],
        primary_output: Option<&'a OutputId>,
    ) -> Option<&'a OutputId> {
        if let Some(designated) = primary_output
            && screens.iter().any(|screen| screen.output == *designated)
        {
            return Some(designated);
        }
        match screens {
            [only] if held_screens.is_empty() => Some(&only.output),
            _ => None,
        }
    }

    /// Only the current primary has mutable native workspace structure.
    /// A held or disconnected output is not the primary and must not
    /// acquire indirect authority through workspace displacement.
    pub(crate) fn primary_only_static_output(&self, output: &str) -> bool {
        self.connection.primary_only_native_selector()
            && Self::primary_only_authority_in(&self.world.staged)
                .is_none_or(|primary| primary.0 != output)
    }

    /// Live output order for one staged observation: ordinal-interleaved
    /// merge of valid and held rows. Each held row returns to its carried
    /// `screens` ordinal while valid rows fill the remaining slots in
    /// staged order, so a future exact request encoder can reconstruct
    /// the input order. Held outputs keep rings and displacement
    /// bookkeeping so their scopes hold narrowly, but
    /// completeness/primary resolution below only ever selects valid
    /// screens.
    pub(crate) fn live_output_order(
        screens: &[ScreenReport],
        held_screens: &[HeldScreenRow],
    ) -> Vec<String> {
        // Factual carried order: valid rows keep their relative `screens`
        // order while each held row returns to its original `screens`
        // index, so a future exact request encoder can reconstruct the
        // input order. Validation fences ordinals (distinct, in range)
        // before mutation; the merge below stays total on invalid input
        // instead of panicking.
        let total = screens.len().saturating_add(held_screens.len());
        let mut held_by_ordinal: BTreeMap<usize, &str> = BTreeMap::new();
        for held in held_screens {
            if held.ordinal < total {
                held_by_ordinal
                    .entry(held.ordinal)
                    .or_insert(held.output.0.as_str());
            }
        }
        let mut valid = screens.iter();
        let mut live: Vec<String> = Vec::with_capacity(total);
        for index in 0..total {
            if let Some(output) = held_by_ordinal.get(&index) {
                live.push((*output).to_owned());
            } else if let Some(screen) = valid.next() {
                live.push(screen.output.0.clone());
            }
        }
        // Defensive tail: invalid reports (rejected by validation) still
        // resolve every live handle exactly once.
        for screen in valid {
            if !live.iter().any(|output| output == &screen.output.0) {
                live.push(screen.output.0.clone());
            }
        }
        for held in held_screens {
            if !live.iter().any(|output| output == &held.output.0) {
                live.push(held.output.0.clone());
            }
        }
        live
    }

    /// Canonical shared source among live `ordered` outputs: the last
    /// live shared carrier (`last_shared_carrier`) when it is live
    /// now, else the first live carrier. A disconnected mirror was
    /// last synced before later live-only mutations
    /// (disconnect-report or previous-report commands, trailing
    /// creation, pruning, selections in incomplete-screen reports),
    /// so it can be stale and must never win over the last carrier.
    /// With `allow_retained_carrier` (convergence pre) an absent
    /// carrier's retained ring/view is adopted instead - this covers
    /// a known owner returning alone after a zero-screen report and,
    /// per the approved 2026-12-28 Shared replacement rule, a
    /// different display connecting after every display was lost: it
    /// takes over the last shared ring and shown workspace, and an
    /// old display returning later joins that current list.
    /// Post convergence passes `false`: pre has already adopted or
    /// minted. With no carrier (boot) the first live carrier stands.
    pub(crate) fn shared_canonical_source(
        &self,
        ordered: &[String],
        allow_retained_carrier: bool,
    ) -> Option<String> {
        let has_ring = |output: &String| {
            self.world
                .workspace
                .mapping
                .get(output)
                .is_some_and(|ring| !ring.is_empty())
        };
        if let Some(carrier) = &self.world.workspace.last_shared_carrier {
            if ordered.contains(carrier) && has_ring(carrier) {
                return Some(carrier.clone());
            }
            if allow_retained_carrier && has_ring(carrier) {
                return Some(carrier.clone());
            }
        }
        ordered.iter().find(|output| has_ring(output)).cloned()
    }

    /// Post-staging logical convergence gate: synthetic trailing
    /// lifecycle (prune/append over homed occupancy, equal-count
    /// padding, live-view fallback), then the canonical tail below
    /// (view sanity, history observation, shared mirroring, stale
    /// cleanup). Shared-pager slot plans return before any of it.
    ///
    /// Under a native dynamic roster (GN4) the synthetic lifecycle
    /// never runs: the host is the sole creator and pruner, live
    /// native-backed rows stay navigable until complete-evidence
    /// disappearance, and vanished unbound rows prune in native
    /// convergence. The canonical tail still executes, so GN4
    /// bootstrap/prune observes history, mirrors shared views/rings,
    /// discards disconnected-output history, and drops stale domains
    /// exactly like the synthetic route.
    pub(crate) fn converge_logical_post(&mut self) {
        if self.connection.shared_roster_slots() {
            return;
        }
        if !self.connection.native_dynamic_roster() {
            self.converge_synthetic_lifecycle();
        }
        self.release_empty_static_bindings();
        let live: Vec<String> =
            Self::live_output_order(&self.world.staged.screens, &self.world.staged.held_screens);
        // View sanity after lifecycle: invalid views use the known-echo fallback.
        for output in &live {
            let valid = self.world.workspace.views.get(output).is_some_and(|view| {
                self.world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(|ring| ring.contains(view))
            });
            if !valid {
                if let Some(fallback) = self.preferred_view_fallback(output) {
                    self.world.workspace.views.insert(output.clone(), fallback);
                } else {
                    self.world.workspace.views.remove(output);
                }
            }
        }
        // History observes effective views over the fresh rings. Shared
        // mode keeps one history over the unified order; per-output
        // entries still discard with their outputs.
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            let mut ordered = live.clone();
            ordered.sort();
            let source = self
                .shared_canonical_source(&ordered, false)
                .or_else(|| ordered.first().cloned());
            if let Some(first) = source {
                let canonical = self
                    .world
                    .workspace
                    .mapping
                    .get(&first)
                    .cloned()
                    .unwrap_or_default();
                for output in &ordered {
                    self.world
                        .workspace
                        .mapping
                        .insert(output.clone(), canonical.clone());
                }
                // Shared tiling mode is per backing workspace: fill any
                // live output lacking an explicit entry with the first
                // explicit entry in sorted output order, so a display
                // joining after a toggle inherits it (absent everywhere
                // keeps the Tiled default). Outputs keeping their own
                // entry keep it: no winner is imposed where entries
                // conflict.
                for workspace in &canonical {
                    let ws_key = |output: &String| DomainKey {
                        output: OutputId(output.clone()),
                        workspace: WorkspaceId(workspace.clone()),
                    };
                    let Some(mode) = ordered.iter().find_map(|output| {
                        self.world.workspace.tiling.get(&ws_key(output)).copied()
                    }) else {
                        continue;
                    };
                    for output in &ordered {
                        let key = ws_key(output);
                        let actual = *self
                            .world
                            .workspace
                            .tiling
                            .entry(key.clone())
                            .or_insert(mode);
                        // Keep the scope set in step: it was rebuilt
                        // before this mirror ran, so a mode filled here
                        // must land in (or leave) the set this report.
                        if actual == TilingMode::Floating {
                            self.world.floating_scopes.insert(key);
                        } else {
                            self.world.floating_scopes.remove(&key);
                        }
                    }
                }
                if let Some(observed) = self.effective_view(&OutputId(first.clone())) {
                    self.world
                        .workspace
                        .history
                        .observe_shared(&canonical, &observed);
                }
                // The shared logical view fans out from the retained
                // logical current, never from the echo: an executed but
                // unapplied select owns `views` until proof settles it, so
                // a stale echo (or a published-but-never-applied view)
                // must not reset the logical current -- or the toggle
                // resolved against it -- before the next command. At
                // bootstrap the logical view falls back to the effective
                // view, preserving the initial mirror.
                if let Some(logical) = self.logical_command_view(&OutputId(first.clone())) {
                    for output in &ordered {
                        self.world
                            .workspace
                            .views
                            .insert(output.clone(), logical.clone());
                    }
                }
            }
        } else {
            for output in &live {
                // An unproved GlobalUnique swap flight owns this output's
                // selection: observed history moves only at arrival
                // proof, never from the retained (desired) crossed view
                // here. Ordinary migrations keep the converge lane (their
                // observed history advances to the desired views while
                // held), as do plain View flights.
                if self.world.settlement.retained.iter().any(|retained| {
                    matches!(
                        retained.target.kind,
                        crate::world_report::TransferKind::Migration
                    ) && retained.swap.is_some()
                        && (retained.target.target_output.0 == *output
                            || retained.source_output.0 == *output)
                }) {
                    continue;
                }
                if let Some(current) = self.effective_view(&OutputId(output.clone())) {
                    let ring = self
                        .world
                        .workspace
                        .mapping
                        .get(output)
                        .cloned()
                        .unwrap_or_default();
                    self.world
                        .workspace
                        .history
                        .observe(output, &current, &ring);
                }
            }
        }
        for output in self.world.workspace.history.history_outputs() {
            if !live.iter().any(|id| id == &output) {
                self.world.workspace.history.discard_output(&output);
            }
        }
        // Stale sessions: keys outside every ring retire (displaced cells
        // re-seed on their survivor; removed trailing cells drop).
        let mut ringed: BTreeSet<DomainKey> = BTreeSet::new();
        for (output, ring) in &self.world.workspace.mapping {
            for id in ring {
                ringed.insert(DomainKey {
                    output: OutputId(output.clone()),
                    workspace: WorkspaceId(id.clone()),
                });
            }
        }
        for key in self.world.layout.domain_keys() {
            if !ringed.contains(&key) {
                self.world.layout.drop_domain(&key);
            }
        }
    }

    /// Shared physical-return matcher: for each displaced origin, match
    /// its disconnect-time panel identity against the live handles (same
    /// unique physical match plus the same ambiguous-hold when one live
    /// panel is claimed twice). Used by the logical return scan and the
    /// native binding carry so the two never diverge.
    pub(crate) fn matched_physical_returns(
        &self,
        live_refs: &[(&str, &crate::world_report::OutputIdentity)],
        origins: &[String],
    ) -> Vec<(String, String)> {
        let mut matched: Vec<(String, String)> = Vec::new();
        for origin in origins {
            let Some(entry) = self.world.workspace.displaced.get(origin) else {
                continue;
            };
            let siblings: Vec<&crate::world_report::OutputIdentity> = origins
                .iter()
                .filter(|other| *other != origin)
                .filter_map(|other| self.world.workspace.displaced.get(other))
                .map(|sibling| &sibling.origin_identity)
                .collect();
            if let Some(handle) =
                crate::workspace_scope::match_physical_return(entry, live_refs, &siblings)
                && !self.primary_only_static_output(&entry.dest)
                && !self.primary_only_static_output(&handle)
            {
                matched.push((origin.clone(), handle));
            }
        }
        // One live panel claimed twice is ambiguous: hold every such
        // claim rather than merging two physical identities.
        {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for (_, handle) in &matched {
                *counts.entry(handle.clone()).or_default() += 1;
            }
            matched.retain(|(_, handle)| counts.get(handle) == Some(&1));
        }
        matched
    }

    /// Pre-sweep logical convergence: bootstrap, hotplug
    /// displacement/return, tiling seeds, and view sanity. Runs after
    /// [`WorldEngine::stage_facts`] (echoes inform homing) and before
    /// view settlement and staging. Shared mode keeps one unified
    /// ring/view/history across all outputs (per-screen mappings mirror
    /// the shared order); it never displaces on disconnect and refuses
    /// whole-workspace migration.
    pub(crate) fn converge_logical_pre(&mut self) {
        use crate::workspace_scope::{DisplacedEntry, OutputFacts, SurvivorInfo, WorkspaceMode};
        // Fresh-displacement rehoming below is per-report evidence: clear
        // the discriminator so an earlier disconnect never suppresses a
        // later report's genuinely new lifetimes.
        self.world.workspace.displaced_rehomed.clear();
        let shared = self.connection.workspace_mode_setting() == WorkspaceMode::Shared;
        let inventory_complete = self.world.staged.observation.inventory_complete;
        let staged_focused = self.world.staged.observation.focused_global.clone();
        let live: Vec<String> =
            Self::live_output_order(&self.world.staged.screens, &self.world.staged.held_screens);
        let designated = self
            .world
            .staged
            .observation
            .primary_output
            .as_ref()
            .map(|out| out.0.as_str());
        // Derive only output ids and flags, not whole rows.
        let complete_map: BTreeMap<String, bool> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| (screen.output.0.clone(), screen.complete))
            .collect();
        let native_nonempty: BTreeSet<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .filter(|entry| !entry.native_order.is_empty())
            .map(|entry| entry.output.0.clone())
            .collect();
        let live_set: BTreeSet<&str> = live.iter().map(String::as_str).collect();
        for screen in &self.world.staged.screens {
            self.world.workspace.output_facts.insert(
                screen.output.0.clone(),
                OutputFacts {
                    rect: screen.full_rect,
                    primary: designated == Some(screen.output.0.as_str()),
                    identity: screen.identity.clone(),
                },
            );
        }
        for held in &self.world.staged.held_screens {
            // Held outputs keep disconnect-time-style facts (no geometry)
            // so displacement still places survivors without inventing a
            // proxy frame; the designated flag never marks a held output.
            // The held row itself is unreadable, but the last live panel
            // identity stands as the disconnect-time snapshot a later
            // displacement records; a readable report overwrites it.
            let identity = self
                .world
                .workspace
                .output_facts
                .get(&held.output.0)
                .map(|facts| facts.identity.clone())
                .unwrap_or_else(crate::world_report::OutputIdentity::unknown);
            self.world.workspace.output_facts.insert(
                held.output.0.clone(),
                OutputFacts {
                    rect: None,
                    primary: false,
                    identity,
                },
            );
        }
        let primary = Self::primary_output_in(&self.world.staged).map(|out| out.0.clone());
        // Live handles reclaiming a displaced return this report skip
        // the bootstrap mint below: the reclaim pushes their owned
        // units onto the empty ring, and a minted spare shown at once
        // would pollute the returning display's observed history when
        // the active-view pass supersedes it.
        let returning_handles: BTreeSet<String> = if shared {
            BTreeSet::new()
        } else {
            let live_refs: Vec<(&str, &crate::world_report::OutputIdentity)> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| (screen.output.0.as_str(), &screen.identity))
                .collect();
            // Only a return bringing owned workspaces back skips the
            // bootstrap mint: an origin that owned none (riders only)
            // would reclaim nothing and stand with an empty ring and
            // no view, so it bootstraps like any fresh display. Match
            // over every displaced origin first (the reclaim scan's
            // ambiguity fence sees the same sibling set), then keep
            // only owned returns.
            let origins: Vec<String> = self.world.workspace.displaced.keys().cloned().collect();
            let mut handles: BTreeSet<String> = self
                .matched_physical_returns(&live_refs, &origins)
                .into_iter()
                .filter(|(origin, _)| {
                    self.world
                        .workspace
                        .displaced
                        .get(origin)
                        .is_some_and(|entry| !entry.owned.is_empty())
                })
                .map(|(_, handle)| handle)
                .collect();
            // A brand-new display chosen to host a pending total-loss
            // displacement skips the mint for the same reason a return
            // does: the displaced units land on its empty ring below,
            // and a minted spare would linger beside them forever.
            // Only an origin with a member-homed unit qualifies, so a
            // declined displacement still bootstraps its host. The
            // scan runs only when a live screen would actually mint
            // (missing/empty ring), with member homes indexed once,
            // so ordinary reports pay no scan.
            let mint_pending = self.world.staged.screens.iter().any(|screen| {
                self.world
                    .workspace
                    .mapping
                    .get(&screen.output.0)
                    .is_none_or(Vec::is_empty)
            });
            if mint_pending {
                let survivors: Vec<SurvivorInfo> = self
                    .world
                    .staged
                    .screens
                    .iter()
                    .map(|screen| SurvivorInfo {
                        key: screen.output.0.clone(),
                        rect: screen.full_rect,
                    })
                    .collect();
                let homed: BTreeSet<(String, String)> = self
                    .world
                    .workspace
                    .members
                    .values()
                    .map(|state| (state.home.output.0.clone(), state.home.workspace.0.clone()))
                    .collect();
                for (origin, ring) in &self.world.workspace.mapping {
                    if live_set.contains(origin.as_str())
                        || self.primary_only_static_output(origin)
                        || !ring
                            .iter()
                            .any(|id| homed.contains(&(origin.clone(), id.clone())))
                    {
                        continue;
                    }
                    let removed_rect = self
                        .world
                        .workspace
                        .output_facts
                        .get(origin)
                        .and_then(|facts| facts.rect);
                    if let Some(dest) = crate::workspace_scope::choose_displaced_destination(
                        &survivors,
                        primary.as_deref(),
                        removed_rect,
                    ) {
                        handles.insert(dest);
                    }
                }
            }
            handles
        };
        // Bootstrap: every live screen owns at least one logical workspace
        // plus a view. Fresh ids are stable within the generation. Shared
        // mode bootstraps one logical workspace on the first live output in
        // stable output-key order (quiet, no previous transition) and
        // mirrors it to every other live output.
        //
        // Host-owned adoption takes precedence over this single-workspace
        // fallback: when a complete native list is available for an empty
        // ring, that ring is left empty here and
        // [`WorldEngine::converge_native_pre`] builds one logical per
        // native desktop in native order below.
        let native_bootstrap = self.connection.host_owned_workspace_domains() && inventory_complete;
        if shared {
            let mut ordered = live.clone();
            ordered.sort();
            let retained_carrier = self
                .world
                .workspace
                .last_shared_carrier
                .as_ref()
                .is_some_and(|carrier| {
                    !ordered.contains(carrier)
                        && self
                            .world
                            .workspace
                            .mapping
                            .get(carrier)
                            .is_some_and(|ring| !ring.is_empty())
                });
            let inhabited = retained_carrier
                || ordered.iter().any(|output| {
                    self.world
                        .workspace
                        .mapping
                        .get(output)
                        .is_some_and(|ring| !ring.is_empty())
                });
            // The shared ring is global state mirrored per output, so a
            // disconnected output's mirror is never a canonical source
            // while a live carrier exists. It is kept equal to the
            // live canonical ring/view instead of discarded: retained
            // homes on the lost display anchor on that mirror while
            // the display is away; see `shared_canonical_source` for
            // which carrier is canonical. With no live carrier (total
            // disconnect) the retained copies stand until an owner or
            // a replacement display returns, and the one shared
            // history persists throughout.
            if inhabited && let Some(source) = self.shared_canonical_source(&ordered, true) {
                let canonical = self
                    .world
                    .workspace
                    .mapping
                    .get(&source)
                    .cloned()
                    .unwrap_or_default();
                let source_view = self
                    .world
                    .workspace
                    .views
                    .get(&source)
                    .filter(|view| canonical.contains(view))
                    .cloned();
                let disconnected: Vec<String> = self
                    .world
                    .workspace
                    .mapping
                    .keys()
                    .chain(self.world.workspace.views.keys())
                    .chain(self.world.workspace.tiling.keys().map(|key| &key.output.0))
                    .filter(|output| !live_set.contains(output.as_str()))
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                for output in disconnected {
                    self.world
                        .workspace
                        .mapping
                        .insert(output.clone(), canonical.clone());
                    match &source_view {
                        Some(view) => {
                            self.world
                                .workspace
                                .views
                                .insert(output.clone(), view.clone());
                        }
                        None => {
                            self.world.workspace.views.remove(&output);
                        }
                    }
                    self.world.workspace.tiling.retain(|key, _| {
                        key.output.0 != output || canonical.contains(&key.workspace.0)
                    });
                    self.world.floating_scopes.retain(|key| {
                        key.output.0 != output || canonical.contains(&key.workspace.0)
                    });
                }
                // A retained carrier handing over to a replacement
                // display carries its per-workspace tiling modes with
                // the ring; the live outputs have no entries of their
                // own yet.
                if !ordered.contains(&source) {
                    for workspace in &canonical {
                        let source_key = DomainKey {
                            output: OutputId(source.clone()),
                            workspace: WorkspaceId(workspace.clone()),
                        };
                        if let Some(mode) = self.world.workspace.tiling.get(&source_key).copied() {
                            for output in &ordered {
                                self.world.workspace.tiling.insert(
                                    DomainKey {
                                        output: OutputId(output.clone()),
                                        workspace: WorkspaceId(workspace.clone()),
                                    },
                                    mode,
                                );
                            }
                        }
                    }
                }
            }
            if !inhabited {
                // An incompatible fresh shared projection adopts nothing
                // (no merge policy selected): fall through to the fallback
                // singleton below so the reply still publishes held rows,
                // and [`WorldEngine::converge_native_pre`] skips adoption.
                let native_ready = native_bootstrap
                    && !self.native_order_conflict()
                    && ordered
                        .iter()
                        .all(|output| complete_map.get(output.as_str()).copied().unwrap_or(false))
                    && ordered
                        .iter()
                        .any(|output| native_nonempty.contains(output.as_str()));
                if !native_ready
                    && !self.connection.native_dynamic_roster()
                    && let Some(first) = ordered.first().cloned()
                {
                    let id = self.create_trailing_workspace(
                        &OutputId(first.clone()),
                        self.connection.default_tiled(),
                    );
                    if let Some(id) = id {
                        for output in &ordered {
                            let ring = self
                                .world
                                .workspace
                                .mapping
                                .entry(output.clone())
                                .or_default();
                            if !ring.iter().any(|kept| kept == &id) {
                                ring.push(id.clone());
                            }
                            self.world
                                .workspace
                                .views
                                .insert(output.clone(), id.clone());
                        }
                        self.world.workspace.history.prime_shared(&id);
                    }
                }
            } else {
                // Mirror the canonical ring (canonical source: see
                // `shared_canonical_source`) to every live output so
                // per-screen mappings stay unified without rewriting
                // history beyond the shared rules. The shown view
                // mirrors from that same source.
                if let Some(source) = self.shared_canonical_source(&ordered, true) {
                    let canonical = self
                        .world
                        .workspace
                        .mapping
                        .get(&source)
                        .cloned()
                        .unwrap_or_default();
                    for output in &ordered {
                        self.world
                            .workspace
                            .mapping
                            .insert(output.clone(), canonical.clone());
                    }
                    if let Some(view) = self
                        .world
                        .workspace
                        .views
                        .get(&source)
                        .cloned()
                        .filter(|view| canonical.contains(view))
                    {
                        for output in &ordered {
                            self.world
                                .workspace
                                .views
                                .insert(output.clone(), view.clone());
                        }
                    }
                }
            }
        } else {
            for output in &live {
                self.world
                    .workspace
                    .mapping
                    .entry(output.clone())
                    .or_default();
                let empty = self
                    .world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(Vec::is_empty);
                if empty {
                    let native_ready = native_bootstrap
                        && complete_map.get(output.as_str()).copied().unwrap_or(false)
                        && native_nonempty.contains(output.as_str());
                    if native_ready {
                        continue;
                    }
                    if returning_handles.contains(output) {
                        continue;
                    }
                    let id = self.create_trailing_workspace(
                        &OutputId(output.clone()),
                        self.connection.default_tiled(),
                    );
                    if let Some(id) = id {
                        self.world.workspace.views.insert(output.clone(), id);
                    }
                }
            }
        }
        // Host-owned native adoption: build each display's ring from its
        // observed native order (initial) and bind outside-created native
        // desktops (later). Absent rows never delete mappings.
        self.converge_native_pre();
        // Returns first: a live origin reclaims its preserved units.
        // Shared mode never displaces: disconnected output history
        // discards while the one shared history persists.
        let mut fresh_views: Vec<(OutputId, String)> = Vec::new();
        let mut fresh_return_views: Vec<(OutputId, String)> = Vec::new();
        let mut fresh_active_views: Vec<(OutputId, String)> = Vec::new();
        let mut fresh_members: Vec<(WindowId, DomainKey, DomainKey)> = Vec::new();
        if !shared {
            // Returns first: a live panel whose physical reconnect identity
            // matches a displaced origin's disconnect-time snapshot reclaims
            // that origin's preserved units onto the matched live handle
            // (which may differ from the origin handle after a rename). No
            // live-name fallback: unknown, duplicate or mismatched
            // identities hold rather than reclaim a same-named panel.
            let live_panels: Vec<(String, crate::world_report::OutputIdentity)> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| (screen.output.0.clone(), screen.identity.clone()))
                .collect();
            let live_refs: Vec<(&str, &crate::world_report::OutputIdentity)> = live_panels
                .iter()
                .map(|(handle, identity)| (handle.as_str(), identity))
                .collect();
            let origins: Vec<String> = self.world.workspace.displaced.keys().cloned().collect();
            let matched = self.matched_physical_returns(&live_refs, &origins);
            // Pre-rekey member homes: the scan below must read where
            // members lived before this report's return rekeys them onto
            // the live handle, otherwise every home already names the
            // origin and no return flight ever mints.
            let pre_homes: BTreeMap<WindowId, DomainKey> = self
                .world
                .workspace
                .members
                .iter()
                .map(|(window, state)| (window.clone(), state.home.clone()))
                .collect();
            for (origin, live_handle) in matched {
                let Some(entry) = self.world.workspace.displaced.remove(&origin) else {
                    continue;
                };
                // Original affinity, established at displacement: only the
                // owned subset returns. Riders owned by other origins stay
                // on the survivor until their own origin returns.
                let owned: Vec<String> = entry.owned.clone();
                for id in &owned {
                    self.take_workspace_from_all(id, &live_handle);
                }
                {
                    let slot = self
                        .world
                        .workspace
                        .mapping
                        .entry(live_handle.clone())
                        .or_default();
                    for id in &owned {
                        if !slot.iter().any(|kept| kept == id) {
                            slot.push(id.clone());
                        }
                    }
                }
                for id in &owned {
                    self.carry_tiling(id, &entry.dest, &live_handle);
                }
                let origin_id = OutputId(live_handle.clone());
                for id in &owned {
                    self.rekey_members(id, &entry.dest, &live_handle);
                    let source = DomainKey {
                        output: OutputId(entry.dest.clone()),
                        workspace: WorkspaceId(id.clone()),
                    };
                    let target = DomainKey {
                        output: origin_id.clone(),
                        workspace: WorkspaceId(id.clone()),
                    };
                    // Best-effort preservation: a failed relocate keeps
                    // homing (rehome covers it) for a later report.
                    let _ = self.relocate_session_for_move(&source, &target);
                }
                // Outstanding flights whose target names a returning
                // row on the dest (hosting) handle follow the row
                // home: the stale target would dangle once the row
                // leaves the survivor, and lifecycle's retained check
                // reads flight keys literally, so the returned row
                // would prune and its member evict before the flight
                // can land. Source keys stay verbatim: settlement
                // evidence (attempt preimages, arrival proofs) is
                // keyed to them.
                for retained in &mut self.world.settlement.retained {
                    if retained.policy || matches!(retained.target.kind, TransferKind::View) {
                        continue;
                    }
                    let target_output = retained.target.target_output.0.clone();
                    if (target_output == entry.dest || target_output == origin)
                        && owned.contains(&retained.target.target_workspace)
                    {
                        retained.target.target_output = origin_id.clone();
                    }
                }
                for id in &owned {
                    fresh_views.push((origin_id.clone(), id.clone()));
                    fresh_return_views.push((origin_id.clone(), id.clone()));
                }
                // The workspace this origin showed when unplugged
                // returns with it unless a later focused return or a
                // command flight owns the view instead (decided at
                // the active pass below). An active view outside the
                // owned subset (a rider from an earlier origin in a
                // displacement chain) never qualifies here.
                if let Some(active) = entry
                    .active_view
                    .as_ref()
                    .filter(|active| owned.contains(active))
                {
                    fresh_active_views.push((origin_id.clone(), active.clone()));
                }
                // Members homed away from the origin (pre-rekey view) ride
                // one policy transfer each back home. Staged admitted
                // facts only: own-process and safety exclusions never
                // ride. Never replace an outstanding non-policy Window or
                // Migration flight: the command path owns it.
                for (window, fact) in &self.world.staged.facts.clone() {
                    if self.derived_for(window).sticky {
                        continue;
                    }
                    let moved_id = owned.iter().find(|id| {
                        pre_homes.get(window).is_some_and(|key| {
                            key.output.0 == entry.dest && key.workspace.0 == **id
                        })
                    });
                    let (Some(moved_id), Some(source)) = (moved_id, pre_homes.get(window).cloned())
                    else {
                        continue;
                    };
                    let occupied = self.world.settlement.retained.iter().any(|retained| {
                        if retained.policy {
                            false
                        } else {
                            match &retained.target.kind {
                                TransferKind::Window(w) => w == window,
                                TransferKind::Migration => {
                                    retained.members.iter().any(|member| member == window)
                                }
                                TransferKind::View => false,
                            }
                        }
                    });
                    if occupied {
                        continue;
                    }
                    let target = DomainKey {
                        output: origin_id.clone(),
                        workspace: WorkspaceId(moved_id.clone()),
                    };
                    if source == target {
                        continue;
                    }
                    // Observed on the origin screen at the moved row
                    // itself: the return carries it without actuation;
                    // only truly stray members move. A fact on the
                    // origin screen but receipted to a *different*
                    // owned workspace stays separate (disconnect /
                    // reconnect keeps the two workspaces apart), so
                    // its return transfer still fires. Unknown output
                    // never counts as observed on origin. Hosts without
                    // host-owned workspace domains have no receipt
                    // vocabulary (the receipt is always None there), so
                    // the origin-screen observation alone skips the
                    // return, as it did before receipts existed.
                    if fact.output.as_ref() == Some(&origin_id)
                        && (!self.connection.host_owned_workspace_domains()
                            || self.effective_logical_receipt(fact).as_deref()
                                == Some(moved_id.as_str()))
                    {
                        continue;
                    }
                    fresh_members.push((window.clone(), target, source));
                }
                // Reconcile the records left behind: reclaimed units leave
                // every remaining hosting and affinity set so a later
                // return never yanks them back. Emptied records drop with
                // their stale view and history, as on displacement.
                for record in self.world.workspace.displaced.values_mut() {
                    record.workspaces.retain(|id| !owned.contains(id));
                    record.owned.retain(|id| !owned.contains(id));
                }
                let emptied: Vec<String> = self
                    .world
                    .workspace
                    .displaced
                    .iter()
                    .filter(|(_, record)| record.workspaces.is_empty())
                    .map(|(other, _)| other.clone())
                    .collect();
                for other in emptied {
                    self.world.workspace.displaced.remove(&other);
                    self.world.workspace.views.remove(&other);
                    self.world.workspace.history.discard_output(&other);
                }
            }
            // Displacement: removed origins place their units on one survivor.
            let removed: Vec<String> = self
                .world
                .workspace
                .mapping
                .keys()
                .filter(|output| !live_set.contains(output.as_str()))
                // A disconnected output cannot take part in the primary-only
                // selector. Preserve its ring and let native membership
                // observations rehome its windows without moving workspaces.
                .filter(|output| !self.primary_only_static_output(output))
                .cloned()
                .collect();
            for origin in removed {
                let mut candidates: Vec<String> = self
                    .world
                    .workspace
                    .mapping
                    .remove(&origin)
                    .unwrap_or_default();
                if let Some(record) = self.world.workspace.displaced.get(&origin) {
                    for id in &record.workspaces {
                        if !candidates.iter().any(|kept| kept == id) {
                            candidates.push(id.clone());
                        }
                    }
                }
                // Shared native roster: memberless non-trailing rows drop
                // only as proven redundant empty padding (ws-6). They
                // would otherwise arrive unbound (bindings key the live
                // output), escape both pruners (which require bindings),
                // linger mid-ring, and get backed as duplicate trailing
                // spares once pruning ahead of them settles. The removed
                // ring's trailing row rides along too unless it is itself
                // proven redundant: same-native alias of a live survivor
                // row, known-empty, unprotected. A redundant tail would
                // otherwise push the survivor's own spare mid-ring, retire
                // it, then inherit the live tail and mint the duplicate
                // backing the serial receipts expose. The drop
                // needs the identical-roster gate (divergent, partial,
                // incomplete, or held evidence holds everything) plus
                // per-row proof: retained target/source/refill, retained
                // creation, pending source release, displaced
                // hosting/affinity, creation hold, live views, member
                // homing, and occupied/unknown natives all keep the row;
                // only a bound, survivor-aliased, known-empty ordinary
                // row drops. Dropped rows also leave the displaced record
                // (return never reclaims them) and lose only their own
                // origin native pair, so a same-name return adopts fresh
                // instead of resurrecting the stale logical. Independent
                // rosters keep the legacy adopt-everything path untouched.
                if self.connection.shared_native_roster() && self.shared_disconnect_prune_ready() {
                    let pre: Vec<String> = candidates.clone();
                    candidates.retain(|id| {
                        if self.world.workspace.members.values().any(|state| {
                            state.home.output.0 == origin && state.home.workspace.0 == *id
                        }) {
                            return true;
                        }
                        if self
                            .world
                            .staged
                            .homing
                            .values()
                            .any(|key| key.output.0 == origin && key.workspace.0 == *id)
                        {
                            return true;
                        }
                        !self.shared_disconnect_orphan_droppable(&origin, id)
                    });
                    let kept: BTreeSet<String> = candidates.iter().cloned().collect();
                    let dropped: Vec<String> =
                        pre.into_iter().filter(|id| !kept.contains(id)).collect();
                    if !dropped.is_empty() {
                        self.world
                            .settlement
                            .native_map
                            .retain(|(out, _), logical| {
                                out != &origin || !dropped.iter().any(|id| id == logical)
                            });
                    }
                }
                candidates.sort();
                candidates.dedup();
                let prev = self
                    .world
                    .workspace
                    .displaced
                    .get(&origin)
                    .map(|record| record.dest.clone());
                if candidates.is_empty() {
                    self.world.workspace.displaced.remove(&origin);
                    self.world.workspace.views.remove(&origin);
                    self.world.workspace.history.discard_output(&origin);
                    continue;
                }
                let dest = prev
                    .clone()
                    .filter(|dest| live_set.contains(dest.as_str()))
                    .or_else(|| {
                        let removed_rect = self
                            .world
                            .workspace
                            .output_facts
                            .get(&origin)
                            .and_then(|facts| facts.rect);
                        let survivors: Vec<SurvivorInfo> = self
                            .world
                            .staged
                            .screens
                            .iter()
                            .map(|screen| SurvivorInfo {
                                key: screen.output.0.clone(),
                                rect: screen.full_rect,
                            })
                            .collect();
                        crate::workspace_scope::choose_displaced_destination(
                            &survivors,
                            primary.as_deref(),
                            removed_rect,
                        )
                    });
                let Some(dest) = dest else {
                    // No survivor: keep the ring untouched; the next report
                    // retries once screens exist again.
                    self.world
                        .workspace
                        .mapping
                        .insert(origin.clone(), candidates);
                    continue;
                };
                let fresh = prev.as_deref() != Some(dest.as_str());
                // Stray scan before the rekey below: every member homed to
                // the displaced units rides one policy transfer each onto
                // the separate displaced layout (new native backing via
                // the existing creation mechanism below, never a hidden
                // divergent home). Members already observed on the
                // destination screen ride too: the stale topology receipt
                // (old native now bound to a survivor unit) must not
                // collapse them onto the survivor's own unit, and the
                // SOURCE-narrowed settlement below holds the flight until
                // native backing plus arrival prove it. Sticky facts never
                // ride (their all-desktop anchors stay put). Must run
                // before `rekey_members`, which moves every non-sticky
                // member home onto the destination and would make the
                // origin-homing check below vacuous.
                let mut stray_members: Vec<(WindowId, DomainKey, DomainKey)> = Vec::new();
                if fresh {
                    // Staged admitted facts only (see above).
                    for window in self.world.staged.facts.clone().keys() {
                        if self.derived_for(window).sticky {
                            continue;
                        }
                        // Recorded homes, not the remapped view: the
                        // displaced record lands below (and the origin ring
                        // is already removed above), so the remapping helper
                        // cannot resolve origin homes yet.
                        let home_of = |window: &WindowId| {
                            self.world
                                .workspace
                                .members
                                .get(window)
                                .map(|state| state.home.clone())
                        };
                        let moved_id = candidates.iter().find(|id| {
                            home_of(window).is_some_and(|key| {
                                key.output.0 == origin && key.workspace.0 == **id
                            })
                        });
                        let (Some(moved_id), Some(source)) = (moved_id, home_of(window)) else {
                            continue;
                        };
                        // Disconnect rehoming, never a fresh admission: this
                        // lifetime's recorded home sat on the removed
                        // origin's units, so `take_admission_focus` spends
                        // it without emitting even when the survivor homing
                        // lands on a previously empty controlled unit.
                        self.world
                            .workspace
                            .displaced_rehomed
                            .insert(window.clone());
                        // Never replace an outstanding non-policy Window or
                        // Migration flight: the command path owns it.
                        let occupied = self.world.settlement.retained.iter().any(|retained| {
                            if retained.policy {
                                false
                            } else {
                                match &retained.target.kind {
                                    TransferKind::Window(w) => w == window,
                                    TransferKind::Migration => {
                                        retained.members.iter().any(|member| member == window)
                                    }
                                    TransferKind::View => false,
                                }
                            }
                        });
                        if occupied {
                            continue;
                        }
                        let target = DomainKey {
                            output: OutputId(dest.clone()),
                            workspace: WorkspaceId(moved_id.clone()),
                        };
                        if source == target {
                            continue;
                        }
                        stray_members.push((window.clone(), target, source));
                    }
                }
                for id in &candidates {
                    self.take_workspace_from_all(id, &dest);
                }
                {
                    let slot = self
                        .world
                        .workspace
                        .mapping
                        .entry(dest.clone())
                        .or_default();
                    for id in &candidates {
                        if !slot.iter().any(|kept| kept == id) {
                            slot.push(id.clone());
                        }
                    }
                }
                let from = prev.unwrap_or(origin.clone());
                for id in &candidates {
                    self.carry_tiling(id, &from, &dest);
                }
                for id in &candidates {
                    self.rekey_members(id, &origin, &dest);
                    let source = DomainKey {
                        output: OutputId(origin.clone()),
                        workspace: WorkspaceId(id.clone()),
                    };
                    let target = DomainKey {
                        output: OutputId(dest.clone()),
                        workspace: WorkspaceId(id.clone()),
                    };
                    let _ = self.relocate_session_for_move(&source, &target);
                }
                // Snapshot the panel identity plus its contention flags.
                // Re-displacement keeps the original snapshot; a fresh
                // record scans retained facts for peers sharing the tuple
                // or connector. Unknown holds any return.
                let (identity, tuple_contested, connector_contested) = self
                    .world
                    .workspace
                    .displaced
                    .get(&origin)
                    .map(|record| {
                        (
                            record.origin_identity.clone(),
                            record.origin_tuple_contested,
                            record.origin_connector_contested,
                        )
                    })
                    .unwrap_or_else(|| {
                        let (tuple, connector) = crate::workspace_scope::snapshot_contention(
                            &self.world.workspace.output_facts,
                            &origin,
                        );
                        (
                            self.world
                                .workspace
                                .output_facts
                                .get(&origin)
                                .map(|facts| facts.identity.clone())
                                .unwrap_or_else(crate::world_report::OutputIdentity::unknown),
                            tuple,
                            connector,
                        )
                    });
                // Snapshot the origin's shown workspace before its
                // view record is removed below. A re-displacement of
                // an already-displaced origin keeps the first
                // snapshot, exactly like its panel identity above.
                let active_view = self
                    .world
                    .workspace
                    .displaced
                    .get(&origin)
                    .map(|record| record.active_view.clone())
                    .unwrap_or_else(|| self.world.workspace.views.get(&origin).cloned());
                self.world.workspace.displaced.insert(
                    origin.clone(),
                    DisplacedEntry {
                        workspaces: candidates.clone(),
                        // Original affinity, established here rather than
                        // inferred at return: units already owned by an
                        // earlier displaced origin ride as hosted guests
                        // only. First displacer wins, so owned sets stay
                        // disjoint while hosting sets may overlap.
                        owned: candidates
                            .iter()
                            .filter(|id| {
                                !self
                                    .world
                                    .workspace
                                    .displaced
                                    .iter()
                                    .any(|(other, record)| {
                                        other != &origin
                                            && record.owned.iter().any(|kept| kept == *id)
                                    })
                            })
                            .cloned()
                            .collect(),
                        dest: dest.clone(),
                        origin_identity: identity,
                        origin_tuple_contested: tuple_contested,
                        origin_connector_contested: connector_contested,
                        active_view,
                    },
                );
                // Chain refresh: earlier records whose units rode along on
                // this ring now live on the new dest. Without this the
                // return rekeys against a stale source and trims the unit.
                for (other, record) in self.world.workspace.displaced.iter_mut() {
                    if *other != origin
                        && record.workspaces.iter().any(|id| candidates.contains(id))
                    {
                        record.dest = dest.clone();
                    }
                }
                if fresh {
                    let dest_id = OutputId(dest.clone());
                    for id in &candidates {
                        fresh_views.push((dest_id.clone(), id.clone()));
                    }
                    // Strays collected above (pre-rekey): members of the
                    // displaced units observed away from the destination.
                    // Members observed on the destination screen stay homed
                    // via rehome and ride no transfer.
                    fresh_members.extend(stray_members);
                }
                self.world.workspace.views.remove(&origin);
                self.world.workspace.history.discard_output(&origin);
            }
        } else {
            // Shared mode: discard disconnected output history; the one
            // shared history persists.
            let gone: Vec<String> = self
                .world
                .workspace
                .history
                .history_outputs()
                .into_iter()
                .filter(|output| !live_set.contains(output.as_str()))
                .collect();
            for output in gone {
                self.world.workspace.history.discard_output(&output);
            }
        }
        // Focused survivor/return view policy, fresh placements only: when
        // the active window homes in a moving workspace whose output does
        // not show it, retain the view (adapter actuates; focus stays
        // native) and bind one focusless frozen selection under the same
        // parent. Operation identities pin the creating revision plus a
        // per-run index: stable across repeated snapshots of the
        // outstanding intent, yet distinct for every cycle. The retained
        // home (just rekeyed onto the moving workspace above) matches
        // beside observed homing on displacement and return entries
        // alike: observed homing can collapse to the hosting output's
        // existing unit (a shared native receipt names the survivor's
        // own slot logical, and on return the fact still observes the
        // survivor), so it never names the moving workspace, while the
        // retained home does. The focused window is never hidden by a
        // placement: a fresh unit it homes in is shown on its output.
        // A focused window already on the hosting output homes in none
        // of the fresh units, so its view is untouched. A user switch
        // carried in this same report supersedes a displacement flight
        // at mint time (the guard below); a switch in a later report
        // supersedes only once roster settlement proves it, since the
        // shared route has no same-report view settlement lane. Only
        // return flights join the same-report hold below.
        let epoch = self.world.state_revision;
        let mut focused_hit_outputs: Vec<OutputId> = Vec::new();
        if !staged_focused.is_empty() {
            let active = WindowId(staged_focused.clone());
            let homing = self.logical_homing(&active);
            let retained = self.core_homing(&active);
            for (index, (output, workspace)) in fresh_views.into_iter().enumerate() {
                let observed_hit = homing
                    .as_ref()
                    .is_some_and(|home| home.workspace.0 == workspace);
                let retained_hit = retained
                    .as_ref()
                    .is_some_and(|home| home.output == output && home.workspace.0 == workspace);
                let is_return = fresh_return_views.contains(&(output.clone(), workspace.clone()));
                let return_hit = retained_hit && is_return;
                if observed_hit || retained_hit {
                    focused_hit_outputs.push(output.clone());
                }
                // Shared-slot route has no same-report view settlement
                // lane (settle_views_pre defers to roster settlement), so
                // a user switch on the hosting output carried in this
                // very report must win at mint time: when the staged
                // echo already departed from the hosting output's last
                // proved view, mint no displacement flight the user has
                // superseded before it was issued. Return flights keep
                // their mint (their echo difference predates the flight
                // by construction).
                let user_departed = !is_return
                    && self.connection.shared_roster_slots()
                    && self
                        .last_view_logical(&output)
                        .zip(self.native_echo_for(&output))
                        .is_some_and(|(proved, echo)| {
                            echo != proved && self.known_workspace(&output, &echo)
                        });
                // Return flights compare against the retained view,
                // not the effective fallback: the returning ring's
                // head can be the focused workspace while the host
                // selector still shows another desktop, so the flight
                // must mint for the switch to happen.
                let view_differs = if is_return {
                    self.world
                        .workspace
                        .views
                        .get(output.0.as_str())
                        .map(String::as_str)
                        != Some(workspace.as_str())
                } else {
                    self.effective_view(&output).as_deref() != Some(workspace.as_str())
                };
                if !user_departed && (observed_hit || retained_hit) && view_differs {
                    let operation_id = format!("op-dpv-{epoch}-{index}");
                    self.retain_policy_view(&output, &workspace, operation_id.clone());
                    if return_hit {
                        self.scratch.return_policy_view_ops.push(operation_id);
                    }
                }
            }
        }
        // Returning-display active view (see
        // `apply_return_active_views` in the native lookup module).
        self.apply_return_active_views(fresh_active_views, &focused_hit_outputs, epoch);
        // Policy member transfers: one stable membership-only intent per
        // affected member.
        for (index, (window, target, source)) in fresh_members.into_iter().enumerate() {
            let operation_id = format!("op-hp-{epoch}-{index}");
            self.world.settlement.retained.retain(|r| {
                let replaced = matches!(&r.target.kind, TransferKind::Window(w) if w == &window);
                // The collectors skip non-policy flights and policy
                // mints never follow.
                debug_assert!(!replaced || !r.target.follow);
                !replaced
            });
            self.world.settlement.retained.push(RetainedTransfer {
                target: TransferTarget {
                    operation_id,
                    kind: TransferKind::Window(window),
                    target_output: target.output,
                    target_workspace: target.workspace.0,
                    follow: false,
                    held: false,
                },
                policy: true,
                fresh_placement: false,
                command_seq: None,
                source_output: source.output,
                source_workspace: source.workspace.0,
                members: Vec::new(),
                migration_refill: None,
                migration_parent_op: None,
                migration_initial_empty: false,
                migration_source_index: None,
                migration_source_view: None,
                migration_target_view: None,
                migration_terminal: None,
                migration_selection_rev: None,
                pending_member: None,
                member_predecessors: Vec::new(),
                predecessor_overflowed: false,
                pending_members: BTreeMap::new(),
                pending_view: None,
                detached_destination: None,
                swap: None,
            });
        }
        // Tiling seeds for new logical ids; prune keys outside all rings
        // so a reused id reseeds from the current default.
        let mut ringed: BTreeSet<DomainKey> = BTreeSet::new();
        for (output, ring) in &self.world.workspace.mapping {
            for id in ring {
                ringed.insert(DomainKey {
                    output: OutputId(output.clone()),
                    workspace: WorkspaceId(id.clone()),
                });
            }
        }
        self.world
            .workspace
            .tiling
            .retain(|key, _| ringed.contains(key));
        let seed = if self.connection.default_tiled() {
            TilingMode::Tiled
        } else {
            TilingMode::Floating
        };
        // In Shared mode a workspace with an explicit entry on another
        // output inherits that mode here (first live output in sorted
        // order, mirroring the post-convergence fill), so a joining
        // display's scope is already floating/tiled correctly when
        // `floating_scopes` is rebuilt later this report. Leaving the
        // key unseeded until the post fill tiled windows on a joining
        // display in the same report the mirror later marked floating.
        let shared = matches!(
            self.connection.workspace_mode_setting(),
            crate::workspace_scope::WorkspaceMode::Shared
        );
        let mut shared_ordered = live.clone();
        shared_ordered.sort();
        for key in ringed {
            let inherited = (shared)
                .then(|| {
                    shared_ordered
                        .iter()
                        .filter(|output| *output != &key.output.0)
                        .find_map(|output| {
                            self.world.workspace.tiling.get(&DomainKey {
                                output: OutputId(output.clone()),
                                workspace: key.workspace.clone(),
                            })
                        })
                        .copied()
                        .or_else(|| {
                            self.world
                                .workspace
                                .tiling
                                .iter()
                                .find_map(|(existing, mode)| {
                                    (existing.workspace == key.workspace
                                        && existing.output != key.output)
                                        .then_some(*mode)
                                })
                        })
                })
                .flatten();
            let mode = inherited.unwrap_or(seed);
            self.world.workspace.tiling.entry(key).or_insert(mode);
        }
        // View sanity: invalid views use the known-echo fallback.
        for output in &live {
            let valid = self.world.workspace.views.get(output).is_some_and(|view| {
                self.world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(|ring| ring.contains(view))
            });
            if !valid {
                if let Some(fallback) = self.preferred_view_fallback(output) {
                    self.world.workspace.views.insert(output.clone(), fallback);
                } else {
                    self.world.workspace.views.remove(output);
                }
            }
        }
        // Prune retained output facts to live screens plus displaced
        // origins still needing placement. A report with no readable
        // screen (genuine zero-screen or held screens only) also
        // protects the facts of outputs whose rings still sit in the
        // mapping: no displacement can snapshot their physical
        // identities yet, and a later replacement-only report needs
        // them before the displaced rule takes over. Facts outside
        // the mapping carry no ring awaiting placement and retire
        // here; protected facts retire once screens return, via the
        // live/displaced rule (or on the origin's return).
        let no_readable_screen = self.world.staged.screens.is_empty();
        let workspace = &mut self.world.workspace;
        workspace.output_facts.retain(|output, _| {
            live_set.contains(output.as_str())
                || workspace.displaced.contains_key(output)
                || (no_readable_screen && workspace.mapping.contains_key(output))
        });
    }

    /// Return true if `candidate` is already present anywhere in the world
    /// across all outputs, rings, displaced origins, tiling/focus/layout keys,
    /// or retained settlement/selection state.
    fn workspace_id_in_use(&self, candidate: &str) -> bool {
        if self
            .world
            .workspace
            .mapping
            .values()
            .any(|ring| ring.iter().any(|id| id == candidate))
            || self
                .world
                .workspace
                .views
                .values()
                .any(|id| id == candidate)
            || self.world.workspace.displaced.values().any(|entry| {
                entry.workspaces.iter().any(|id| id == candidate)
                    || entry.owned.iter().any(|id| id == candidate)
            })
            || self
                .world
                .workspace
                .tiling
                .keys()
                .any(|key| key.workspace.0 == candidate)
            || self
                .world
                .workspace
                .members
                .values()
                .any(|member| member.home.workspace.0 == candidate)
            || self.world.layout.has_workspace(candidate)
            || self
                .world
                .focus
                .last_active_window
                .keys()
                .any(|key| key.workspace.0 == candidate)
            || self
                .world
                .focus
                .batch_base_focus
                .keys()
                .any(|key| key.workspace.0 == candidate)
            || self
                .world
                .floating_scopes
                .iter()
                .any(|key| key.workspace.0 == candidate)
            || self
                .world
                .hold_reasons
                .keys()
                .any(|key| key.workspace.0 == candidate)
        {
            return true;
        }
        let s = &self.world.settlement;
        s.retained.iter().any(|r| {
            r.target.target_workspace == candidate
                || r.source_workspace == candidate
                || r.migration_refill.as_deref() == Some(candidate)
        }) || s.retained_states.values().any(|b| match b.clear_meta() {
            Some(crate::world_state::ClearProvenance::Directional(c)) => {
                c.home.workspace.0 == candidate || c.view.as_deref() == Some(candidate)
            }
            Some(crate::world_state::ClearProvenance::Born(b)) => b.home.workspace.0 == candidate,
            None => false,
        }) || s
            .retained_creations
            .iter()
            .any(|c| c.logical_workspace == candidate)
            || s.pending_source_releases
                .iter()
                .any(|(_, ws)| ws == candidate)
            || self.is_shared_slot_bound(candidate)
            || s.last_views.iter().any(|(output, view)| {
                matches!(
                    view,
                    crate::world_report::ViewRef::Native { workspace, .. }
                        if self
                            .native_logical(output, workspace.as_str())
                            .as_deref()
                            == Some(candidate)
                )
            })
            || s.native_map.values().any(|ws| ws == candidate)
            || s.retired_natives.values().any(|ws| ws == candidate)
            || self
                .scratch
                .pending_forget
                .iter()
                .any(|(key, _)| key.workspace.0 == candidate)
            || self
                .scratch
                .pending_selection
                .as_ref()
                .is_some_and(|pending| pending.uses_workspace(candidate))
            || self
                .scratch
                .pending_policy_selections
                .iter()
                .any(|pending| pending.uses_workspace(candidate))
            || s.selection_targets
                .values()
                .any(|target| target.uses_workspace(candidate))
            || s.level_targets
                .values()
                .any(|target| target.uses_workspace(candidate))
            || s.retained_selection
                .values()
                .any(|retained| retained.uses_workspace(candidate))
            || s.selection_scopes
                .values()
                .any(|scope| scope.uses_workspace(candidate))
    }

    /// Mint one fresh trailing logical workspace on `output`: stable `ws-<n>`
    /// id, ring push, and tiling seed from `default_tiled`. Uses the monotonic
    /// `creation_counter`, skipping any id already in use anywhere across the
    /// world (all outputs, rings, displaced origins, tiling/layout/focus keys,
    /// and retained settlement/selection state). Explicit/command-created ids are
    /// never renamed; only the newly minted trailing id advances past
    /// collisions. `None` on counter exhaustion (`u64::MAX`, never wraps or
    /// reuses).
    pub(crate) fn create_trailing_workspace(
        &mut self,
        output: &OutputId,
        default_tiled: bool,
    ) -> Option<String> {
        let id = self.reserve_trailing_workspace(output, default_tiled)?;
        self.world
            .workspace
            .mapping
            .entry(output.0.clone())
            .or_default()
            .push(id.clone());
        Some(id)
    }

    pub(crate) fn reserve_trailing_workspace(
        &mut self,
        output: &OutputId,
        default_tiled: bool,
    ) -> Option<String> {
        let id = loop {
            if self.world.workspace.creation_counter == u64::MAX {
                return None;
            }
            let next = self.world.workspace.creation_counter.saturating_add(1);
            self.world.workspace.creation_counter = next;
            let candidate = format!("ws-{next}");
            if !self.workspace_id_in_use(&candidate) {
                break candidate;
            }
        };
        let key = DomainKey {
            output: output.clone(),
            workspace: WorkspaceId(id.clone()),
        };
        self.world
            .workspace
            .tiling
            .entry(key)
            .or_insert(if default_tiled {
                TilingMode::Tiled
            } else {
                TilingMode::Floating
            });
        Some(id)
    }

    /// Source-refill view for one migration: the still-valid unrelated
    /// source current (staged echo, else core view) when it differs from the
    /// migrated id, else the per-output previous live logical id (MRU
    /// setting), else the last remaining ring member. `None` when no other
    /// member lives. Native-free outputs stage no echoes, so the core view
    /// decides there; host-owned outputs read the staged native echo.
    pub(crate) fn logical_source_refill(
        &self,
        source_output: &OutputId,
        migrated: &str,
    ) -> Option<String> {
        let ring = self.world.workspace.mapping.get(&source_output.0)?;
        let candidates: Vec<String> = ring
            .iter()
            .filter(|id| id.as_str() != migrated)
            .cloned()
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let current = self
            .known_echo(source_output)
            .or_else(|| self.world.workspace.views.get(&source_output.0).cloned());
        if let Some(current) = current
            && current != migrated
            && candidates.iter().any(|id| id == &current)
        {
            return Some(current);
        }
        match crate::workspace_scope::MigrationRefill::from(
            self.connection.settings.migration_refill,
        ) {
            crate::workspace_scope::MigrationRefill::MostRecentlyUsed => {
                if let Some(prev) = self.world.workspace.history.previous(&source_output.0)
                    && prev != migrated
                    && candidates.iter().any(|id| id == &prev)
                {
                    return Some(prev);
                }
                candidates.last().cloned()
            }
            crate::workspace_scope::MigrationRefill::LastRemaining => candidates.last().cloned(),
        }
    }

    /// At-most-once fresh-admission focus intent (D4): the genuinely new
    /// lifetime admitted by this report's sweep, tiled or floated alike,
    /// carries one Focus effect even when the incoming native report still
    /// focuses the previous tile. The adapter owns native activation
    /// through the existing one-shot machinery (`issued_revision`
    /// watermark, spent-before-dispatch, lost/stale drops); no persistent
    /// focus desired exists.
    ///
    /// At most one candidate per report: the last newcomer in staged order
    /// that is not withheld (new birth order; the D2 fallback anchor is
    /// retained state, never a candidate). Automatic fixed-size floats
    /// (retained classifier origin, D8) are skipped and spent during
    /// selection, so a withheld newcomer never displaces an ordinary one
    /// in the same batch; explicit tile wins stay ordinary.
    /// Fresh seeds emit nothing (no retained session means
    /// startup, restart, or disable/enable re-adoption, where the observed
    /// native focus stays authoritative), except the first fresh map into
    /// a previously reported empty readable controlled tiled domain: the
    /// prior accepted report proves the empty roster there, so the newly
    /// arrived lifetime focuses once. A workspace with no prior roster, a
    /// recovered unreadable scope, or a prior held/untouched scope never
    /// infers birth by absence. Re-observation, shrink evictions
    /// (D7 victims are retained), closes, gap/bounds edits, settings Apply,
    /// explicit tile retries, held scopes, and floating scopes emit
    /// nothing: only a retained domain gaining an unknown lifetime.
    /// A mid-gesture newcomer spends without emitting (never replayed),
    /// and an unexplained fit-excluded newcomer (game/overlay with no
    /// floating, fullscreen, or maximized origin) never takes automatic
    /// activation; normalized ordinary floats stay eligible.
    /// D01 native activation ownership: a newcomer admitted behind a
    /// fullscreen/maximized sibling never takes automatic activation
    /// either (the host owns activation away from a protected overlay);
    /// the suppressed intent spends without emitting, never retried.
    /// Windows under an outstanding transfer never count (cross-domain
    /// arrivals settle through the transfer, never a focus steal). Spent
    /// intents prune on close, so a reused id focuses again as a fresh
    /// newcomer. The typed [`EffectCause::AutomaticAdmission`] marks
    /// admission policy while the `af-<token>` id spelling stays opaque
    /// (never prefix-based authority); the token is the first
    /// automatic-focus candidate's issuing revision interned per live
    /// lifetime (see [`crate::world_focus`]), never the window spelling,
    /// so maximum-length subjects stay within the opaque bound. Diagnostic
    /// float origin is never consulted.
    pub(crate) fn take_admission_focus(
        &mut self,
        known_before: &BTreeMap<DomainKey, BTreeSet<String>>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Vec<OneShotEffect> {
        let mut known_now: BTreeSet<String> = BTreeSet::new();
        let mut current: BTreeMap<DomainKey, BTreeSet<String>> = BTreeMap::new();
        for key in self.world.layout.domain_keys() {
            if !self.world.layout.contains_domain(&key) {
                continue;
            }
            let mut known = BTreeSet::new();
            for window in self.world.layout.tiled_windows(&key) {
                known.insert(window.0.clone());
                known_now.insert(window.0.clone());
            }
            for window in self.world.layout.exception_windows(&key) {
                known.insert(window.0.clone());
                known_now.insert(window.0.clone());
            }
            for window in self.world.layout.minimized_windows(&key) {
                known_now.insert(window.0.clone());
            }
            for window in self.world.layout.suppressed_exception_windows(&key) {
                known.insert(window.0.clone());
                known_now.insert(window.0.clone());
            }
            current.insert(key, known);
        }
        // Retain the spent mark while the lifetime is live in any source;
        // close or proven complete absence prunes, incomplete proves
        // nothing. Direct borrowed lookups, no per-report sets.
        let inventory_complete = self.world.staged.observation.inventory_complete;
        {
            let spent = &mut self.world.focus.admission_focus_spent;
            let staged = &self.world.staged;
            let members = &self.world.workspace.members;
            spent.retain(|id| {
                let id = id.as_str();
                !staged.closes.contains(id)
                    && (!inventory_complete
                        || known_now.contains(id)
                        || members.contains_key(id)
                        || staged.facts.contains_key(id)
                        || staged.excluded.contains(id)
                        || staged.held_windows.iter().any(|held| held.window.0 == id))
            });
        }
        // Bootstrap adoption stays quiet and seeds every live lifetime
        // spent (homing derives from facts, so facts cover held scopes).
        if !self.world.placement_bootstrapped {
            if inventory_complete {
                let spent = &mut self.world.focus.admission_focus_spent;
                spent.extend(
                    known_now
                        .iter()
                        .cloned()
                        .chain(self.world.workspace.members.keys().map(|id| id.0.clone()))
                        .chain(self.world.staged.facts.keys().map(|id| id.0.clone()))
                        .chain(
                            self.world
                                .staged
                                .held_windows
                                .iter()
                                .map(|held| held.window.0.clone()),
                        )
                        .chain(self.world.staged.excluded.iter().map(|id| id.0.clone())),
                );
            }
            return Vec::new();
        }
        if !inventory_complete {
            return Vec::new();
        }
        let transferred: BTreeSet<&str> = self
            .world
            .settlement
            .retained
            .iter()
            .flat_map(|retained| match &retained.target.kind {
                TransferKind::Window(window) => vec![window.0.as_str()],
                // Outstanding whole-workspace migration members (aligned
                // mode) settle through the transfer, never a focus steal:
                // disjoint migrations retain no members, so this arm is
                // empty there.
                TransferKind::Migration => retained
                    .members
                    .iter()
                    .map(|window| window.0.as_str())
                    .collect(),
                TransferKind::View => Vec::new(),
            })
            .collect();
        let mut newcomer: Option<(WindowId, DomainKey)> = None;
        // Sticky lifetimes follow the current view without members-map
        // homing, so a view switch restages an already-known sticky in a
        // domain that never held it. That move is visibility, never a
        // birth: only a sticky unknown to every retained session counts
        // as a new admission. Ordinary windows keep per-domain diffing.
        let known_anywhere: BTreeSet<&str> = known_before
            .values()
            .flat_map(|known| known.iter().map(String::as_str))
            .collect();
        for domain in &self.world.staged.domains.clone() {
            if !domain.readable
                || self.world.floating_scopes.contains(&domain.key)
                || held_scopes.contains(&domain.key)
            {
                continue;
            }
            // A domain with no retained session is a fresh seed (bootstrap,
            // restart, disable/enable re-adoption) with one exception: a
            // previously accepted empty controlled logical workspace proves
            // its empty roster through the prior reply, so the first fresh
            // map there still counts as admission.
            let known = known_before.get(&domain.key);
            if known.is_none() && !self.prior_empty_controlled(&domain.key) {
                continue;
            }
            // A displayed detached fullscreen surface replaces the
            // regular workspace on this output, so the domain is not
            // the shown one even when the effective view still names it.
            let domain_active =
                self.effective_view(&domain.key.output).as_deref()
                    == Some(domain.key.workspace.0.as_str())
                    && !self.world.staged.observation.native.iter().any(|row| {
                        row.output == domain.key.output && row.detached_current.is_some()
                    });
            let empty = BTreeSet::new();
            let before: &BTreeSet<String> = known.unwrap_or(&empty);
            let converged = current.get(&domain.key);
            for window in &domain.windows {
                let id = window.window.0.as_str();
                // Spent lifetimes never qualify again; filtering here
                // keeps a revealed peer from shadowing a genuine newcomer.
                if self.world.focus.admission_focus_spent.contains(id) {
                    continue;
                }
                if before.contains(id)
                    || (transferred.contains(id)
                        && !self.scratch.placed_births.contains(&window.window))
                {
                    continue;
                }

                // Disconnect rehoming is never a fresh admission: members
                // carried off a removed output by this report's
                // displacement spend here without emitting, so a survivor
                // landing on a previously empty controlled unit never
                // replays as a newcomer on a later report either.
                if self
                    .world
                    .workspace
                    .displaced_rehomed
                    .contains(&window.window)
                {
                    self.world
                        .focus
                        .admission_focus_spent
                        .insert(window.window.0.clone());
                    continue;
                }
                if window.sticky && known_anywhere.contains(id) {
                    continue;
                }
                // Reprojection changes a known lifetime's logical home;
                // completion of a shared native move is not admission.
                if self.connection.shared_roster_slots()
                    && (known_anywhere.contains(id)
                        || self.world.workspace.members.contains_key(&window.window))
                {
                    continue;
                }
                // Safety priority: an unexplained fit-excluded newcomer
                // (game/overlay with no floating, fullscreen, or
                // maximized origin) never takes automatic activation,
                // mirroring the send path's no-automatic-permission
                // refusal. A normalized ordinary float (floating with an
                // origin) stays eligible, capacity floats alike; only
                // the unsafe shape is skipped, never the latest
                // eligible newcomer.
                if window.fit_excluded
                    && !window.floating
                    && !window.fullscreen
                    && !window.maximized
                {
                    continue;
                }
                if converged.is_some_and(|known| known.contains(id)) {
                    // Automatic fixed-size floats never take admission
                    // focus (D8): the retained classifier origin decides,
                    // never raw hints, so hint loss still withholds and
                    // born-fullscreen bypasses stay ordinary. An explicit
                    // tile win (D3) is ordinary admission and keeps its
                    // intent. Each withheld newcomer is converged, so the
                    // post-choice known_now marking below spends it
                    // without replay, while selection continues to the last
                    // non-withheld newcomer, preserving ordinary selection.
                    if self.world.layout.contains_domain(&domain.key)
                        && self
                            .world
                            .layout
                            .is_automatic_fixed_float(&domain.key, &window.window)
                        && !self
                            .world
                            .layout
                            .has_fixed_tile_override(&domain.key, &window.window)
                    {
                        continue;
                    }
                    // REQ-INS-07b: a newcomer homed on an inactive workspace
                    // (not currently displayed on its output) must not steal
                    // focus or trigger a view switch; the post-choice
                    // marking spends each inactive birth so it never
                    // replays on later selection and never overrides an
                    // eligible active newcomer.
                    if !domain_active {
                        continue;
                    }
                    newcomer = Some((window.window.clone(), domain.key.clone()));
                }
            }
        }
        // Spend every converged lifetime known this report after the
        // choice: burst losers, fresh seeds, and settled transfers never
        // replay. Explicit pending focus never consults this set.
        self.world
            .focus
            .admission_focus_spent
            .extend(known_now.iter().cloned());
        let Some((target, target_key)) = newcomer else {
            return Vec::new();
        };
        // D01 native activation ownership: never force activation away
        // from a protected overlay. A fullscreen/maximized sibling in the
        // newcomer's own domain owns host activation, denial, and
        // explicit switching; the automatic intent spends without
        // emitting and is never retried. Explicit user focus/send
        // shortcuts ride commands, never this path.
        if self.world.staged.domains.iter().any(|domain| {
            domain.key == target_key
                && domain.windows.iter().any(|window| {
                    window.window != target
                        && (window.fullscreen || window.maximized)
                        && (self.retained_detached_home(&window.window).is_none()
                            || self.window_detached_surface_displayed(&window.window))
                })
        }) {
            return Vec::new();
        }
        // Focused-fullscreen pause mirrors `validate_pending_focus`:
        // admission spends here rather than minting a winner that
        // publish-time validation would fence after the logical cursor
        // has already advanced to the newcomer.
        if crate::world_cursor::cursor_game_paused(self) {
            return Vec::new();
        }
        // Focused float/sticky ownership: never activate a newcomer over
        // a different focused floating/sticky window; the intent spends
        // without emitting and is never retried. An empty or unknown
        // foreground imposes no shape, and focusing the already-focused
        // window itself is unaffected.
        if !self.world.staged.observation.focused_global.is_empty()
            && self.world.staged.observation.focused_global != target.0
        {
            let focused = WindowId(self.world.staged.observation.focused_global.clone());
            let shape = self.derived_for(&focused);
            if shape.floating || shape.sticky {
                return Vec::new();
            }
        }
        // Normative automatic target restrictions: never a sticky target,
        // and an ordinary float never carries fullscreen/maximized/sticky.
        // Each withheld birth spends here so it never replays. A maximized
        // tiled newcomer stays an ordinary automatic target: the maximized
        // veto rides the float exception only, never a blanket veto.
        {
            let shape = self.derived_for(&target);
            let raw = self.world.staged.facts.get(&target);
            let sticky = shape.sticky || raw.is_some_and(|fact| fact.sticky == Some(true));
            let float_overlay = shape.floating
                && (shape.overlay_fullscreen
                    || shape.overlay_maximized
                    || raw.is_some_and(|fact| {
                        fact.fullscreen == Some(true) || fact.maximized == Some(true)
                    }));
            if sticky || float_overlay {
                return Vec::new();
            }
        }
        // The gesture barrier spends honestly: a newcomer arriving
        // mid-gesture drops its activation here and never replays it on
        // a later report (safety over liveness; the at-most-once
        // watermark still records it as spent).
        if self.world.staged.gesture_barrier {
            return Vec::new();
        }
        let token = self.automatic_focus_token(&target);
        vec![OneShotEffect {
            id: format!("af-{token}"),
            kind: EffectKind::Focus,
            target,
            issued_revision: self.world.state_revision + 1,
            cause: EffectCause::AutomaticAdmission,
            command_seq: None,
            await_shown: false,
        }]
    }

    /// Prior proof that `key` was a controlled, empty logical workspace:
    /// the last accepted publication carried the scope controlled with
    /// no window rows homed there. Read from the retained prior-accepted
    /// context, never from the typed replay cache. Anything else (no
    /// prior acceptance, prior scope absent/held/untouched, prior roster
    /// non-empty) is not birth evidence: truly unknown rosters never
    /// infer admission by absence.
    fn prior_empty_controlled(&self, key: &DomainKey) -> bool {
        self.world.prior_context.empty_controlled.contains(key)
    }

    /// Closed ids converged for one staged domain: explicit closes homed
    /// here, plus every lifetime the retained layout still holds in this
    /// domain (leaves, exceptions, suppressed records, minimized slots)
    /// that is explicitly closed or safety/own-process excluded. For
    /// non-member lifetimes held as a leaf, exception or suppressed
    /// record, complete-inventory absence without a held row also
    /// converges as closed (the lifetime-prune reading of absence).
    /// Minimized restore slots are excluded from that inference: a
    /// departed member's slot is retained restore state, not a close,
    /// and dropping it would retire its domain. Member departures keep
    /// the hidden/slot semantics membership settlement already owns.
    /// A homeless pinned lifetime has no staged home, so its close
    /// never arrives via `domain.closed`; without this lane convergence
    /// would store a restore slot for its leaf and keep publishing a
    /// minimized-hold row. Exclusions and complete-inventory departures
    /// never enter or keep membership, so the sweep drops their slots
    /// exactly like a close; this authorizes no native close, only slot
    /// removal.
    pub(crate) fn closed_for_domain(&self, domain: &StagedDomain) -> Vec<WindowId> {
        let mut closed = domain.closed.clone();
        if !self.world.layout.contains_domain(&domain.key) {
            return closed;
        }
        let held_here = |id: &WindowId| {
            self.world.layout.is_tiled_window(&domain.key, id)
                || self.world.layout.is_exception(&domain.key, id)
                || self.world.layout.has_suppressed_exception(&domain.key, id)
                || self.world.layout.has_minimized_slot(&domain.key, id)
        };
        for id in self
            .world
            .staged
            .closes
            .iter()
            .chain(self.world.staged.excluded.iter())
        {
            if !closed.contains(id) && held_here(id) {
                closed.push(id.clone());
            }
        }
        // Borrowed lanes only: clone an id solely when it is actually
        // converged as closed (the `closed` membership check dedups
        // across lanes), so complete captures allocate nothing here.
        // Minimized restore slots deliberately stay out of this
        // inference (see the fn doc).
        if self.world.staged.observation.inventory_complete {
            let layout = self.world.layout();
            let candidates = layout
                .tiled_windows(&domain.key)
                .chain(layout.exception_windows(&domain.key))
                .chain(layout.suppressed_exception_windows(&domain.key));
            for id in candidates {
                if closed.contains(id)
                    || self.world.workspace.members.contains_key(id)
                    || self.world.staged.facts.contains_key(id)
                    || self
                        .world
                        .staged
                        .held_windows
                        .iter()
                        .any(|held| &held.window == id)
                {
                    continue;
                }
                closed.push(id.clone());
            }
        }
        closed
    }

    /// Reconcile one readable staged domain through the retained layout
    /// sweep. Failures hold the scope explicitly; floating callers never
    /// reach here. A gesture (`gesture_barrier`) without an explicit
    /// layout drag defers geometric capacity repair (D7): when the carried
    /// bounds/gaps changed, membership still converges at the retained
    /// geometry, but gap adoption and victim repair wait for the first
    /// report after the gesture clears. The scope holds as
    /// [`HoldReason::GestureBarrier`] with topology/order retained, so no
    /// float intent persists mid-gesture and no classification runs.
    /// Unchanged shapes converge exactly as without the barrier.
    pub(crate) fn sweep_domain(
        &mut self,
        domain: &StagedDomain,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) {
        self.sweep_domain_with_float_source(domain, held_scopes, None);
    }

    /// An open composed gesture can shield layout at its start home even
    /// after native observations move logical membership to the target.
    pub(crate) fn sweep_domain_with_float_source(
        &mut self,
        domain: &StagedDomain,
        held_scopes: &mut BTreeSet<DomainKey>,
        gesture_source: Option<(&WindowId, &DomainKey)>,
    ) {
        let key = domain.key.clone();
        let staged_domain = OutputDomain {
            id: key.output.clone(),
            workspace: key.workspace.clone(),
            bounds: domain.bounds,
            gap: domain.gap,
            adjacent: BTreeMap::new(),
        };
        // Retained layout tracks the outer-inset work area. Inset exhaustion
        // holds geometrically (capacity B), never seeds an empty domain or
        // drops retained topology. This protected hold stands even
        // mid-gesture: the barrier defers repair, never exhaustion.
        let Some(inset) = inset_world_domain(&staged_domain, domain.outer_gap) else {
            self.world
                .hold_reasons
                .insert(key.clone(), HoldReason::ConstraintClamp);
            held_scopes.insert(key);
            return;
        };
        if self.defer_gesture_repair(domain, &inset, held_scopes) {
            return;
        }
        // Gap/bounds changes adopt through the topology-preserving
        // update-gaps path (legacy parity); unchanged shapes reconcile.
        // Unknown domains reconcile (fresh seed), never update-gaps
        // (which refuses unknown domains so the fresh route seeds them).
        let prior_geometry = self.world.layout.domain_geometry(&key);
        let is_update_gaps = match (prior_geometry, self.world.layout.domain_outer_gap(&key)) {
            (Some((bounds, gap)), Some(outer)) => {
                bounds != inset.bounds || gap != inset.gap || outer != domain.outer_gap
            }
            _ => false,
        };
        let retained_focus = self
            .world
            .layout
            .focus_leaf(&key)
            .and_then(|focus_leaf| self.world.layout.window_for_leaf(&key, focus_leaf));
        let windows = self.shielded_windows(&domain.key, &domain.windows);
        let closed_windows = self.closed_for_domain(domain);
        if !is_update_gaps {
            // Conservative live-state no-op: proven unchanged domains skip
            // convergence and projection entirely. Every other case (and every
            // uncertainty) keeps the ordinary path below.
            if self.world.layout.try_unchanged_reconcile(
                &key,
                inset.bounds,
                inset.gap,
                domain.outer_gap,
                &domain.focused,
                &windows,
                &closed_windows,
            ) {
                #[cfg(test)]
                TEST_SWEEP_SKIP_HITS.with(|hits| hits.set(hits.get() + 1));
                return;
            }
            if let Err(hold) = self.run_reconcile_sweep(
                &inset,
                domain.outer_gap,
                &domain.focused,
                &windows,
                &closed_windows,
            ) {
                self.world.hold_reasons.insert(key.clone(), hold);
                held_scopes.insert(key);
                return;
            }
        } else {
            let suppressed = self.suppressed_for(&key, &closed_windows);
            if let Err(failure) = self
                .world
                .layout
                .converge_retained_observation_with_suppressed(
                    &key,
                    &windows,
                    &domain.focused,
                    &closed_windows,
                    &suppressed,
                )
            {
                self.world.hold_reasons.insert(
                    key.clone(),
                    Self::classify_sweep_hold(SweepFailure::Layout(failure)),
                );
                held_scopes.insert(key);
                return;
            }
            if let Err(failure) = self.world.layout.update_domain_gaps(
                &key,
                inset.bounds,
                inset.gap,
                domain.outer_gap,
                &domain.focused,
                &windows,
            ) {
                self.world.hold_reasons.insert(
                    key.clone(),
                    Self::classify_sweep_hold(SweepFailure::Layout(failure)),
                );
                held_scopes.insert(key);
                return;
            }
        }
        // A retained float observed on a destination that already has a
        // layout (or converges a fresh one) has no placement after ordinary
        // convergence. The native crossing already moved it: adopt each
        // mover's observed frame rather than issuing a write, retiring only
        // that mover's source record. Use the gesture's start home when
        // shielded, otherwise pre-sweep membership: the source domain may
        // already have converged empty.
        if !held_scopes.contains(&key)
            && self.world.staged.observation.inventory_complete
            && !self.world.workspace.is_floating(&key)
        {
            for entry in &windows {
                if !entry.floating
                    || entry.sticky
                    || entry.fullscreen
                    || entry.maximized
                    || self
                        .world
                        .runtime
                        .composed_maximized
                        .contains(&entry.window)
                    || self.is_held_window(&entry.window)
                {
                    continue;
                }
                let Some(fact) = self.world.staged.facts.get(&entry.window) else {
                    continue;
                };
                if fact.output.as_ref() != Some(&key.output) {
                    continue;
                }
                let Some(source) = gesture_source
                    .filter(|(window, _)| *window == &entry.window)
                    .map(|(_, home)| home)
                    .or_else(|| {
                        self.world
                            .workspace
                            .members
                            .get(&entry.window)
                            .filter(|member| member.floating && !member.minimized)
                            .map(|member| &member.home)
                    })
                else {
                    continue;
                };
                if source == &key {
                    continue;
                }
                if self.world.layout.adopt_rehomed_float_placement(
                    source,
                    &key,
                    &entry.window,
                    entry.rect,
                ) {
                    self.world
                        .settlement
                        .retained_floats
                        .retain(|pending| pending.window != entry.window);
                }
            }
        }
        // Safety-exclusion focus hold: the retained focus converged away as a
        // safety/own-process exclusion (never an explicit positive close) with
        // no observed focus. The scope stays fenced until the adapter proves
        // focus, even though an explicit positive close of the focus reflows
        // readable. Convergence already ran, so the slot is retired; only
        // publication holds.
        if domain.focused.0.is_empty()
            && let Some(window) = retained_focus
            && self.world.staged.excluded.contains(&window)
            && !domain.closed.contains(&window)
        {
            self.world
                .hold_reasons
                .insert(key.clone(), HoldReason::Unreadable);
            held_scopes.insert(key);
        }
    }

    fn run_reconcile_sweep(
        &mut self,
        domain: &OutputDomain,
        outer_gap: i32,
        focused: &WindowId,
        windows: &[EngineWindow],
        closed_windows: &[WindowId],
    ) -> Result<(), HoldReason> {
        let key = domain.key();
        // Compute the suppressed set before the disjoint check: still
        // parked records are absent from `windows`, so a visible
        // newcomer on a suppressed-only domain must not drop them.
        // Closed, departed, or otherwise unparked records yield an
        // empty set and the domain still drops.
        let suppressed = self.suppressed_for(&key, closed_windows);
        let disjoint = suppressed.is_empty()
            && !windows.is_empty()
            && self.world.layout.contains_domain(&key)
            && !windows.iter().any(|w| {
                self.world.layout.is_tiled_window(&key, &w.window)
                    || self.world.layout.is_exception(&key, &w.window)
                    || self.world.layout.has_suppressed_exception(&key, &w.window)
                    || self.world.layout.has_minimized_slot(&key, &w.window)
            });
        if disjoint {
            self.world.layout.drop_domain(&key);
        }
        if let Err(failure) = self
            .world
            .layout
            .converge_retained_observation_with_suppressed(
                &key,
                windows,
                focused,
                closed_windows,
                &suppressed,
            )
        {
            return Err(Self::classify_sweep_hold(SweepFailure::Layout(failure)));
        }
        match self.world.layout.reconcile_retained(
            &key,
            domain.bounds,
            domain.gap,
            outer_gap,
            focused,
            windows,
            closed_windows,
        ) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => self
                .world
                .layout
                .reconcile_fresh(domain, outer_gap, focused, windows)
                .map(|_| ())
                .map_err(|failure| Self::classify_sweep_hold(SweepFailure::Fresh(failure))),
            Err(failure) => Err(Self::classify_sweep_hold(SweepFailure::Retained(failure))),
        }
    }

    /// Gesture repair deferral for one domain (D7): true when the barrier
    /// owned this domain (the caller returns without sweeping further).
    /// Convergence-only at the retained bounds/gaps when those changed:
    /// membership still reconciles through the ordinary retained-geometry
    /// reconcile path (never adopting new gaps or running shape-change D7),
    /// then the scope holds as [`HoldReason::GestureBarrier`] with retained
    /// topology, order, focus, and float state untouched. Unchanged shapes
    /// return false so the ordinary sweep converges them fully (the barrier
    /// only withholds frame writes at publish). Fresh seeds (no retained
    /// domain) also return false. A failed convergence keeps its classified
    /// hold: the barrier postpones repair, never real failures.
    pub(crate) fn defer_gesture_repair(
        &mut self,
        domain: &StagedDomain,
        inset: &OutputDomain,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) -> bool {
        if !self.world.staged.gesture_barrier {
            return false;
        }
        let key = domain.key.clone();
        let Some((bounds, gap)) = self.world.layout.domain_geometry(&key) else {
            return false;
        };
        let Some(outer) = self.world.layout.domain_outer_gap(&key) else {
            return false;
        };
        if bounds == inset.bounds && gap == inset.gap && outer == domain.outer_gap {
            return false;
        }
        let windows = self.shielded_windows(&key, &domain.windows);
        let closed_windows = self.closed_for_domain(domain);
        let retained_domain = OutputDomain {
            id: key.output.clone(),
            workspace: key.workspace.clone(),
            bounds,
            gap,
            adjacent: BTreeMap::new(),
        };
        if let Err(hold) = self.run_reconcile_sweep(
            &retained_domain,
            outer,
            &domain.focused,
            &windows,
            &closed_windows,
        ) {
            self.world.hold_reasons.insert(key.clone(), hold);
            held_scopes.insert(key);
            return true;
        }
        self.world
            .hold_reasons
            .insert(key.clone(), HoldReason::GestureBarrier);
        held_scopes.insert(key);
        true
    }

    /// Re-sweep domains a command just re-tiled: the pre-command floating
    /// set skipped them, so without this pass a floating-to-tiled flip
    /// would publish no session rows until the next report. Only domains
    /// floating before the command and tiled after sweep here, so command
    /// releases and ordinary failures are never resurrected.
    pub(crate) fn resweep_retiled(
        &mut self,
        held_scopes: &mut BTreeSet<DomainKey>,
        was_floating: &BTreeSet<DomainKey>,
    ) {
        let domains = self.world.staged.domains.clone();
        for domain in &domains {
            if !domain.readable {
                continue;
            }
            if !was_floating.contains(&domain.key)
                || self.world.floating_scopes.contains(&domain.key)
                || held_scopes.contains(&domain.key)
                || self.world.layout.contains_domain(&domain.key)
            {
                continue;
            }
            self.sweep_domain(domain, held_scopes);
        }
    }

    /// Observation presented to convergence for one staged domain:
    /// outstanding transfer windows are stripped from their source and
    /// presented at their target so committed retained topology survives
    /// actuation lag. Whole-workspace migration members shield per member:
    /// delayed members still observed at the source strip there and inject
    /// at the target so the relocated tree/order/shares survive; arrived
    /// members already at the target stay (never duplicated); explicitly
    /// closed and externally moved members never inject (newer input wins,
    /// never fought). Absent members without a close carry no geometry and
    /// never infer closure. Windows with an outstanding explicit
    /// float-placement target are presented as floating so convergence
    /// retains the committed exception (and its exact geometry) instead of
    /// re-admitting them tiled from a stale non-floating observation: a
    /// lost placement reply must not dissolve the target it never
    /// delivered.
    pub(crate) fn shielded_windows(
        &self,
        key: &DomainKey,
        windows: &[EngineWindow],
    ) -> Vec<EngineWindow> {
        let mut out: Vec<EngineWindow> = windows
            .iter()
            .filter(|window| {
                if self
                    .world
                    .settlement
                    .retained
                    .iter()
                    .any(|r| match &r.target.kind {
                        TransferKind::Window(w) => {
                            w.0 == window.window.0
                                && !(r.target.target_output == key.output
                                    && r.target.target_workspace == key.workspace.0)
                        }
                        TransferKind::View | TransferKind::Migration => false,
                    })
                {
                    return false;
                }
                // Migration source shielding: strip surviving members still
                // listed at the source so delayed/partial observations never
                // rebuild the emptied source cell. Closed/externally-moved
                // members already dropped from `members`, and arrived members
                // are already absent here.
                !self.world.settlement.retained.iter().any(|r| {
                    matches!(&r.target.kind, TransferKind::Migration)
                        && r.members.iter().any(|m| m.0 == window.window.0)
                        && ((r.source_output == key.output
                            && r.source_workspace == key.workspace.0)
                            || (self
                                .world
                                .settlement
                                .migration_lineages
                                .contains_key(&r.target.operation_id)
                                && (r.target.target_output != key.output
                                    || r.target.target_workspace != key.workspace.0)))
                })
            })
            .cloned()
            .collect();
        for entry in &mut out {
            if self
                .world
                .settlement
                .retained_floats
                .iter()
                .any(|held| held.window == entry.window)
            {
                entry.floating = true;
            }
        }
        // Raw fact index for injection: source-observed facts rehomed to
        // the swept key. Admitted facts only: held/excluded windows never
        // inject geometry.
        let mut by_id: BTreeMap<&WindowId, EngineWindow> = BTreeMap::new();
        for fact in self.world.staged.facts.values() {
            let derived = self.world.staged.derived.get(&fact.window);
            if derived.is_some_and(|cls| cls.hidden || cls.hold || cls.excluded) {
                continue;
            }
            let Some(rect) = fact.rect else {
                continue;
            };
            let Some(fact_output) = fact.output.as_ref() else {
                continue;
            };
            let Some(derived) = derived.copied() else {
                continue;
            };
            by_id.insert(
                &fact.window,
                EngineWindow {
                    window: fact.window.clone(),
                    output: fact_output.clone(),
                    workspace: WorkspaceId(String::new()),
                    rect,
                    floating: derived.floating,
                    fit_excluded: derived.fit_excluded,
                    fullscreen: derived.overlay_fullscreen,
                    maximized: derived.overlay_maximized,
                    sticky: derived.sticky,
                    fixed_auto: derived.fixed_auto,
                    fixed_suppress: derived.fixed_suppress,
                    hints: fact
                        .hints
                        .unwrap_or(crate::size_hints::WindowSizeHints::none()),
                },
            );
        }
        for retained in &self.world.settlement.retained {
            if let TransferKind::Window(window) = &retained.target.kind
                && retained.target.target_output == key.output
                && retained.target.target_workspace == key.workspace.0
                && !out.iter().any(|entry| entry.window == *window)
                && let Some(source) = by_id.get(window)
            {
                let mut injected = (*source).clone();
                injected.output = key.output.clone();
                injected.workspace = key.workspace.clone();
                out.push(injected);
            }
        }
        for retained in &self.world.settlement.retained {
            if !matches!(&retained.target.kind, TransferKind::Migration) {
                continue;
            }
            if retained.target.target_output != key.output
                || retained.target.target_workspace != key.workspace.0
            {
                continue;
            }
            let overlapping = self
                .world
                .settlement
                .migration_lineages
                .contains_key(&retained.target.operation_id);
            for member in &retained.members {
                if out.iter().any(|entry| entry.window == *member) {
                    continue;
                }
                let Some(observed) = by_id.get(member) else {
                    continue;
                };
                // Successors retain the members not released by settlement.
                // An ordinary migration injects only from its logical source.
                if overlapping
                    || (observed.output == retained.source_output
                        && self.staged_homing(member).is_some_and(|home| {
                            home.output == retained.source_output
                                && home.workspace.0 == retained.source_workspace
                        }))
                {
                    let mut injected = (*observed).clone();
                    injected.output = key.output.clone();
                    injected.workspace = key.workspace.clone();
                    out.push(injected);
                }
            }
        }
        // Stage 3b: merge retained learned minima into the normalized hint
        // vector before Engine projection, so proven app-held growth feeds
        // the actual desired layout (not only pair suppression). Declared
        // maxima contradictions keep the declared pair; infeasible minima
        // still project proportionally and flag overconstrained downstream.
        for entry in &mut out {
            let declared = entry.hints;
            entry.hints = self.effective_hints(&entry.window, declared);
        }
        out
    }
}

#[cfg(test)]
mod prior_empty_scope_tests {
    use super::*;
    use crate::world_engine::{KIND_REUSED, WorldOutcome};
    use crate::world_report::{AuthorityScope, ScopeAuthority, WorldCommand};
    use crate::world_v4_support_tests::{accepted, fact, report, report_full, screen};

    #[test]
    fn output_control_requires_exact_prior_workspace_row_for_empty_proof() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let initial = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        let reply = accepted(&mut engine, &initial);
        assert!(reply.scopes.iter().any(|scope| {
            scope.scope == AuthorityScope::Output(OutputId("out-a".to_owned()))
                && scope.authority == ScopeAuthority::Controlled
        }));

        let known_empty = reply
            .workspaces
            .iter()
            .find(|workspace| workspace.output == OutputId("out-a".to_owned()))
            .expect("published workspace row");
        assert!(engine.tx_ro(|tx| tx.prior_empty_controlled(&DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(known_empty.id.clone()),
        })));
        assert!(!engine.tx_ro(|tx| tx.prior_empty_controlled(&DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("newly-appearing".to_owned()),
        })));
    }

    #[test]
    fn cleared_typed_cache_keeps_controlled_empty_proof() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let initial = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        let reply = accepted(&mut engine, &initial);
        let known_empty = reply
            .workspaces
            .iter()
            .find(|workspace| workspace.output == OutputId("out-a".to_owned()))
            .expect("published workspace row");
        let key = DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(known_empty.id.clone()),
        };
        assert!(engine.tx_ro(|tx| tx.prior_empty_controlled(&key)));
        // Test-only eviction of the typed replay cache: production keeps
        // full typed equality and the cached reply for duplicate checks.
        // The shared prior-context lane must not depend on those lanes.
        engine.clear_replay();
        assert!(engine.tx_ro(|tx| tx.prior_empty_controlled(&key)));
        assert!(!engine.tx_ro(|tx| tx.prior_empty_controlled(&DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("newly-appearing".to_owned()),
        })));
    }

    #[test]
    fn rejected_report_preserves_controlled_empty_proof() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let initial = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        let reply = accepted(&mut engine, &initial);
        let known_empty = reply
            .workspaces
            .iter()
            .find(|workspace| workspace.output == OutputId("out-a".to_owned()))
            .expect("published workspace row");
        let key = DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(known_empty.id.clone()),
        };
        // Reused sequence with different input refuses without adopting a
        // staged candidate, so prior accepted proof survives.
        let reused = report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            None,
            None,
        );
        match engine.handle_report(&reused, &[]).0 {
            WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, KIND_REUSED),
            other => panic!("expected reused refusal, got {other:?}"),
        }
        assert!(engine.tx_ro(|tx| tx.prior_empty_controlled(&key)));
    }

    #[test]
    fn consumed_command_report_refreshes_controlled_empty_proof() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let refused_focus = WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-zzz".to_owned())),
        };
        // Empty observation plus a refusing command: the refusal reply
        // still publishes the controlled-empty workspace and consumes the
        // command sequence.
        let first = report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            Vec::new(),
            Vec::new(),
            "",
            Some(1),
            Some(refused_focus),
        );
        let (outcome, settlements) = engine.handle_report(&first, &[]);
        match outcome {
            WorldOutcome::Accepted(_reply) => match settlements.first().map(|s| &s.disposition) {
                Some(crate::world_report::CommandDisposition::Refused(kind)) => {
                    assert_eq!(*kind, crate::world_report::CommandRejectKind::FocusUnknown)
                }
                other => panic!("expected focus refusal result, got {other:?}"),
            },
            other => panic!("expected accepted refusal reply, got {other:?}"),
        }
        // A redelivery reconciles observation only. The controlled-empty
        // proof must refresh from the consumed report's own publication.
        let redelivery = report(
            2,
            2,
            vec![screen("out-a", 0)],
            Vec::new(),
            Some(1),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-zzz".to_owned())),
            }),
        );
        match engine.handle_report(&redelivery, &[]).0 {
            WorldOutcome::CommandConsumed(reply) => {
                let known_empty = reply
                    .workspaces
                    .iter()
                    .find(|workspace| workspace.output == OutputId("out-a".to_owned()))
                    .expect("published workspace row");
                assert!(engine.tx_ro(|tx| tx.prior_empty_controlled(&DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(known_empty.id.clone()),
                })));
            }
            other => panic!("expected consumed command, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod live_output_order_tests {
    use super::*;
    use crate::world_report::{
        AuthorityScope, HeldScreenRow, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane,
    };
    use crate::world_report_v4_checks::{
        report_digest_v4 as report_digest, validate_report_v4_reason as validate_report_reason,
    };
    use crate::world_v4_support_tests::{report, screen};

    fn held(output: &str, ordinal: usize) -> HeldScreenRow {
        HeldScreenRow {
            output: OutputId(output.to_owned()),
            ordinal,
            diagnostic: RowDiagnostic {
                scope: AuthorityScope::Output(OutputId(output.to_owned())),
                row: RowDiagnosticLane::Screen,
                id: Some(output.to_owned()),
                kind: RowDiagnosticKind::InvalidFact,
            },
        }
    }

    #[test]
    fn mixed_valid_held_valid_restores_carried_order() {
        let mut staged = report(
            1,
            1,
            vec![screen("out-a", 0), screen("out-c", 800)],
            Vec::new(),
            None,
            None,
        );
        staged.held_screens = vec![held("out-b", 1)];
        assert_eq!(validate_report_reason(&staged), None);
        assert_eq!(
            WorldTransaction::live_output_order(&staged.screens, &staged.held_screens),
            vec!["out-a", "out-b", "out-c"]
        );
    }

    #[test]
    fn held_rows_at_either_end_merge_in_place() {
        let mut staged = report(1, 1, vec![screen("out-b", 0)], Vec::new(), None, None);
        staged.held_screens = vec![held("out-a", 0), held("out-c", 2)];
        // Carried order was [held out-a, valid out-b, held out-c]: the
        // valid row fills the single non-held slot in order.
        assert_eq!(validate_report_reason(&staged), None);
        assert_eq!(
            WorldTransaction::live_output_order(&staged.screens, &staged.held_screens),
            vec!["out-a", "out-b", "out-c"]
        );
    }

    #[test]
    fn out_of_range_or_duplicate_ordinals_refuse() {
        let mut staged = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        staged.held_screens = vec![held("out-b", 2)];
        assert_eq!(
            validate_report_reason(&staged),
            Some("held-ordinal-invalid")
        );
        let mut staged = report(1, 1, Vec::new(), Vec::new(), None, None);
        staged.held_screens = vec![held("out-a", 0), held("out-b", 0)];
        assert_eq!(
            validate_report_reason(&staged),
            Some("held-ordinal-invalid")
        );
    }

    #[test]
    fn ordinal_separates_digest_and_equality() {
        let mut first = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        first.held_screens = vec![held("out-b", 1)];
        let mut second = first.clone();
        second.held_screens[0].ordinal = 0;
        assert_ne!(first, second);
        assert_ne!(report_digest(&first), report_digest(&second));
    }
}

#[cfg(test)]
mod skip_witness_tests {
    use super::*;
    use crate::size_hints::WindowSizeHints;
    use crate::world_report::ScopeAuthority;
    use crate::world_v4_support_tests::{accepted, fact, report_full, screen};

    #[test]
    fn unchanged_second_report_takes_sweep_skip() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let screens = vec![screen("out-a", 0)];
        let first = report_full(
            1,
            1,
            screens.clone(),
            vec![fact("w-a", "out-a", 0), fact("w-b", "out-a", 100)],
            Vec::new(),
            "w-b",
            None,
            None,
        );
        let first_reply = accepted(&mut engine, &first);
        let before = TEST_SWEEP_SKIP_HITS.with(|hits| hits.get());
        let second = report_full(
            2,
            2,
            screens,
            vec![fact("w-a", "out-a", 0), fact("w-b", "out-a", 100)],
            Vec::new(),
            "w-b",
            None,
            None,
        );
        let second_reply = accepted(&mut engine, &second);
        assert!(
            TEST_SWEEP_SKIP_HITS.with(|hits| hits.get()) > before,
            "unchanged second report must take the sweep skip"
        );
        assert!(
            second_reply
                .scopes
                .iter()
                .all(|scope| !matches!(scope.authority, ScopeAuthority::Hold(_))),
            "unchanged skipped domain must not hold"
        );
        assert!(
            second_reply.state_revision > first_reply.state_revision,
            "fresh unchanged report still advances revision"
        );
    }

    #[test]
    fn changed_domain_miss_does_not_block_unrelated_domain_skip() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let screens = vec![screen("out-a", 0), screen("out-b", 800)];
        let facts = vec![
            fact("a-1", "out-a", 0),
            fact("a-2", "out-a", 100),
            fact("b-1", "out-b", 800),
            fact("b-2", "out-b", 900),
        ];
        // Fresh reports until both domains are warm and the admission floor
        // is synchronized; a fully stable report skips exactly two domains.
        let mut warm = None;
        let mut seq = 1u64;
        for _ in 0..4 {
            let report = report_full(
                seq,
                seq,
                screens.clone(),
                facts.clone(),
                Vec::new(),
                "a-1",
                None,
                None,
            );
            let before = TEST_SWEEP_SKIP_HITS.with(|hits| hits.get());
            let reply = accepted(&mut engine, &report);
            let delta = TEST_SWEEP_SKIP_HITS.with(|hits| hits.get()) - before;
            warm = Some(reply);
            seq += 1;
            if delta == 2 {
                break;
            }
        }
        assert!(
            TEST_SWEEP_SKIP_HITS.with(|hits| hits.get()) >= 2,
            "two domains must warm into stable skip hits within four fresh reports"
        );
        let warm = warm.expect("at least one reply");

        // Meaningful hint on one output only: that domain misses, the other
        // unchanged domain must still skip exactly once.
        let mut changed = facts.clone();
        changed[0].hints = Some(WindowSizeHints {
            min_w: Some(1),
            ..WindowSizeHints::none()
        });
        let report = report_full(seq, seq, screens, changed, Vec::new(), "a-1", None, None);
        let before = TEST_SWEEP_SKIP_HITS.with(|hits| hits.get());
        let reply = accepted(&mut engine, &report);
        assert_eq!(
            TEST_SWEEP_SKIP_HITS.with(|hits| hits.get()) - before,
            1,
            "exactly the unchanged domain must skip"
        );
        assert!(
            reply
                .scopes
                .iter()
                .all(|scope| !matches!(scope.authority, ScopeAuthority::Hold(_))),
            "changed hint must still converge without a hold"
        );
        assert!(
            reply.state_revision > warm.state_revision,
            "fresh changed report still advances revision"
        );
        assert_eq!(reply.windows.len(), 4, "membership retained across skip");
        assert!(
            reply
                .windows
                .iter()
                .all(|w| !w.floating && w.allocation.is_some()),
            "all four tiled allocations retained"
        );
    }
}
