//! In-process home classification for detached fullscreen surfaces with no
//! logical Home.
//!
//! The v4 wire carries no slot list and no physical-order lane for detached
//! surfaces. This module derives a read-only, core-owned snapshot from one
//! accepted observation: every detached surface grounded by clean fullscreen
//! facts whose lifetimes are *not* retained workspace members, plus the exact
//! accepted physical current for its output. A surface with any grounded
//! member (a homed peer) is suppressed, so the classifier never invents a
//! Home and never authorizes a select for a homed target.
//!
//! The snapshot and grant are Rust-only values: they never enter
//! [`crate::world_report::WorldReplyV4`] and change no wire contract. The
//! grant carries exact custody (`core_generation`), the accepted revision and
//! observation sequence, the typed accepted source, and the detached
//! destination, so a downstream route refuses a stale or redundant request
//! before any native dispatch. Classification and authorization have no
//! engine side effects: they read only the retained accepted evidence.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::OutputId;
use crate::ids::NativeWorkspaceId;
use crate::session::DomainKey;
use crate::world_engine::WorldState;
use crate::world_report::{
    DetachedRef, HoldReason, NativeWorkspaceFact, ViewRef, WindowFact, WorldReplyV4,
};
use crate::world_staged::StagedReport;
use crate::world_workspace_state::WorkspaceState;

/// One detached surface with grounded fullscreen facts and no retained
/// logical Home. `current` is the exact accepted detached-current match on
/// the same native observation, never a guessed or remembered view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhomedFullscreenSlot {
    pub surface: DetachedRef,
    pub current: bool,
}

/// One output's unhomed detached surfaces plus the exact accepted physical
/// current used as the pre-dispatch source evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhomedFullscreenOutput {
    pub output: OutputId,
    pub current: ViewRef,
    pub slots: Vec<UnhomedFullscreenSlot>,
}

/// Read-only accepted snapshot. Slots are deterministic by detached surface
/// id; native Mission Control order is not carried on the wire and remains
/// the adapter's mechanical live read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhomedFullscreenSnapshot {
    /// Engine custody that produced the evidence.
    pub core_generation: String,
    /// Accepted state revision the evidence was captured at.
    pub revision: u64,
    /// Accepted observation sequence the evidence was captured from.
    pub observation_seq: u64,
    /// Outputs with at least one unhomed detached surface. An output with no
    /// slot is absent, never published as an empty group.
    pub outputs: Vec<UnhomedFullscreenOutput>,
}

impl UnhomedFullscreenSnapshot {
    /// Exact accepted identity this snapshot was captured under: the value a
    /// render must bind and later authorize with.
    #[must_use]
    pub fn stamp(&self) -> UnhomedFullscreenStamp {
        UnhomedFullscreenStamp {
            core_generation: self.core_generation.clone(),
            revision: self.revision,
            observation_seq: self.observation_seq,
        }
    }
}

/// Exact accepted-snapshot identity stamped on a rendered unhomed slot and
/// carried through its click into authorization. Possession binds the click
/// to the observation the user saw: a newer accepted snapshot (even one that
/// still lists the same surface) changes this stamp and the click refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhomedFullscreenStamp {
    pub core_generation: String,
    pub revision: u64,
    pub observation_seq: u64,
}

/// Exact authorization for one unhomed detached select. Possession of a grant
/// proves the target was an unhomed slot at the named accepted snapshot and
/// that `source` was the accepted physical current (not the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhomedFullscreenGrant {
    pub core_generation: String,
    pub revision: u64,
    pub observation_seq: u64,
    /// Exact accepted physical source. Never the destination: a current
    /// target is redundant and yields no grant.
    pub source: ViewRef,
    pub destination: DetachedRef,
}

/// Retained accepted classification. Not serialized and not part of any
/// contract; the v4 reply never reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UnhomedHomeState {
    core_generation: String,
    revision: u64,
    observation_seq: u64,
    /// `false` means the accepted report was not proven complete, so the
    /// snapshot is unknown rather than known-empty.
    proven: bool,
    outputs: Vec<UnhomedFullscreenOutput>,
}

impl UnhomedHomeState {
    #[must_use]
    pub(crate) fn snapshot(&self) -> Option<UnhomedFullscreenSnapshot> {
        self.proven.then(|| UnhomedFullscreenSnapshot {
            core_generation: self.core_generation.clone(),
            revision: self.revision,
            observation_seq: self.observation_seq,
            outputs: self.outputs.clone(),
        })
    }

    #[must_use]
    pub(crate) fn authorize(
        &self,
        core_generation: &str,
        revision: u64,
        observation_seq: u64,
        destination: &DetachedRef,
    ) -> Option<UnhomedFullscreenGrant> {
        if !self.proven
            || self.core_generation.as_str() != core_generation
            || self.revision != revision
            || self.observation_seq != observation_seq
        {
            return None;
        }
        let output = self
            .outputs
            .iter()
            .find(|output| output.output == destination.output)?;
        let slot = output
            .slots
            .iter()
            .find(|slot| &slot.surface == destination)?;
        if slot.current {
            return None;
        }
        Some(UnhomedFullscreenGrant {
            core_generation: self.core_generation.clone(),
            revision: self.revision,
            observation_seq: self.observation_seq,
            source: output.current.clone(),
            destination: destination.clone(),
        })
    }
}

/// Derive the retained classifier from one accepted transaction. Reads only:
/// no member, view, focus, settlement, or hold state is written.
pub(crate) fn capture(
    world: &WorldState,
    held_scopes: &BTreeSet<DomainKey>,
    detached_fullscreen_view: bool,
    reply: &WorldReplyV4,
) -> UnhomedHomeState {
    let WorldState {
        staged,
        workspace,
        hold_reasons,
        ..
    } = world;
    if !detached_fullscreen_view
        || !staged.observation.inventory_complete
        || !staged.held_screens.is_empty()
        || !staged.held_windows.is_empty()
        || !staged.held_native.is_empty()
    {
        return UnhomedHomeState::default();
    }

    let mut rows = BTreeMap::new();
    for row in &staged.observation.native {
        if rows.insert(&row.output, row).is_some() {
            // Duplicate native rows for one output are incoherent; the whole
            // accepted observation is unusable for exact-current evidence.
            return UnhomedHomeState::default();
        }
    }
    // The snapshot's proof is capture-wide. No row can be treated as
    // proven empty until all reported outputs have a typed current.
    if rows.len() != staged.screens.len() {
        return UnhomedHomeState::default();
    }

    let mut outputs = Vec::new();
    for (output, row) in rows {
        if !screen_proven(&staged.screens, output) || output_held(hold_reasons, held_scopes, output)
        {
            return UnhomedHomeState::default();
        }
        let Some(current) = accepted_current(row) else {
            return UnhomedHomeState::default();
        };
        let slots = unhomed_slots(staged, workspace, output, row);
        if slots.is_empty() {
            continue;
        }
        outputs.push(UnhomedFullscreenOutput {
            output: output.clone(),
            current,
            slots,
        });
    }
    UnhomedHomeState {
        core_generation: reply.core_generation.clone(),
        revision: reply.state_revision,
        observation_seq: reply.based_on_observation_seq,
        proven: true,
        outputs,
    }
}

/// Exact accepted physical current for one native row. Any unknown, partial,
/// contradictory, or unparsable leg yields `None`: no slot is published from
/// an output whose pre-dispatch source cannot be named.
fn accepted_current(row: &crate::world_report::NativeObservation) -> Option<ViewRef> {
    if !row.current_known {
        return None;
    }
    match (&row.current_native, &row.detached_current) {
        (Some(native), None) => {
            let workspace = NativeWorkspaceId::parse(native)?;
            Some(ViewRef::Native {
                output: row.output.clone(),
                workspace,
            })
        }
        (None, Some(detached)) if detached.output == row.output => {
            Some(ViewRef::Detached(detached.clone()))
        }
        _ => None,
    }
}

fn screen_proven(screens: &[crate::world_report::ScreenReport], output: &OutputId) -> bool {
    let mut matching = screens.iter().filter(|screen| &screen.output == output);
    let Some(screen) = matching.next() else {
        return false;
    };
    matching.next().is_none() && screen.complete && screen.full_rect.is_some()
}

fn output_held(
    hold_reasons: &BTreeMap<DomainKey, HoldReason>,
    held_scopes: &BTreeSet<DomainKey>,
    output: &OutputId,
) -> bool {
    hold_reasons.keys().any(|key| &key.output == output)
        || held_scopes.iter().any(|key| &key.output == output)
}

/// Prove an exact unhomed source and an existing Desktop on the same fresh
/// native row. Unlike the indicator snapshot this only authorizes one output;
/// the caller already proved a fresh physical current for it. Reclassify
/// against this command's observation rather than a previous render.
pub(crate) fn proves_bound_desktop_return(
    staged: &StagedReport,
    workspace: &WorkspaceState,
    source: &DetachedRef,
    binding: &str,
) -> bool {
    if !staged.observation.inventory_complete
        || !staged.held_screens.is_empty()
        || !staged.held_windows.is_empty()
        || !staged.held_native.is_empty()
    {
        return false;
    }
    let mut rows = staged
        .observation
        .native
        .iter()
        .filter(|row| row.output == source.output);
    let Some(row) = rows.next() else {
        return false;
    };
    if rows.next().is_some()
        || !row.current_known
        || row.current_native.is_some()
        || row.detached_current.as_ref() != Some(source)
        || !row.native_order.iter().any(|native| native == binding)
    {
        return false;
    }
    // Every live lifetime on the exact source surface must be coherently
    // unhomed. Excluded and explicitly closed lifetimes are not live peers.
    // An intrinsic hold is never a Missing-Home-only hold: filtering it
    // before validation would let a held peer co-sign a surface it cannot
    // prove.
    let mut peer_seen = false;
    for fact in &staged.observation.raw_windows {
        if fact.detached_surface.as_ref() != Some(source)
            || staged.excluded.contains(&fact.window)
            || staged.closes.contains(&fact.window)
        {
            continue;
        }
        peer_seen = true;
        // Old candidate selection required a classified row for a
        // non-member; an unclassified live peer stays fail-closed here.
        let clean = staged
            .derived
            .get(&fact.window)
            .is_some_and(|row| !row.hold || row.hold_for_missing_detached_home);
        if !clean || !grounded(fact, source, workspace) {
            return false;
        }
    }
    peer_seen
}

/// Grounded detached surfaces for one proven output. A hold solely for lack
/// of a Home still permits native Space selection, not window actuation.
/// Every matching candidate must be clean; any live homed peer suppresses
/// the whole surface, even when the peer cannot itself prove a slot.
fn unhomed_slots(
    staged: &StagedReport,
    workspace: &WorkspaceState,
    output: &OutputId,
    row: &crate::world_report::NativeObservation,
) -> Vec<UnhomedFullscreenSlot> {
    let mut surfaces: BTreeMap<&crate::ids::DetachedSurfaceId, (&DetachedRef, bool)> =
        BTreeMap::new();
    for fact in &staged.observation.raw_windows {
        let Some(surface) = fact.detached_surface.as_ref() else {
            continue;
        };
        if &surface.output != output || !slot_candidate(staged, workspace, fact) {
            continue;
        }
        let entry = surfaces.entry(&surface.surface).or_insert((surface, false));
        if !grounded(fact, surface, workspace) {
            entry.1 = true;
        }
    }
    surfaces
        .into_values()
        .filter(|(_, suppressed)| !*suppressed)
        .map(|(surface, _)| UnhomedFullscreenSlot {
            surface: (*surface).clone(),
            current: row.detached_current.as_ref() == Some(surface),
        })
        .collect()
}

fn slot_candidate(staged: &StagedReport, workspace: &WorkspaceState, fact: &WindowFact) -> bool {
    !staged.excluded.contains(&fact.window)
        && !staged.closes.contains(&fact.window)
        && (staged
            .derived
            .get(&fact.window)
            .is_some_and(|row| !row.hold || row.hold_for_missing_detached_home)
            || workspace.members.contains_key(&fact.window))
}

fn grounded(fact: &WindowFact, surface: &DetachedRef, workspace: &WorkspaceState) -> bool {
    fact.output.as_ref() == Some(&surface.output)
        && fact.fullscreen == Some(true)
        && fact.native_workspace == NativeWorkspaceFact::Null
        && fact.minimized != Some(true)
        && fact.host_hidden != Some(true)
        // The single homing owner decides: any retained member on the exact
        // matching lifetime means the surface has a Home, including a homed
        // peer alongside an unhomed lifetime.
        && !workspace.members.contains_key(&fact.window)
}
