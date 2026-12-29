//! Core-owned logical membership (D2): stable window-lifetime homing
//! independent of layout sessions.
//!
//! The Engine session is a layout projection only. Floating workspaces
//! release their session (adapter owns native frames), minimized and
//! unreadable facts carry no Engine carriers, and view switches must never
//! yank retained members. This map is the single homing owner: every staged
//! fact assigns through it, every commit rekeys it, and every cleanup prunes
//! it. Transfer provenance only shields actuation lag; it never authorizes
//! homing.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::intent_data::IntentHome;
use crate::session::DomainKey;
use crate::workspace_scope::{
    DisplacedEntry, SurvivorInfo, WorkspaceMode, choose_displaced_destination, connector_proved,
    match_physical_return, same_physical_panel, tuple_readable, tuples_equal,
};
use crate::world_engine::WorldEngine;
use crate::world_report::{MAX_INTENT_DESIRED, MAX_REPLY_WORKSPACES, OutputIdentity, TransferKind};

/// Root-owner resolution for one staged window's modal transient chain
/// (contract amendment 2026-12-24): the `owner` link (`transientFor`)
/// is followed only from a window whose `modal` fact is `Some(true)`,
/// ending at the first window that is not modal. A modal chain that
/// cycles, leaves the staged facts, or reaches a held or excluded
/// (unmanaged) owner is [`Self::Broken`]: the dialog is not homed
/// from that root and its family stays shown. A window not known
/// modal is [`Self::NotTransient`] (its own root), whatever its
/// owner link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransientRoot {
    NotTransient,
    Root(WindowId),
    Broken,
}

/// Core-owned per-lifetime logical state: the homed logical workspace plus
/// the exact-lifetime float/minimized marks that survive session release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberState {
    pub(crate) home: DomainKey,
    pub(crate) floating: bool,
    pub(crate) minimized: bool,
    pub(crate) geometry: Option<Rect>,
}

/// Rehome a retained key off a removed screen onto its displaced survivor,
/// keeping the logical id. `None` when the key is live or no live survivor
/// hosts it.
pub(crate) fn rehome_displaced_in(
    mapping: &BTreeMap<String, Vec<String>>,
    displaced: &BTreeMap<String, DisplacedEntry>,
    key: DomainKey,
) -> Option<DomainKey> {
    if mapping.contains_key(&key.output.0) {
        return Some(key);
    }
    let dest = displaced.get(&key.output.0)?.dest.clone();
    if !mapping.contains_key(&dest) {
        return None;
    }
    Some(DomainKey {
        output: OutputId(dest),
        workspace: key.workspace,
    })
}

/// Single-owner homing read: the retained logical home, remapped off removed
/// screens onto the displaced survivor.
pub(crate) fn core_homing_in(
    members: &BTreeMap<WindowId, MemberState>,
    mapping: &BTreeMap<String, Vec<String>>,
    displaced: &BTreeMap<String, DisplacedEntry>,
    window: &WindowId,
) -> Option<DomainKey> {
    let home = members.get(window)?.home.clone();
    rehome_displaced_in(mapping, displaced, home)
}

impl WorldTransaction<'_> {
    /// Single-owner homing read: the retained logical home, remapped off
    /// removed screens onto the displaced survivor.
    pub(crate) fn core_homing(&self, window: &WindowId) -> Option<DomainKey> {
        self.world.workspace.core_homing(window)
    }

    /// Whether `id` names a known logical workspace on `output`.
    pub(crate) fn known_workspace(&self, output: &OutputId, id: &str) -> bool {
        self.world
            .workspace
            .mapping
            .get(&output.0)
            .is_some_and(|ring| ring.iter().any(|kept| kept == id))
    }

    /// Rekey every non-sticky member homed at `(from_output, workspace)`
    /// onto `(to_output, workspace)` (migration, swap, displacement,
    /// return, refusal rollback). Tiling modes ride alongside via the
    /// existing [`WorldEngine::carry_tiling`] caller.
    ///
    /// Composed-sticky lifetimes are exempt: their membership home is the
    /// all-desktop anchor and must not follow swap/migration relocations
    /// (the physical window stays put while logical units move around it).
    /// Displaced-output reads still remap onto the survivor through
    /// [`rehome_displaced_in`]/[`core_homing_in`], so retaining the
    /// recorded home stays truthful, and [`Self::prune_members_off_live`]
    /// keeps it while a displacement record exists. Sticky truth comes
    /// from the staged derived lane, never the raw native fact: hosts
    /// without native sticky support report a null fact while core's
    /// retained intent still proves the lifetime.
    pub(crate) fn rekey_members(&mut self, workspace: &str, from_output: &str, to_output: &str) {
        if from_output == to_output {
            return;
        }
        // Precompute sticky member keys: the derived map must be read
        // while `members` is only borrowed immutably, and it is the
        // authority for composed sticky (raw facts stay null there).
        let sticky: BTreeSet<WindowId> = self
            .world
            .workspace
            .members
            .keys()
            .filter(|window| {
                self.world
                    .staged
                    .derived
                    .get(*window)
                    .is_some_and(|derived| derived.sticky)
            })
            .cloned()
            .collect();
        let mut committed = Vec::new();
        for (window, state) in self.world.workspace.members.iter_mut() {
            if sticky.contains(window) {
                continue;
            }
            if state.home.output.0 == from_output && state.home.workspace.0 == workspace {
                state.home.output = OutputId(to_output.to_owned());
                committed.push((window.clone(), state.home.clone()));
            }
        }
        if self.world.staged.batch_committed_homes_live {
            for (window, home) in committed {
                self.world.staged.batch_committed_homes.insert(window, home);
            }
        }
    }

    /// Drop members whose home output left the live set without a
    /// displacement record (true cleanup, never silent absence elsewhere).
    /// Retention: a member still present this report (fact or held
    /// row) whose home output was lost keeps its home while the
    /// retained ring still carries its workspace. In separate modes
    /// present retention is scoped to actual total loss (no readable
    /// screen this report) or an incomplete inventory with the home
    /// output held: incomplete evidence proves nothing about the held
    /// output's windows, listed or unlisted, so their lifetime homes
    /// survive until a complete report proves otherwise (a complete
    /// held-screen report keeps the baseline prune under the hold).
    /// Shared keeps its baseline present exception at any screen
    /// count, since the retained shared ring mirrors every lost
    /// home. Absent members still drop here outside the incomplete
    /// held-output and zero-screen retentions.
    pub(crate) fn prune_members_off_live(&mut self, live: &BTreeSet<String>) {
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let retain_present = shared || self.world.staged.screens.is_empty();
        // An incomplete zero-screen report proves nothing about absent
        // windows: retain their lifetime homes (while the ring still
        // carries the home) until a later report proves otherwise. A
        // complete zero-screen report drops absent members below.
        let retain_absent = self.world.staged.screens.is_empty()
            && !self.world.staged.observation.inventory_complete;
        // An incomplete inventory with a held home output retains
        // listed and unlisted members alike, in every mode; a
        // complete inventory still retires absent lifetimes.
        let held_outputs: BTreeSet<&str> = if self.world.staged.observation.inventory_complete {
            BTreeSet::new()
        } else {
            self.world
                .staged
                .held_screens
                .iter()
                .map(|screen| screen.output.0.as_str())
                .collect()
        };
        let mut present: BTreeSet<WindowId> = self.world.staged.facts.keys().cloned().collect();
        for held in &self.world.staged.held_windows {
            present.insert(held.window.clone());
        }
        let known: BTreeSet<(String, String)> = self
            .world
            .workspace
            .mapping
            .iter()
            .flat_map(|(output, ring)| {
                ring.iter()
                    .map(move |workspace| (output.clone(), workspace.clone()))
            })
            .collect();
        self.world.workspace.members.retain(|window, state| {
            live.contains(&state.home.output.0)
                || self
                    .world
                    .workspace
                    .displaced
                    .contains_key(&state.home.output.0)
                || ((retain_absent
                    || (retain_present && present.contains(window))
                    || held_outputs.contains(state.home.output.0.as_str()))
                    && known
                        .contains(&(state.home.output.0.clone(), state.home.workspace.0.clone())))
        });
        let members = &self.world.workspace.members;
        self.world
            .layout
            .retain_fixed_pinned(|window| members.contains_key(window));
    }

    /// Commit one window send into the membership owner: the lifetime homes
    /// at the target immediately (mirroring the Engine pair commit for
    /// tiled sends), preserving its float/minimized marks. Sticky facts
    /// never reach here (refused upstream).
    pub(crate) fn commit_send_member(&mut self, window: &WindowId, target: &DomainKey) {
        // A minimized member's restore slot stores the source workspace's
        // tree; restoring it there after membership moved would regress the
        // committed home. Forget it on the move: a later restore admits
        // fresh into the target (D23 option B).
        let mut stale_slot = None;
        if let Some(state) = self.world.workspace.members.get_mut(window) {
            if state.minimized {
                stale_slot = Some(state.home.clone());
            }
            state.home = target.clone();
        } else {
            self.world.workspace.members.insert(
                window.clone(),
                MemberState {
                    home: target.clone(),
                    floating: false,
                    minimized: false,
                    geometry: None,
                },
            );
        }
        if let Some(source) = stale_slot {
            self.world.layout.forget_minimized_slot(&source, window);
        }
        if self.world.staged.batch_committed_homes_live {
            self.world
                .staged
                .batch_committed_homes
                .insert(window.clone(), target.clone());
        }
    }

    /// Resolve one staged window's modal transient root through `owner`
    /// links over the staged facts (see [`TransientRoot`]). Pure read:
    /// cycles terminate as [`TransientRoot::Broken`] via the visited set.
    pub(crate) fn transient_root(&self, window: &WindowId) -> TransientRoot {
        if !self
            .world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.modal == Some(true))
        {
            return TransientRoot::NotTransient;
        }
        let mut visited: BTreeSet<WindowId> = BTreeSet::new();
        visited.insert(window.clone());
        let mut current = window.clone();
        loop {
            let Some(fact) = self.world.staged.facts.get(&current) else {
                return TransientRoot::Broken;
            };
            if fact.modal != Some(true) {
                return TransientRoot::Root(current);
            }
            let Some(owner) = fact.owner.clone() else {
                return TransientRoot::Root(current);
            };
            if !visited.insert(owner.clone()) {
                return TransientRoot::Broken;
            }
            if self.is_held_window(&owner) || self.is_excluded_window(&owner) {
                return TransientRoot::Broken;
            }
            let owner_derived = self.derived_for(&owner);
            if owner_derived.excluded || owner_derived.own_excluded {
                return TransientRoot::Broken;
            }
            if !self.world.staged.facts.contains_key(&owner) {
                return TransientRoot::Broken;
            }
            current = owner;
        }
    }

    /// Reconcile the membership owner from the staged observation for the
    /// next report. Explicit closes always drop, even inside incomplete
    /// inventories; implicit absence drops only inside a complete
    /// inventory (never inferred closed across a gap). Unreadable,
    /// minimized, and held facts retain homing. Narrowly held rows count
    /// as live presence (never a departure): a complete malformed or
    /// conflicting row keeps its member, so a later recovery reuses the
    /// same lifetime instead of reminting. Known and own-process safety
    /// exclusions drop membership outright, complete and incomplete
    /// alike (never a native close, never a minimize slot: the sweep
    /// converges them as closes). Initial unknown membership admits to
    /// the core view; a truthful `observed_workspace` receipt naming a
    /// known workspace on the observed screen wins over desire.
    /// View switches never yank a resident observed on its retained screen.
    pub(crate) fn reconcile_members(&mut self) {
        for id in &self.world.staged.closes {
            self.world.workspace.members.remove(id);
        }
        // Safety exclusions never enter or stay: drop even inside
        // incomplete inventories (no stale member, no stale tiled mark).
        for id in self.world.staged.excluded.clone() {
            self.world.workspace.members.remove(&id);
        }
        // Live set for pruning implicit closes only when complete.
        let live_outputs: BTreeSet<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        for (window, fact) in &self.world.staged.facts.clone() {
            if fact.sticky == Some(true) {
                self.world.intent.pending_homes.remove(window);
                self.world.intent.prepared_homes.remove(window);
                self.world.intent.pending_seeds.remove(window);
                continue;
            }
            let derived_member = self.derived_for(window);
            if derived_member.excluded || derived_member.own_excluded {
                self.world.intent.pending_homes.remove(window);
                self.world.intent.prepared_homes.remove(window);
                self.world.intent.pending_seeds.remove(window);
                continue;
            }
            let flight_held = self
                .world
                .settlement
                .retained
                .iter()
                .any(|r| match &r.target.kind {
                    TransferKind::Window(w) => w == window,
                    TransferKind::Migration => r.members.iter().any(|m| m == window),
                    TransferKind::View => false,
                });
            // Effective receipt: native-derived under the capability
            // (unknown/conflicting holds), adapter logical otherwise.
            let receipt = self.effective_logical_receipt(fact);
            let observed_known = receipt.as_deref().and_then(|obs| {
                let output = fact.output.as_ref()?;
                if self.known_workspace(output, obs) {
                    Some(DomainKey {
                        output: output.clone(),
                        workspace: WorkspaceId(obs.to_owned()),
                    })
                } else if derived_member.floating {
                    // Floating logical crossing preserves the physical
                    // frame: adopt the receipt on its owning screen.
                    self.owning_output(obs).map(|output| DomainKey {
                        output,
                        workspace: WorkspaceId(obs.to_owned()),
                    })
                } else {
                    None
                }
            });
            let home_output = self
                .world
                .workspace
                .members
                .get(window)
                .map(|state| state.home.output.clone());
            // Precompute adoption view before the mutable borrow.
            // Native-free only: unknown logical membership adopts the
            // screen's effective view. With the capability authoritative,
            // unknown native membership keeps the retained home with no
            // view adoption and never collapses (write authority is
            // fenced at publish; keeping the home invents no proof).
            // Unknown output never adopts: no fabricated homing.
            let mut adopt = if !self.connection.host_owned_workspace_domains()
                && receipt.is_none()
                && home_output
                    .as_ref()
                    .is_some_and(|home| Some(home) != fact.output.as_ref())
                && !flight_held
            {
                fact.output.as_ref().and_then(|output| {
                    self.effective_view(output)
                        .filter(|view| self.known_workspace(output, view))
                })
            } else {
                None
            };
            // Shared replacement: a retained home on a lost output
            // (absent from this report) whose workspace the fact's
            // live display now carries adopts that workspace, not
            // the shown view.
            if adopt.is_some()
                && self.connection.workspace_mode_setting()
                    == crate::workspace_scope::WorkspaceMode::Shared
                && let Some(home) = self
                    .world
                    .workspace
                    .members
                    .get(window)
                    .map(|state| state.home.clone())
                && !self
                    .world
                    .staged
                    .screens
                    .iter()
                    .any(|screen| screen.output == home.output)
                && !self
                    .world
                    .staged
                    .held_screens
                    .iter()
                    .any(|screen| screen.output == home.output)
                && let Some(output) = fact.output.as_ref()
                && self.known_workspace(output, &home.workspace.0)
            {
                adopt = Some(home.workspace.0.clone());
            }
            // Holds do not change provenance; exclusions retire the pin
            // with membership. Rule-only sticky suspends the rule
            // classification, not the underlying admission pin.
            if !flight_held
                && !derived_member.hold
                && !derived_member.excluded
                && !(derived_member.sticky
                    && self.world.intent.live_rule_only_sticky.contains(window))
            {
                self.world
                    .layout
                    .set_fixed_pinned(window, derived_member.retained_tile_pin);
            }
            if let Some(state) = self.world.workspace.members.get_mut(window) {
                // A retained live home is current truth; any stored home
                // pending for this window is stale and dropped.
                self.world.intent.pending_homes.remove(window);
                self.world.intent.prepared_homes.remove(window);
                self.world.intent.pending_seeds.remove(window);
                if flight_held {
                    // Outstanding membership flights shield homing: delayed
                    // arrival stays at the committed target until
                    // settlement proves otherwise. Only explicit float and
                    // hidden-lane (minimized or host-hidden) marks refresh;
                    // homing never flaps back.
                    state.floating = derived_member.floating;
                    state.minimized = derived_member.hidden;
                    state.geometry = fact.rect;
                    continue;
                }
                if let Some(known) = observed_known {
                    state.home = known;
                } else if let Some(view) = adopt
                    && let Some(output) = fact.output.clone()
                {
                    state.home = DomainKey {
                        output,
                        workspace: WorkspaceId(view),
                    };
                }
                // Contradictory receipts naming an unknown workspace hold:
                // keep the retained home, never fight newer input.
                state.floating = derived_member.floating;
                state.minimized = derived_member.hidden;
                state.geometry = fact.rect;
            } else {
                // Newcomer admission: truthful known receipt wins, else a
                // stored home restored onto its matched display, else the
                // screen's effective view (native-free only; never silent
                // absence). With the capability authoritative, unknown
                // native membership stays unhomed: newcomers publish no
                // row and authorize no writes until native evidence
                // arrives. A derived-sticky newcomer or a modal dialog
                // with a resolvable root never takes its stored home: the
                // modal pass below homes it to the root instead.
                let stored_home =
                    if observed_known.is_none() {
                        // Prepared domains were resolved (rows created) before
                        // publication; the sticky/modal exclusions are
                        // rechecked here against finalized derived state.
                        let prepared = self.world.intent.prepared_homes.remove(window);
                        match prepared {
                            Some(domain) => {
                                self.world.intent.pending_homes.remove(window);
                                self.world.intent.pending_seeds.remove(window);
                                if derived_member.sticky
                                    || matches!(
                                        self.transient_root(window),
                                        TransientRoot::Root(root) if root != *window
                                    )
                                {
                                    None
                                } else {
                                    Some(domain)
                                }
                            }
                            None => {
                                let stored =
                                    self.world.intent.pending_homes.remove(window).and_then(
                                        |stored| {
                                            if derived_member.sticky {
                                                return None;
                                            }
                                            if matches!(
                                                self.transient_root(window),
                                                TransientRoot::Root(root) if root != *window
                                            ) {
                                                return None;
                                            }
                                            self.restored_home_domain(window, &stored)
                                        },
                                    );
                                match stored {
                                    Some(domain) => {
                                        self.world.intent.pending_seeds.remove(window);
                                        Some(domain)
                                    }
                                    // No stored home: a pending first-
                                    // admission seed homes the newcomer
                                    // instead (stored intent already won
                                    // at ingest when present).
                                    None => self.seeded_newcomer_home(window, fact),
                                }
                            }
                        }
                    } else {
                        self.world.intent.pending_homes.remove(window);
                        self.world.intent.prepared_homes.remove(window);
                        self.world.intent.pending_seeds.remove(window);
                        None
                    };
                let home = observed_known.or(stored_home).or_else(|| {
                    if self.connection.host_owned_workspace_domains() {
                        None
                    } else {
                        fact.output.as_ref().and_then(|output| {
                            self.effective_view(output).map(|view| DomainKey {
                                output: output.clone(),
                                workspace: WorkspaceId(view),
                            })
                        })
                    }
                });
                if let Some(home) = home {
                    self.world.workspace.members.insert(
                        window.clone(),
                        MemberState {
                            home,
                            floating: derived_member.floating,
                            minimized: derived_member.hidden,
                            geometry: fact.rect,
                        },
                    );
                }
            }
        }
        // Sticky windows staged outside the facts loop (floating scopes)
        // never take a stored home either: drop theirs here. Raw sticky
        // facts count too: a sticky fact can stage outside facts/derived.
        let raw_sticky: BTreeSet<WindowId> = self
            .world
            .staged
            .observation
            .raw_windows
            .iter()
            .filter(|fact| fact.sticky == Some(true))
            .map(|fact| fact.window.clone())
            .collect();
        let sticky_homes: Vec<WindowId> = self
            .world
            .intent
            .pending_homes
            .keys()
            .filter(|window| raw_sticky.contains(*window) || self.derived_for(window).sticky)
            .cloned()
            .collect();
        for window in &sticky_homes {
            self.world.intent.pending_homes.remove(window);
            self.world.intent.prepared_homes.remove(window);
            self.world.intent.pending_seeds.remove(window);
        }
        // Modal transient root homing (non-host-owned only, contract
        // amendment 2026-12-24): a modal dialog with a resolvable root
        // takes the root's retained home whatever its own sticky
        // value, so it moves with the owner. In-flight transfers keep
        // their shielded homing; a broken chain keeps the home the main
        // pass assigned (never homed from that root).
        if !self.connection.host_owned_workspace_domains() {
            let ids: Vec<WindowId> = self.world.staged.facts.keys().cloned().collect();
            for window in ids {
                let TransientRoot::Root(root) = self.transient_root(&window) else {
                    continue;
                };
                if root == window {
                    continue;
                }
                let flight_held =
                    self.world
                        .settlement
                        .retained
                        .iter()
                        .any(|r| match &r.target.kind {
                            TransferKind::Window(w) => w == &window,
                            TransferKind::Migration => r.members.iter().any(|m| m == &window),
                            TransferKind::View => false,
                        });
                if flight_held {
                    continue;
                }
                let Some(root_home) = self.core_homing(&root) else {
                    continue;
                };
                if let Some(state) = self.world.workspace.members.get_mut(&window) {
                    state.home = root_home;
                }
            }
        }
        if self.world.staged.observation.inventory_complete {
            let mut present: BTreeSet<WindowId> = self.world.staged.facts.keys().cloned().collect();
            // Narrowly held rows are live presence without usable facts:
            // they never prune a retained member.
            for held in &self.world.staged.held_windows {
                present.insert(held.window.clone());
            }
            // Outstanding transfer members stay across the gap: absent
            // without a close never infers closure while a flight names
            // them (arrival may lag one report behind the commit).
            let mut flight_members: BTreeSet<WindowId> = BTreeSet::new();
            for retained in &self.world.settlement.retained {
                match &retained.target.kind {
                    TransferKind::Window(window) => {
                        flight_members.insert(window.clone());
                    }
                    TransferKind::Migration => {
                        for member in &retained.members {
                            flight_members.insert(member.clone());
                        }
                    }
                    TransferKind::View => {}
                }
            }
            self.world.workspace.members.retain(|window, state| {
                present.contains(window)
                    || !live_outputs.contains(&state.home.output.0)
                    || flight_members.contains(window)
                    || self.world.floating_scopes.contains(&state.home)
            });
        }
        self.prune_members_off_live(&live_outputs);
    }

    /// Resolve admitted newcomers' stored homes to live domains before
    /// publication, creating any missing ring rows up front so the first
    /// reply already carries the restored rows and the level-visibility
    /// hide. Eligibility mirrors reconcile's newcomer placement (known
    /// receipt wins there, so it is skipped here and never creates rows
    /// it would not use); reconcile rechecks sticky/modal exclusions
    /// against finalized state and falls back to late resolution for
    /// newcomers this pass did not see.
    pub(crate) fn prepare_stored_homes(&mut self) {
        if self.world.intent.pending_homes.is_empty() && self.world.intent.pending_seeds.is_empty()
        {
            return;
        }
        let mut windows: Vec<WindowId> = self.world.intent.pending_homes.keys().cloned().collect();
        windows.extend(self.world.intent.pending_seeds.keys().cloned());
        for window in windows {
            if self.world.workspace.members.contains_key(&window)
                || self.world.intent.prepared_homes.contains_key(&window)
            {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(&window).cloned() else {
                continue;
            };
            if fact.sticky == Some(true) {
                continue;
            }
            let derived = self.derived_for(&window);
            if derived.sticky || derived.excluded || derived.own_excluded {
                continue;
            }
            if matches!(
                self.transient_root(&window),
                TransientRoot::Root(root) if root != window
            ) {
                continue;
            }
            if let Some(receipt) = self.effective_logical_receipt(&fact)
                && let Some(output) = fact.output.as_ref()
                && (self.known_workspace(output, &receipt)
                    || (derived.floating && self.owning_output(&receipt).is_some()))
            {
                continue;
            }
            // A stored home always wins over a seed (ingest only keeps
            // a seed where no stored intent exists, so both present
            // means the stored home prepared first).
            let domain = if let Some(home) = self.world.intent.pending_homes.get(&window).cloned() {
                self.restored_home_domain(&window, &home)
            } else if self.connection.level_triggered_visibility()
                && let Some(seed) = self.world.intent.pending_seeds.get(&window).copied()
            {
                self.seed_home_domain(&fact, seed)
            } else {
                None
            };
            if let Some(domain) = domain {
                self.world.intent.prepared_homes.insert(window, domain);
            }
        }
    }

    /// Resolve a stored home: physical-return match wins; a display
    /// with no candidate acts as just unplugged (displaced entry on
    /// the ordinary-rule survivor, homed to its row there); ambiguous
    /// present keeps the view fallback. Refusals precede creation.
    pub(crate) fn restored_home_domain(
        &mut self,
        window: &WindowId,
        home: &IntentHome,
    ) -> Option<DomainKey> {
        if self.connection.workspace_mode_setting() == WorkspaceMode::Shared {
            return None;
        }
        let stored = OutputIdentity {
            manufacturer: home.manufacturer.clone(),
            model: home.model.clone(),
            serial: home.serial.clone(),
            connector: home.connector.clone(),
        };
        let entry = DisplacedEntry {
            workspaces: Vec::new(),
            owned: Vec::new(),
            dest: String::new(),
            origin_identity: stored.clone(),
            origin_tuple_contested: false,
            origin_connector_contested: false,
            active_view: None,
        };
        let live: Vec<(&str, &OutputIdentity)> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| (screen.output.0.as_str(), &screen.identity))
            .collect();
        if let Some(output) = match_physical_return(&entry, &live, &[]) {
            return self.domain_at_ordinal(&OutputId(output), home.ordinal);
        }
        let derived = self.derived_for(window);
        let candidate_present = live.iter().any(|(_, id)| same_physical_panel(&stored, id));
        if !self.connection.level_triggered_visibility()
            || !(tuple_readable(&stored) || connector_proved(&stored))
            || candidate_present
            || derived.sticky
            || derived.excluded
            || derived.own_excluded
            || matches!(self.transient_root(window), TransientRoot::Root(root) if root != *window)
        {
            return None;
        }
        let existing = self
            .world
            .workspace
            .displaced
            .iter()
            .find(|(_, record)| same_physical_panel(&record.origin_identity, &stored))
            .map(|(key, record)| (key.clone(), record.dest.clone(), record.owned.clone()));
        let dest = match &existing {
            Some((_, dest, _)) => dest.clone(),
            None => {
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
                let primary = Self::primary_output_in(&self.world.staged).map(|out| out.0.clone());
                choose_displaced_destination(&survivors, primary.as_deref(), None)?
            }
        };
        let ordinal = usize::try_from(home.ordinal).ok()?;
        let mut owned = existing
            .as_ref()
            .map_or_else(Vec::new, |(_, _, o)| o.clone());
        let have = owned.len();
        if ordinal >= have {
            let total: usize = self.world.workspace.mapping.values().map(Vec::len).sum();
            if total + (ordinal + 1 - have) > MAX_REPLY_WORKSPACES {
                return None;
            }
            while owned.len() <= ordinal {
                owned.push(self.create_trailing_workspace(
                    &OutputId(dest.clone()),
                    self.connection.default_tiled(),
                )?);
            }
        }
        let target = DomainKey {
            output: OutputId(dest.clone()),
            workspace: WorkspaceId(owned[ordinal].clone()),
        };
        match existing {
            Some((key, _, _)) => {
                let record = self.world.workspace.displaced.get_mut(&key)?;
                record.workspaces.extend(owned[have..].iter().cloned());
                record.owned = owned;
            }
            None => {
                // Retained facts mirror live screens; displaced too.
                let facts = &self.world.workspace.output_facts;
                let displaced = &self.world.workspace.displaced;
                let tuple_contested = tuple_readable(&stored)
                    && (facts.values().any(|f| {
                        tuple_readable(&f.identity) && tuples_equal(&f.identity, &stored)
                    }) || displaced.values().any(|r| {
                        tuple_readable(&r.origin_identity)
                            && tuples_equal(&r.origin_identity, &stored)
                    }));
                let connector_contested = connector_proved(&stored)
                    && (facts.values().any(|f| {
                        connector_proved(&f.identity) && f.identity.connector == stored.connector
                    }) || displaced.values().any(|r| {
                        connector_proved(&r.origin_identity)
                            && r.origin_identity.connector == stored.connector
                    }));
                let mut key = format!(
                    "\u{1}absent:{}:{}:{}:{}",
                    stored.manufacturer.as_deref().unwrap_or(""),
                    stored.model.as_deref().unwrap_or(""),
                    stored.serial.as_deref().unwrap_or(""),
                    stored.connector.as_deref().unwrap_or("")
                );
                while self.world.workspace.displaced.contains_key(&key)
                    || self.world.workspace.mapping.contains_key(&key)
                    || self.world.workspace.output_facts.contains_key(&key)
                {
                    key.push('\u{1}');
                }
                self.world.workspace.displaced.insert(
                    key,
                    DisplacedEntry {
                        workspaces: owned.clone(),
                        owned,
                        dest,
                        origin_identity: stored.clone(),
                        origin_tuple_contested: tuple_contested,
                        origin_connector_contested: connector_contested,
                        active_view: None,
                    },
                );
            }
        }
        Some(target)
    }

    /// Take the ring row at `ordinal` on one output, creating trailing
    /// rows up to it within the reply workspace cap. Shared by stored
    /// homes and home seeds; over-cap resolves to `None` (the caller
    /// falls back to the current view).
    pub(crate) fn domain_at_ordinal(
        &mut self,
        output_id: &OutputId,
        ordinal: u32,
    ) -> Option<DomainKey> {
        let ordinal = usize::try_from(ordinal).ok()?;
        // Up-front cap check: if the rows this ordinal needs would
        // exceed the reply workspace cap, resolve to None before
        // creating any of them (the caller falls back to the view).
        let ring_len = self
            .world
            .workspace
            .mapping
            .get(&output_id.0)
            .map_or(0, Vec::len);
        if ordinal >= ring_len {
            let total: usize = self.world.workspace.mapping.values().map(Vec::len).sum();
            if total + (ordinal + 1 - ring_len) > MAX_REPLY_WORKSPACES {
                return None;
            }
        }
        loop {
            let ring_len = self
                .world
                .workspace
                .mapping
                .get(&output_id.0)
                .map_or(0, Vec::len);
            if ordinal < ring_len {
                break;
            }
            let total: usize = self.world.workspace.mapping.values().map(Vec::len).sum();
            if total >= MAX_REPLY_WORKSPACES {
                return None;
            }
            self.create_trailing_workspace(output_id, self.connection.default_tiled())?;
        }
        let id = self
            .world
            .workspace
            .mapping
            .get(&output_id.0)?
            .get(ordinal)?
            .clone();
        Some(DomainKey {
            output: output_id.clone(),
            workspace: WorkspaceId(id),
        })
    }

    /// Resolve one newcomer's pending home seed to a live domain: the
    /// ring row at the native index on the fact's own output, creating
    /// rows up to it. Shared mode has no per-output rings. Secondary
    /// windows under primary-only carry no seed (the producer sends
    /// null; they have no native history) and join the current view
    /// through the ordinary fallback.
    pub(crate) fn seed_home_domain(
        &mut self,
        fact: &crate::world_report::WindowFact,
        seed: u32,
    ) -> Option<DomainKey> {
        if self.connection.workspace_mode_setting() == WorkspaceMode::Shared {
            return None;
        }
        let output_id = fact.output.clone()?;
        self.domain_at_ordinal(&output_id, seed)
    }

    /// Late seed resolution for a newcomer the prepare pass did not
    /// see: consume the pending seed under the same gate and the same
    /// sticky/modal exclusions as stored homes.
    pub(crate) fn seeded_newcomer_home(
        &mut self,
        window: &WindowId,
        fact: &crate::world_report::WindowFact,
    ) -> Option<DomainKey> {
        let seed = self.world.intent.pending_seeds.remove(window)?;
        if !self.connection.level_triggered_visibility() {
            return None;
        }
        if self.derived_for(window).sticky {
            return None;
        }
        if matches!(
            self.transient_root(window),
            TransientRoot::Root(root) if root != *window
        ) {
            return None;
        }
        self.seed_home_domain(fact, seed)
    }

    /// Emit stored homes for the level-triggered host (the capability
    /// that is true only where core assigns homes): merge each member's
    /// live homing - ring ordinal plus the home screen's panel identity -
    /// into its retained desire, preserving the float/sticky lanes.
    /// Idempotent over unchanged state, so revisions stay stable with no
    /// repeated intent writes. Returns whether any retained desire
    /// changed, for reply re-projection.
    pub(crate) fn sync_intent_homes(&mut self) -> bool {
        if !self.connection.level_triggered_visibility() {
            return false;
        }
        let windows: Vec<WindowId> = self.world.workspace.members.keys().cloned().collect();
        let mut changed = false;
        for window in windows {
            if self.derived_for(&window).sticky {
                continue;
            }
            let Some(home_key) = self.core_homing(&window) else {
                continue;
            };
            // A member homed on a displaced origin's workspace (recorded
            // homes are rekeyed to the survivor at disconnect, so the
            // workspace id is the discriminator) emits no home while
            // reclaim is pending: its stored origin home is preserved
            // untouched. That includes a member deliberately sent onto
            // a guest row during the displacement - the send follows
            // that workspace back on reclaim, and no survivor home is
            // stored for it meanwhile. Emission resumes once the
            // origin is reclaimed and the member is homed on a live
            // row again.
            let displaced_home = self.world.workspace.displaced.values().any(|entry| {
                entry
                    .workspaces
                    .iter()
                    .any(|id| id == &home_key.workspace.0)
            });
            if displaced_home {
                // Repair only home-free save rows (float while displaced).
                let origin_home = self.world.workspace.displaced.values().find_map(|entry| {
                    entry
                        .owned
                        .iter()
                        .position(|id| id == &home_key.workspace.0)
                        .map(|at| (entry.origin_identity.clone(), at))
                });
                if let Some((identity, at)) = &origin_home
                    && let Ok(ordinal) = u32::try_from(*at)
                {
                    match self.world.intent.intent_desired.get(&window) {
                        Some(Some(data)) if data.home.is_none() => {
                            let mut merged = data.clone();
                            merged.home = Some(IntentHome {
                                ordinal,
                                manufacturer: identity.manufacturer.clone(),
                                model: identity.model.clone(),
                                serial: identity.serial.clone(),
                                connector: identity.connector.clone(),
                            });
                            self.world
                                .intent
                                .intent_desired
                                .insert(window.clone(), Some(merged));
                            changed = true;
                        }
                        Some(None) => {
                            // An intent clear while displaced (e.g. an
                            // unstick upsert) must not publish a delete
                            // that erases the stored origin home before
                            // the display returns: repair the clear row
                            // to a home-only record carrying that home,
                            // like the live lane's clear repair below.
                            let record = crate::intent_data::IntentData::new(None, None).with_home(
                                IntentHome {
                                    ordinal,
                                    manufacturer: identity.manufacturer.clone(),
                                    model: identity.model.clone(),
                                    serial: identity.serial.clone(),
                                    connector: identity.connector.clone(),
                                },
                            );
                            self.world
                                .intent
                                .intent_desired
                                .insert(window.clone(), Some(record));
                            changed = true;
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let Some(ordinal) = self
                .world
                .workspace
                .mapping
                .get(&home_key.output.0)
                .and_then(|ring| ring.iter().position(|id| id == &home_key.workspace.0))
                .and_then(|at| u32::try_from(at).ok())
            else {
                continue;
            };
            let Some(identity) = self
                .world
                .staged
                .screens
                .iter()
                .find(|screen| screen.output == home_key.output)
                .map(|screen| screen.identity.clone())
            else {
                continue;
            };
            let home = IntentHome {
                ordinal,
                manufacturer: identity.manufacturer,
                model: identity.model,
                serial: identity.serial,
                connector: identity.connector,
            };
            match self.world.intent.intent_desired.get(&window) {
                Some(Some(data)) => {
                    if data.home.as_ref() != Some(&home) {
                        let mut merged = data.clone();
                        merged.home = Some(home);
                        self.world
                            .intent
                            .intent_desired
                            .insert(window.clone(), Some(merged));
                        changed = true;
                    }
                }
                Some(None) => {
                    let record = crate::intent_data::IntentData::new(None, None).with_home(home);
                    self.world
                        .intent
                        .intent_desired
                        .insert(window.clone(), Some(record));
                    changed = true;
                }
                None => {
                    if self.world.intent.intent_desired.len() < MAX_INTENT_DESIRED {
                        let record =
                            crate::intent_data::IntentData::new(None, None).with_home(home);
                        self.world
                            .intent
                            .intent_desired
                            .insert(window.clone(), Some(record));
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// D23 option B: forget the restore slot on the first confirmed
    /// per-window minimized rehome (receipt-proven staged home differs
    /// from a retained slot home). The same confirmed-rehome cleanup
    /// covers a live tiled/excepted external rehome: a window present
    /// tiled or excepted at its proven destination retains no
    /// restore slot on any other domain (the pair-convergence stale-slot
    /// invariant), so a later close cannot resurrect the source slot as
    /// a minimized row. Host-owned proof is the native receipt; on
    /// tiler-owned hosts (no receipt vocabulary) the live branch proves
    /// the destination by staged homing plus a post-sweep leaf or
    /// exception retained there, and the minimized branch by the core
    /// home reconcile adopted from the reported physical output, both
    /// under complete inventory, a complete destination screen, and no
    /// window/migration/gesture flight. Unknown receipts, held/excluded/hidden derived
    /// rows, in-flight window transfers, migrations, displaced sources,
    /// and closes never confirm; rightful minimized slots (the window
    /// itself not live tiled/excepted) stay untouched. Applied
    /// post-sweep, so same-turn move+rehome is covered too.
    /// Revision-neutral.
    pub(crate) fn confirmed_rehome_slot_forgets(&self) -> Vec<(DomainKey, WindowId)> {
        if !self.world.staged.observation.inventory_complete {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (window, fact) in &self.world.staged.facts {
            if fact.minimized != Some(true) {
                let live = self
                    .world
                    .staged
                    .derived
                    .get(window)
                    .is_some_and(|derived| {
                        !derived.hold
                            && !derived.excluded
                            && !derived.own_excluded
                            && !derived.hidden
                    })
                    && self.world.layout.is_tiled_or_exception_any(window);
                if !live {
                    continue;
                }
            }
            if self.world.staged.closes.contains(window) {
                continue;
            }
            let Some(output) = fact.output.clone() else {
                continue;
            };
            let dest = if self.connection.host_owned_workspace_domains() {
                let Some(receipt) = self.effective_logical_receipt(fact) else {
                    continue;
                };
                if !self.known_workspace(&output, &receipt) {
                    continue;
                }
                let Some(dest) = self.world.staged.homing.get(window) else {
                    continue;
                };
                if dest.output != output || dest.workspace.0 != receipt {
                    continue;
                }
                dest.clone()
            } else {
                // Tiler-owned proof: the reported physical output must
                // sit on a complete screen this report, and no open
                // gesture may shield the homing read. Live windows prove
                // the destination with staged homing plus the leaf or
                // exception the sweep retained there; minimised windows
                // prove it with the core home reconcile adopted from that
                // physical output (their staged hidden homing is the
                // same retained home, possibly one restage behind).
                if self
                    .world
                    .gesture
                    .retained
                    .as_ref()
                    .is_some_and(|session| session.window == *window)
                {
                    continue;
                }
                if !self
                    .world
                    .staged
                    .screens
                    .iter()
                    .any(|screen| screen.output == output && screen.complete)
                {
                    continue;
                }
                let dest = if fact.minimized == Some(true) {
                    let Some(core) = self.core_homing(window) else {
                        continue;
                    };
                    core
                } else {
                    let Some(staged) = self.world.staged.homing.get(window) else {
                        continue;
                    };
                    if !self.world.layout.is_tiled_window(staged, window)
                        && !self.world.layout.is_exception(staged, window)
                    {
                        continue;
                    }
                    staged.clone()
                };
                if dest.output != output || !self.known_workspace(&dest.output, &dest.workspace.0) {
                    continue;
                }
                // Minimised destination must already hold its own
                // restore slot (stored by this pass's sweep where the
                // destination domain is readable and unheld) before
                // any source slot is forgotten: a held or unreadable
                // destination stores nothing, and an already-minimised
                // move stores no destination slot, so the source slot
                // stays restorable until the window is live at the
                // destination (leaf proof above) or a destination
                // slot exists.
                if fact.minimized == Some(true)
                    && !self.world.layout.has_minimized_slot(&dest, window)
                {
                    continue;
                }
                dest
            };
            if self.world.settlement.retained.iter().any(
                |retained| matches!(&retained.target.kind, TransferKind::Window(w) if w == window),
            ) {
                continue;
            }
            for key in self.world.layout.domain_keys() {
                if key == dest {
                    continue;
                }
                if self.world.workspace.displaced.contains_key(&key.output.0) {
                    continue;
                }
                if !self.world.layout.has_minimized_slot(&key, window) {
                    continue;
                }
                if self.world.settlement.retained.iter().any(|retained| {
                    matches!(retained.target.kind, TransferKind::Migration)
                        && (retained.source_workspace == key.workspace.0
                            && retained.source_output == key.output
                            || retained.target.target_workspace == dest.workspace.0
                                && retained.target.target_output == dest.output)
                }) {
                    continue;
                }
                out.push((key, window.clone()));
            }
        }
        out
    }

    /// Read-only hostability probe for [`WorldEngine::relocate_session_for_move`]:
    /// whether the move relocation would succeed without mutating the layout.
    /// Absent or empty sources always host (nothing stateful to carry);
    /// otherwise the target screen must exist with a valid work area/inset,
    /// the destination must be unoccupied, and the retained domain must
    /// validate at the requested geometry.
    pub(crate) fn can_relocate_session_for_move(
        &self,
        source: &DomainKey,
        target: &DomainKey,
    ) -> bool {
        if source == target {
            return true;
        }
        if !self.world.layout.contains_domain(source) {
            return true;
        }
        let nonempty = self.world.layout.tiled_count(source) > 0
            || self.world.layout.exception_count(source) > 0
            || self
                .world
                .layout
                .suppressed_exception_windows(source)
                .next()
                .is_some()
            || self.world.layout.minimized_count(source) > 0;
        if !nonempty {
            return true;
        }
        let Some(screen) = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == target.output)
        else {
            return false;
        };
        let Some(area) = screen.work_area else {
            return false;
        };
        let Some(outer_gap) =
            WorldEngine::scale_once(self.connection.outer_gap_setting(), screen.scale)
        else {
            return false;
        };
        let Ok(bounds) = crate::geometry::inset_bounds(area, outer_gap) else {
            return false;
        };
        if self.world.layout.contains_domain(target) {
            return false;
        }
        let Some(gap) = WorldEngine::scale_once(self.connection.gap_setting(), screen.scale) else {
            return false;
        };
        self.world
            .layout
            .can_relocate_domain(source, target, bounds, gap)
    }

    /// Move one retained layout domain across outputs, preserving its tree,
    /// shares, focus, focus history, exceptions, restore slots and accepted
    /// revision (hotplug displacement, return, and migration-refusal rollback
    /// share this path). Returns false without mutation when the target
    /// geometry cannot host the source or the exact-domain relocation refuses.
    /// An empty source is simply dropped; an absent source is a no-op success.
    pub(crate) fn relocate_session_for_move(
        &mut self,
        source: &DomainKey,
        target: &DomainKey,
    ) -> bool {
        if source == target {
            return true;
        }
        if !self.world.layout.contains_domain(source) {
            return true;
        }
        let nonempty = self.world.layout.tiled_count(source) > 0
            || self.world.layout.exception_count(source) > 0
            || self
                .world
                .layout
                .suppressed_exception_windows(source)
                .next()
                .is_some()
            || self.world.layout.minimized_count(source) > 0;
        if !nonempty {
            self.world.layout.drop_domain(source);
            return true;
        }
        let Some(screen) = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == target.output)
        else {
            return false;
        };
        let Some(area) = screen.work_area else {
            return false;
        };
        let Some(outer_gap) =
            WorldEngine::scale_once(self.connection.outer_gap_setting(), screen.scale)
        else {
            return false;
        };
        let Ok(bounds) = crate::geometry::inset_bounds(area, outer_gap) else {
            return false;
        };
        if self.world.layout.contains_domain(target) {
            return false;
        }
        let Some(gap) = WorldEngine::scale_once(self.connection.gap_setting(), screen.scale) else {
            return false;
        };
        self.world
            .layout
            .relocate_domain(source, target, bounds, gap, outer_gap)
    }
}
