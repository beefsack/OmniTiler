//! Held lifetime rows and workspace/output planning for `super`
//! publication.
//!
//! Split from [`crate::world_publish`]: explicit lifetime/hold rows for
//! held scopes, planner-owned logical workspace rows, output views, and
//! the cross-output migration placement helper they share.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::world_report::{
    HoldReason, OutputDesire, ScopeAuthority, ScopeStatus, TilingMode, TransferKind, WindowDesire,
    WorkspaceDesire, workspace_authority_scope,
};

impl WorldTransaction<'_> {
    /// Whether a minimized restore slot in `key` may publish for
    /// `window`: only while the slot stands in the window's current
    /// homing domain. Convergence stores a restore slot in the old
    /// domain when a tiled leaf leaves it, so a window that re-homed
    /// elsewhere leaves a stale slot behind; that slot must never
    /// claim the window's one row at the old domain (the row would
    /// home the window away from its member home, level visibility
    /// would refuse it, and the window would stay hidden). Held
    /// placeholders stage with no staged homing, so the retained
    /// core home breaks the tie between slots; with no
    /// homing evidence at all only a sole remaining slot may publish
    /// (never a first-domain-wins claim among several).
    pub(crate) fn minimized_slot_current(&self, window: &WindowId, key: &DomainKey) -> bool {
        match self
            .staged_homing(window)
            .or_else(|| self.core_homing(window))
        {
            Some(home) => home == *key,
            None => {
                !self.world.layout().domain_keys().iter().any(|other| {
                    other != key && self.world.layout().has_minimized_slot(other, window)
                })
            }
        }
    }

    /// Outstanding transfer target for one window, if any: window
    /// transfers win over migration membership (the redirect map's
    /// precedence), regardless of whether the target scope is held
    /// (the redirect map suppresses held targets; the row-home order
    /// in item 11 does not).
    pub(crate) fn transfer_target_for(&self, window: &WindowId) -> Option<DomainKey> {
        // A narrowly held window's outstanding transfer never claims
        // a row home: the redirect lanes already exclude it, and the
        // backstop must publish it held at its own home instead.
        if self.is_narrowly_held_window(window) {
            return None;
        }
        for retained in &self.world.settlement.retained {
            if matches!(&retained.target.kind, TransferKind::Window(w) if w == window) {
                return Some(DomainKey {
                    output: retained.target.target_output.clone(),
                    workspace: WorkspaceId(retained.target.target_workspace.clone()),
                });
            }
        }
        for retained in &self.world.settlement.retained {
            if matches!(&retained.target.kind, TransferKind::Migration)
                && retained.members.iter().any(|member| member == window)
            {
                return Some(DomainKey {
                    output: retained.target.target_output.clone(),
                    workspace: WorkspaceId(retained.target.target_workspace.clone()),
                });
            }
        }
        None
    }

    /// The one row home for a retained lifetime no lane has emitted
    /// yet: transfer target > staged homing > core home > the domain
    /// holding its restore slot (else any domain linking it). A
    /// retained lifetime always resolves exactly one home here, so
    /// [`Self::minimized_slot_current`] is a lossless guard: a slot it
    /// skips still publishes exactly once, at this home.
    pub(crate) fn retained_row_home(&self, window: &WindowId) -> Option<DomainKey> {
        self.transfer_target_for(window)
            .or_else(|| self.staged_homing(window))
            .or_else(|| self.core_homing(window))
            .or_else(|| {
                self.world
                    .layout()
                    .domain_keys()
                    .into_iter()
                    .find(|key| self.world.layout().has_minimized_slot(key, window))
            })
            .or_else(|| {
                self.world.layout().domain_keys().into_iter().find(|key| {
                    self.world.layout().is_tiled_window(key, window)
                        || self.world.layout().is_exception(key, window)
                })
            })
    }

    /// Retained-lifetime backstop rows (item 11): every publish lane
    /// above can skip a lifetime the guards deem stale (a slot
    /// superseded by a moved home, a live window swept into a held
    /// scope whose layout lacks it, an absent fact with no slot at
    /// the moved home). A retained lifetime carrying live evidence
    /// (staged fact or homing, held row, outstanding transfer, or
    /// any layout link) that no lane emitted still gets exactly one
    /// row at its resolved home (transfer target > staged > core >
    /// slot), with Hold membership when that scope is held or
    /// unreadable. Exclusions and closes never publish here.
    /// Candidates carry live evidence only: a bare retained
    /// membership with none of those is a cap-pressure ghost, not a
    /// publishable lifetime (the membership cap tests seed
    /// thousands; rowing them all would breach the reply cap).
    pub(crate) fn retained_lifetime_backstop_rows(
        &self,
        staged: &crate::world_staged::StagedReport,
        emitted: &mut BTreeSet<String>,
        held_scopes: &BTreeSet<DomainKey>,
        style_held_output: Option<&OutputId>,
    ) -> Vec<WindowDesire> {
        let mut candidates: BTreeSet<WindowId> = BTreeSet::new();
        for window in staged.homing.keys() {
            candidates.insert(window.clone());
        }
        for retained in &self.world.settlement.retained {
            match &retained.target.kind {
                TransferKind::Window(window) => {
                    candidates.insert(window.clone());
                }
                TransferKind::Migration => {
                    for window in &retained.members {
                        candidates.insert(window.clone());
                    }
                }
                TransferKind::View => {}
            }
        }
        for window in staged.facts.keys() {
            candidates.insert(window.clone());
        }
        for held in &staged.held_windows {
            candidates.insert(held.window.clone());
        }
        for key in self.world.layout().domain_keys() {
            for window in self.world.layout().tiled_windows(&key) {
                candidates.insert(window.clone());
            }
            for window in self.world.layout().exception_windows(&key) {
                candidates.insert(window.clone());
            }
            for window in self.world.layout().minimized_windows(&key) {
                candidates.insert(window.clone());
            }
            for window in self.world.layout().suppressed_exception_windows(&key) {
                candidates.insert(window.clone());
            }
        }
        let mut rows = Vec::new();
        for window in candidates {
            if emitted.contains(&window.0)
                || self.is_excluded_window(&window)
                || staged.closes.contains(&window)
            {
                continue;
            }
            let Some(home) = self.retained_row_home(&window) else {
                continue;
            };
            emitted.insert(window.0.clone());
            let member = self.world.workspace.members.get(&window);
            let minimized = member.is_some_and(|state| state.minimized)
                || staged
                    .facts
                    .get(&window)
                    .is_some_and(|fact| self.derived_for(&fact.window).hidden);
            let scope_hold = staged
                .domains
                .iter()
                .find(|domain| domain.key == home)
                .and_then(|domain| {
                    if !domain.readable {
                        Some(domain.hold.unwrap_or(HoldReason::Unreadable))
                    } else {
                        self.world.hold_reasons.get(&home).copied()
                    }
                })
                .or_else(|| self.world.hold_reasons.get(&home).copied())
                .or_else(|| {
                    held_scopes
                        .contains(&home)
                        .then_some(HoldReason::Unreadable)
                });
            let held_window = self.is_narrowly_held_window(&window);
            let floating_home = self.world.floating_scopes.contains(&home);
            let unstaged_home = !staged.domains.iter().any(|domain| domain.key == home);
            let scope_hold = scope_hold.or_else(|| {
                (!floating_home && (held_window || unstaged_home)).then_some(HoldReason::Unreadable)
            });
            rows.push(WindowDesire {
                lifetime: window.clone(),
                output: home.output.clone(),
                workspace: home.workspace.0.clone(),
                allocation: None,
                effective_frame: None,
                frame_authority: if minimized {
                    ScopeAuthority::Hold(HoldReason::Minimized)
                } else if let Some(reason) = scope_hold {
                    ScopeAuthority::Hold(reason)
                } else {
                    ScopeAuthority::Untouched
                },
                membership_authority: if floating_home {
                    ScopeAuthority::Untouched
                } else {
                    match scope_hold {
                        Some(reason) => ScopeAuthority::Hold(reason),
                        None if self.style_flight_held(style_held_output, &window) => {
                            ScopeAuthority::Hold(HoldReason::Unreadable)
                        }
                        None => ScopeAuthority::Controlled,
                    }
                },
                frame_operation: None,
                floating: member.is_some_and(|state| state.floating),
                float_origin: None,
                command_seq: None,
                visibility: None,
                visibility_authority: ScopeAuthority::Untouched,
                state: Vec::new(),
            });
        }
        rows
    }

    /// Retained lifetime rows for a held scope: tiled windows, exceptions,
    /// and minimized slots homed on `key`, each with narrow holds. Skips
    /// live lifetimes (they carry their own rows) and already-emitted ids,
    /// so every window keeps exactly one homing. Tiles emit before exceptions
    /// before slots, each in window-id order, with every home derived from
    /// `key`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn push_held_lifetimes(
        &self,
        born_paused: bool,
        key: &DomainKey,
        reason: HoldReason,
        live: &BTreeSet<String>,
        emitted: &mut BTreeSet<String>,
        windows: &mut Vec<WindowDesire>,
    ) {
        let layout = self.world.layout();
        for window in layout.tiled_windows(key) {
            // Exclusions never ride held rows: no slot, no control, even
            // when the surrounding scope holds for another lifetime.
            if self.is_excluded_window(window) {
                continue;
            }
            if live.contains(&window.0) || !emitted.insert(window.0.clone()) {
                continue;
            }
            windows.push(WindowDesire {
                lifetime: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.0.clone(),
                allocation: None,
                effective_frame: None,
                frame_authority: ScopeAuthority::Hold(reason),
                membership_authority: ScopeAuthority::Hold(reason),
                frame_operation: None,
                floating: false,
                float_origin: None,
                command_seq: None,
                visibility: None,
                visibility_authority: ScopeAuthority::Untouched,
                state: Vec::new(),
            });
            if !layout.has_suppressed_leaf(key, window)
                && let Some(desire) = windows.last_mut()
            {
                self.decorate_automatic_clear_target(
                    desire,
                    crate::world_maximize::AutomaticClearRoute::HeldBorn { born_paused },
                );
            }
        }
        for window in layout.exception_windows(key) {
            if self.is_excluded_window(window) {
                continue;
            }
            if live.contains(&window.0) || !emitted.insert(window.0.clone()) {
                continue;
            }
            windows.push(WindowDesire {
                lifetime: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.0.clone(),
                allocation: None,
                effective_frame: None,
                frame_authority: ScopeAuthority::Hold(reason),
                membership_authority: ScopeAuthority::Hold(reason),
                frame_operation: None,
                floating: false,
                float_origin: None,
                command_seq: None,
                visibility: None,
                visibility_authority: ScopeAuthority::Untouched,
                state: Vec::new(),
            });
            if let Some(desire) = windows.last_mut() {
                self.decorate_automatic_clear_target(
                    desire,
                    crate::world_maximize::AutomaticClearRoute::HeldBorn { born_paused },
                );
            }
        }
        for window in layout.suppressed_exception_windows(key) {
            if self.is_excluded_window(window) {
                continue;
            }
            if let Some(target) = self.transfer_target_for(window)
                && target != *key
            {
                continue;
            }
            if live.contains(&window.0) || !emitted.insert(window.0.clone()) {
                continue;
            }
            windows.push(WindowDesire {
                lifetime: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.0.clone(),
                allocation: None,
                effective_frame: None,
                frame_authority: ScopeAuthority::Hold(reason),
                membership_authority: ScopeAuthority::Hold(reason),
                frame_operation: None,
                floating: false,
                float_origin: None,
                command_seq: None,
                visibility: None,
                visibility_authority: ScopeAuthority::Untouched,
                state: Vec::new(),
            });
        }
        for window in layout.minimized_windows(key) {
            if self.is_excluded_window(window) {
                continue;
            }
            // A slot superseded by an outstanding transfer to another
            // domain never claims the row here: the retained-lifetime
            // backstop emits exactly one row at the transfer target.
            if let Some(target) = self.transfer_target_for(window)
                && target != *key
            {
                continue;
            }
            if !self.minimized_slot_current(window, key) {
                continue;
            }
            if live.contains(&window.0) || !emitted.insert(window.0.clone()) {
                continue;
            }
            windows.push(WindowDesire {
                lifetime: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.0.clone(),
                allocation: None,
                effective_frame: None,
                frame_authority: ScopeAuthority::Hold(HoldReason::Minimized),
                membership_authority: ScopeAuthority::Hold(reason),
                frame_operation: None,
                floating: false,
                float_origin: None,
                command_seq: None,
                visibility: None,
                visibility_authority: ScopeAuthority::Untouched,
                state: Vec::new(),
            });
        }
    }

    /// Retained tiling mode for one logical workspace: absent means tiled.
    /// Seeding keeps every ringed id present, so absence here is only a
    /// backstop. Set through the planner-owned tiling command or the
    /// saved-default seed; the adapter never decides.
    pub(crate) fn workspace_tiling_mode(&self, output: &OutputId, workspace: &str) -> TilingMode {
        self.world
            .workspace
            .tiling
            .get(&DomainKey {
                output: output.clone(),
                workspace: WorkspaceId(workspace.to_owned()),
            })
            .copied()
            .unwrap_or(TilingMode::Tiled)
    }

    /// Planner-owned logical workspace rows: every retained ring id gets
    /// one row in ring order with scope, order, and tiling mode. Rings
    /// already converged (bootstrap, lifecycle, displacement, commands),
    /// so rows publish the retained set directly. A ring row reads
    /// `existence:false` only when the global native-retirement set names
    /// it (completely empty everywhere, unprotected, above the floor):
    /// eligibility only, the adapter re-enumerates before deleting.
    /// Locally retired natives publish after the ring rows as native-only
    /// retirement intents: one `existence:false` row per tombstone pair
    /// reusing the removed logical id plus its native binding, derived
    /// from tombstone state only and never counted as a live
    /// ring/spare/occupancy row. The adapter re-enumerates occupants,
    /// visibility and its own floor before deleting; omission alone never
    /// removes. Incomplete screens hold their rows without authorizing
    /// writes.
    pub(crate) fn plan_workspaces(&mut self, scopes: &[ScopeStatus]) -> Vec<WorkspaceDesire> {
        let mut outputs: Vec<String> = self.world.workspace.mapping.keys().cloned().collect();
        outputs.sort();
        let staged = self.world.staged.clone();
        let slots = self.connection.shared_roster_slots();
        let doomed = if slots {
            BTreeSet::new()
        } else {
            self.retirement_deletion_set()
        };
        let mut rows = Vec::new();
        for output in outputs {
            // A static primary-only secondary's one workspace is the
            // static surface: it is never removal-eligible and no
            // secondary native delete is authorized.
            let static_output = self.primary_only_static_output(&output);
            let ring = if let Some(plan) = self.world.settlement.shared_roster.plan() {
                plan.projections.get(&OutputId(output.clone()))
            } else if slots && self.shared_slot_transition_unproved() {
                self.world
                    .settlement
                    .shared_roster
                    .settled_ring(&OutputId(output.clone()))
            } else {
                self.world.workspace.mapping.get(&output)
            };
            let Some(ring) = ring else { continue };
            let marked = self.trailing_marked_id(&output);
            let held = !staged
                .screens
                .iter()
                .any(|screen| screen.output.0 == output && screen.complete);
            for (index, id) in ring.iter().enumerate() {
                let native_binding = if slots {
                    self.shared_desired_binding(&output, id)
                } else if self.connection.host_owned_workspace_domains() {
                    self.native_binding_for(&output, id)
                } else {
                    None
                };
                // An incompatible fresh shared projection holds its
                // workspace rows through the existing Unreadable lane;
                // ordinary incomplete screens keep IncompleteInventory.
                // Capability-named note: ambiguous creations hold as
                // AmbiguousCreation (producer) and never blind-recreate.
                let hold = if held {
                    Some(HoldReason::IncompleteInventory)
                } else if self.native_order_conflict() {
                    Some(HoldReason::Unreadable)
                } else if self.creation_hold_for(&output, id) {
                    Some(HoldReason::AmbiguousCreation)
                } else {
                    None
                };
                rows.push(WorkspaceDesire {
                    id: id.clone(),
                    output: OutputId(output.clone()),
                    native_binding,
                    scope: if scopes.iter().any(|scope| {
                        scope.scope
                            == crate::world_report::AuthorityScope::Output(OutputId(output.clone()))
                    }) {
                        crate::world_report::AuthorityScope::Output(OutputId(output.clone()))
                    } else {
                        workspace_authority_scope(&OutputId(output.clone()), id)
                    },
                    order: index,
                    tiling_mode: self.workspace_tiling_mode(&OutputId(output.clone()), id),
                    existence: static_output || !doomed.contains(&(output.clone(), id.clone())),
                    hold,
                    trailing: marked.as_deref() == Some(id.as_str()),
                });
            }
        }
        // Native-only retirement intents: one `existence:false` row per
        // locally retired `(output, native)` pair, reusing the removed
        // logical id as correlation plus its native binding. Derived from
        // tombstone state only: never live mapping/ring/spare/occupancy.
        // No new wire field: the adapter re-enumerates occupants,
        // visibility and its own floor before deleting, and omission alone
        // never removes.
        if self.connection.host_owned_workspace_domains()
            && !self.connection.native_dynamic_roster()
            && !slots
            && !self.scratch.primary_only_role_changed
        {
            let mut per_output_index: BTreeMap<String, usize> = BTreeMap::new();
            let retired: Vec<((String, String), String)> = self
                .world
                .settlement
                .retired_natives
                .iter()
                .map(|((output, native), logical)| {
                    ((output.clone(), native.clone()), logical.clone())
                })
                .collect();
            for ((output, native), logical) in retired {
                if self.primary_only_static_output(&output) {
                    // No secondary native delete is authorized under a
                    // primary-only selector.
                    continue;
                }
                if self
                    .world
                    .workspace
                    .mapping
                    .get(&output)
                    .is_some_and(|ring| ring.contains(&logical))
                {
                    continue;
                }
                let ring_len = self
                    .world
                    .workspace
                    .mapping
                    .get(&output)
                    .map(Vec::len)
                    .unwrap_or(0);
                let slot = per_output_index.entry(output.clone()).or_insert(0);
                let order = ring_len + *slot;
                *slot += 1;
                // Tombstone absence intents never authorize actuation without
                // a complete, readable, unheld readback: partial inventory,
                // gesture, missing/coverage-gap native rows, and order
                // conflict all fence the row. A native desktop still
                // live-bound on another live output fences too: shared
                // global native ids surface one creation on every output,
                // so an output-local retirement must not authorize global
                // deletion while a sibling output still rings the native
                // (deleting it would orphan the sibling's live binding and
                // re-mint spare backing indefinitely). The adapter
                // re-enumerates occupants, visibility, and its own floor
                // before deleting.
                let native_entry = staged
                    .observation
                    .native
                    .iter()
                    .find(|entry| entry.output.0 == output);
                let held = if !staged
                    .screens
                    .iter()
                    .any(|screen| screen.output.0 == output && screen.complete)
                    || !staged.observation.inventory_complete
                {
                    Some(HoldReason::IncompleteInventory)
                } else if staged.gesture_barrier {
                    Some(HoldReason::GestureBarrier)
                } else if self.native_order_conflict() {
                    Some(HoldReason::Unreadable)
                } else if native_entry.is_none()
                    || native_entry
                        .is_some_and(|entry| entry.occupancy.len() != entry.native_order.len())
                {
                    Some(HoldReason::IncompleteInventory)
                } else if self.creation_hold_for(&output, &logical) {
                    Some(HoldReason::AmbiguousCreation)
                } else if self.native_bound_elsewhere(&output, &native) {
                    Some(HoldReason::Unreadable)
                } else {
                    None
                };
                let out = OutputId(output);
                rows.push(WorkspaceDesire {
                    id: logical.clone(),
                    output: out.clone(),
                    native_binding: Some(native.clone()),
                    scope: workspace_authority_scope(&out, &logical),
                    order,
                    tiling_mode: self.workspace_tiling_mode(&out, &logical),
                    existence: false,
                    hold: held,
                    trailing: false,
                });
            }
        }
        // Publication fence (shared native roster only): one unheld
        // removal row must never share its native bind with a live
        // (`existence:true`) or held sibling row. Hosts make one removal
        // decision per bind, so the unheld row alone would delete the
        // native under a sibling that still rings it or whose scope is
        // held (held screen, incomplete inventory, static projection).
        // Fence such rows `Unreadable`, matching the tombstone
        // bound-elsewhere fence above; a bind whose rows are all unheld
        // `existence:false` publishes untouched. Skipped entirely unless
        // the connection advertises a shared native roster and this
        // publication carries an unheld bound removal row.
        let has_unheld_removal = rows
            .iter()
            .any(|row| !row.existence && row.hold.is_none() && row.native_binding.is_some());
        if self.connection.shared_native_roster() && has_unheld_removal {
            let mut fenced_binds: BTreeSet<String> = BTreeSet::new();
            for row in &rows {
                if (row.existence || row.hold.is_some())
                    && let Some(bind) = &row.native_binding
                {
                    fenced_binds.insert(bind.clone());
                }
            }
            if !fenced_binds.is_empty() {
                for row in &mut rows {
                    if row.existence || row.hold.is_some() {
                        continue;
                    }
                    if let Some(bind) = &row.native_binding
                        && fenced_binds.contains(bind)
                    {
                        row.hold = Some(HoldReason::Unreadable);
                    }
                }
            }
        }
        rows
    }

    /// Output-view core over explicit inputs: `style_held_output` is the
    /// narrow v4 presentation-style hold (v4 path only; legacy passes
    /// `None`), and `held_scopes` carries pre-existing held domains.
    pub(crate) fn plan_outputs_inner(
        &self,
        style_held_output: Option<&OutputId>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Vec<OutputDesire> {
        self.world
            .staged
            .screens
            .iter()
            .map(|screen| {
                let pending_view = if self.primary_only_static_output(&screen.output.0) {
                    // Static secondaries authorize no native view writes,
                    // including redundant retained selects.
                    None
                } else {
                    self.world
                        .settlement
                        .retained
                        .iter()
                        .find_map(|r| match &r.target.kind {
                            TransferKind::View if r.target.target_output == screen.output => {
                                Some(r.target.target_workspace.clone())
                            }
                            _ => None,
                        })
                };
                let logical_view: Option<String> = pending_view.or_else(|| {
                    self.world
                        .workspace
                        .views
                        .get(&screen.output.0)
                        .filter(|view| {
                            self.world
                                .workspace
                                .mapping
                                .get(&screen.output.0)
                                .is_some_and(|ring| ring.contains(view))
                        })
                        .cloned()
                });
                let tiling_mode = logical_view.as_deref().map_or(TilingMode::Tiled, |view| {
                    self.workspace_tiling_mode(&screen.output, view)
                });
                let style_only = style_held_output.is_some_and(|output| *output == screen.output);
                let legacy_hold =
                    !screen.complete || held_scopes.iter().any(|key| key.output == screen.output);
                let hold = if legacy_hold {
                    Some(HoldReason::IncompleteInventory)
                } else if style_only {
                    Some(HoldReason::Unreadable)
                } else {
                    None
                };
                OutputDesire {
                    output: screen.output.clone(),
                    logical_view,
                    tiling_mode,
                    hold,
                }
            })
            .collect()
    }
}

/// Constrain one preserved-size rect inside the destination work area:
/// the origin clamps into the area when the rect fits, else pins to the
/// area origin (size preserved, never resized). Pure [`Rect`] math, no
/// platform-channel checks.
fn constrain_rect_to_area(rect: Rect, area: Rect) -> Rect {
    let x = if rect.w <= area.w {
        rect.x.clamp(area.x, area.x + area.w - rect.w)
    } else {
        area.x
    };
    let y = if rect.h <= area.h {
        rect.y.clamp(area.y, area.y + area.h - rect.h)
    } else {
        area.y
    };
    Rect {
        x,
        y,
        w: rect.w,
        h: rect.h,
    }
}

/// Portable cross-output placement for one sessionless migration member:
/// the observed source frame FULL-delta translated onto the target output,
/// then constrained to the destination work area. The translation grounds
/// on the RAW observed screen (`staged.fact_output`), never the logical
/// homing: midflight facts may read on another output than the homing
/// (host-owned receipts hold a member at the source while its frame
/// already shows at the target). An already-target frame takes no
/// placement (never a double translation); the membership row alone
/// suffices and the sweep re-tiles. `None` for same-output members
/// (shared-screen view batch proves, ordering unchanged), floats, sticky,
/// overlays, minimized, unreadable frames, unknown homing, and unreadable
/// or incomplete screens (hold, never an invented placement). Ordinary
/// float sends and tiled-to-floating crossings never reach here (migration
/// members only, chosen by the caller).
pub(super) fn migration_cross_output_placement(
    staged: &crate::world_engine::StagedReport,
    window: &WindowId,
    target: &DomainKey,
) -> Option<Rect> {
    let home = staged.homing.get(window)?;
    if home.output == target.output {
        return None;
    }
    let fact = staged.facts.get(window)?;
    fact.maximized?;
    let derived = staged.derived.get(window)?;
    if derived.hidden
        || derived.hold
        || derived.excluded
        || derived.sticky
        || derived.floating
        || derived.overlay_fullscreen
        || derived.overlay_maximized
        || derived.fit_excluded
    {
        return None;
    }
    let source_rect = fact.rect?;
    if source_rect.w <= 0 || source_rect.h <= 0 {
        return None;
    }
    // Raw observation grounds the source screen: the index is total over
    // staged facts, so a missing entry means unknown geometry and takes
    // no placement, never a guess.
    let observed_output = staged.fact_output.get(window)?.as_ref()?;
    if observed_output == &target.output {
        return None;
    }
    let source_screen = staged
        .screens
        .iter()
        .find(|s| &s.output == observed_output)?;
    let target_screen = staged.screens.iter().find(|s| s.output == target.output)?;
    if !source_screen.complete || !target_screen.complete {
        return None;
    }
    let source_full = source_screen.full_rect?;
    let target_full = target_screen.full_rect?;
    let target_area = target_screen.work_area?;
    if target_area.w <= 0 || target_area.h <= 0 {
        return None;
    }
    let translated = Rect {
        x: source_rect.x - source_full.x + target_full.x,
        y: source_rect.y - source_full.y + target_full.y,
        w: source_rect.w,
        h: source_rect.h,
    };
    let placed = constrain_rect_to_area(translated, target_area);
    crate::bounds::valid_carried_rect(placed.x, placed.y, placed.w, placed.h).then_some(placed)
}
