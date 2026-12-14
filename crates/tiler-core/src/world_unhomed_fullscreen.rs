//! Home classification for detached fullscreen surfaces with no logical
//! Home.
//!
//! This module derives, from one accepted observation, every detached
//! surface grounded by clean fullscreen facts whose lifetimes are *not*
//! retained workspace members. A surface with any grounded member (a homed
//! peer) is suppressed, so the classifier never invents a Home and never
//! selects a homed target. The surfaces publish as
//! [`PagerDetachedSlot`](crate::world_presentation::PagerDetachedSlot) rows
//! on the normal pager, and only the proven publication identity (core
//! generation, state revision, observation sequence), the exact
//! per-surface lifetime witness, and the per-output physical source are
//! retained so a later [`SelectDetached`](crate::world_report::WorldCommand::SelectDetached)
//! click can be stamp-checked against the last accepted render, prove
//! the clicked surface and lifetime were published under that stamp, and
//! then reclassify against its own fresh observation. Classification
//! reads only: no member, view, focus, settlement, or hold state is
//! written.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::ids::NativeWorkspaceId;
use crate::session::DomainKey;
use crate::world_engine::WorldState;
use crate::world_presentation::PagerDetachedSlot;
use crate::world_report::{
    DetachedDestination, DetachedRef, HoldReason, MAX_NATIVE_PER_OUTPUT, NativeWorkspaceFact,
    ViewRef, WindowFact,
};
use crate::world_staged::StagedReport;
use crate::world_workspace_state::WorkspaceState;

/// Exact proven publication identity retained from the last accepted
/// render: the custody generation, state revision, and observation
/// sequence a pager slot was rendered under. A
/// [`SelectDetached`](crate::world_report::WorldCommand::SelectDetached)
/// click must carry this exact stamp; anything else is stale. Alongside
/// it, only the exact published lifetime witness per surface and the
/// typed physical source per output are retained — internal fences, no
/// snapshot, slot list, or grant API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DetachedRenderStamp {
    pub(crate) core_generation: String,
    pub(crate) revision: u64,
    pub(crate) observation_seq: u64,
}

/// One accepted render's proven detached pager capture: the retained
/// stamp (`None` when the accepted observation was not proven complete,
/// so slots are unknown rather than known-empty) plus the proven slots
/// per output that carry at least one surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CapturedDetachedPager {
    pub(crate) stamp: Option<DetachedRenderStamp>,
    pub(crate) slots: Vec<(OutputId, Vec<PagerDetachedSlot>)>,
    /// Exact published lifetime witness per projected surface: the
    /// smallest proven peer at capture. A click must name this same
    /// lifetime, so a closed or replaced witness, a reused surface id,
    /// or a newly appeared surface refuses stale.
    pub(crate) witnesses: BTreeMap<DetachedRef, WindowId>,
    /// Typed physical source per structurally proven output at capture.
    /// A click's fresh preimage must equal it, fencing a native switch
    /// during fresh command capture.
    pub(crate) sources: BTreeMap<OutputId, ViewRef>,
}

/// Fresh reclassification of one detached surface against a command's own
/// observation: the frozen destination whose member is the stable witness
/// (the smallest peer lifetime on the surface — a settlement witness,
/// never a focus winner), the exact physical preimage, and whether the
/// surface already is the physical current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FreshUnhomedDetached {
    pub(crate) destination: DetachedDestination,
    pub(crate) preimage: ViewRef,
    pub(crate) current: bool,
}

/// Derive the proven pager capture from one accepted transaction. Reads
/// only: no member, view, focus, settlement, or hold state is written.
/// Structural proof (inventory, screens, typed currents) is
/// capture-wide: any unproven leg withholds the stamp and every slot,
/// so an unknown observation never renders as known-empty. A proven
/// output with no eligible surface is known-empty and publishes no
/// slots without suppressing a sibling output.
pub(crate) fn capture(
    world: &WorldState,
    held_scopes: &BTreeSet<DomainKey>,
    detached_fullscreen_view: bool,
    core_generation: &str,
    revision: u64,
    observation_seq: u64,
) -> CapturedDetachedPager {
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
        return CapturedDetachedPager::default();
    }

    let mut rows = BTreeMap::new();
    for row in &staged.observation.native {
        if rows.insert(&row.output, row).is_some() {
            // Duplicate native rows for one output are incoherent; the whole
            // accepted observation is unusable for exact-current evidence.
            return CapturedDetachedPager::default();
        }
    }
    // The stamp's proof is capture-wide. No row can be treated as
    // proven empty until all reported outputs have a typed current.
    if rows.len() != staged.screens.len() {
        return CapturedDetachedPager::default();
    }

    let mut sources = BTreeMap::new();
    for (&output, &row) in &rows {
        if !screen_proven(&staged.screens, output) || output_held(hold_reasons, held_scopes, output)
        {
            return CapturedDetachedPager::default();
        }
        let Some(source) = accepted_current(row) else {
            return CapturedDetachedPager::default();
        };
        sources.insert(output.clone(), source);
    }

    let mut surfaces = index_unhomed_surfaces(staged, workspace, &rows);
    let mut slots = Vec::new();
    let mut witnesses = BTreeMap::new();
    for (output, row) in rows {
        let Some(output_surfaces) = surfaces.remove(output) else {
            continue;
        };
        let output_slots = unhomed_slots(output_surfaces, row);
        if !output_slots.is_empty() {
            let mut projected = Vec::with_capacity(output_slots.len());
            for (slot, member) in output_slots {
                witnesses.insert(slot.surface.clone(), member);
                projected.push(slot);
            }
            slots.push((output.clone(), projected));
        }
    }
    CapturedDetachedPager {
        stamp: Some(DetachedRenderStamp {
            core_generation: core_generation.to_owned(),
            revision,
            observation_seq,
        }),
        slots,
        witnesses,
        sources,
    }
}

/// Reclassify one detached surface against a fresh command observation.
/// Every live peer on the exact surface must be coherently unhomed; any
/// homed, held, excluded-adjacent, or otherwise unproven peer suppresses
/// the whole surface. Several proven peers keep the surface eligible: the
/// smallest peer lifetime freezes as the settlement witness. Reads only.
pub(crate) fn fresh_unhomed_detached(
    staged: &StagedReport,
    workspace: &WorkspaceState,
    hold_reasons: &BTreeMap<DomainKey, HoldReason>,
    held_scopes: &BTreeSet<DomainKey>,
    surface: &DetachedRef,
) -> Option<FreshUnhomedDetached> {
    if !staged.observation.inventory_complete
        || !staged.held_screens.is_empty()
        || !staged.held_windows.is_empty()
        || !staged.held_native.is_empty()
    {
        return None;
    }
    let mut rows = staged
        .observation
        .native
        .iter()
        .filter(|row| row.output == surface.output);
    let row = rows.next()?;
    if rows.next().is_some() || !screen_proven(&staged.screens, &surface.output) {
        return None;
    }
    if output_held(hold_reasons, held_scopes, &surface.output) {
        return None;
    }
    let preimage = accepted_current(row)?;
    let mut member: Option<WindowId> = None;
    for fact in &staged.observation.raw_windows {
        if fact.detached_surface.as_ref() != Some(surface)
            || staged.excluded.contains(&fact.window)
            || staged.closes.contains(&fact.window)
        {
            continue;
        }
        if !proves_unhomed_peer(staged, workspace, fact, surface) {
            return None;
        }
        if member.as_ref().is_none_or(|current| fact.window < *current) {
            member = Some(fact.window.clone());
        }
    }
    let member = member?;
    Some(FreshUnhomedDetached {
        destination: DetachedDestination {
            surface: surface.clone(),
            member,
        },
        preimage,
        current: row.detached_current.as_ref() == Some(surface),
    })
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
        if !proves_unhomed_peer(staged, workspace, fact, source) {
            return false;
        }
    }
    peer_seen
}

type UnhomedSurfaces<'a> =
    BTreeMap<&'a crate::ids::DetachedSurfaceId, (&'a DetachedRef, bool, Option<&'a WindowId>)>;

/// Grounded detached surfaces for proven outputs. A hold solely for lack
/// of a Home still permits native Space selection, not window actuation.
/// Every live peer must be clean and grounded for the surface to supply a slot.
fn index_unhomed_surfaces<'a>(
    staged: &'a StagedReport,
    workspace: &WorkspaceState,
    rows: &BTreeMap<&OutputId, &crate::world_report::NativeObservation>,
) -> BTreeMap<&'a OutputId, UnhomedSurfaces<'a>> {
    let mut surfaces = BTreeMap::<_, UnhomedSurfaces<'_>>::new();
    for fact in &staged.observation.raw_windows {
        let Some(surface) = fact.detached_surface.as_ref() else {
            continue;
        };
        if !rows.contains_key(&surface.output)
            || staged.excluded.contains(&fact.window)
            || staged.closes.contains(&fact.window)
        {
            continue;
        }
        let entry = surfaces
            .entry(&surface.output)
            .or_default()
            .entry(&surface.surface)
            .or_insert((surface, false, None));
        if !proves_unhomed_peer(staged, workspace, fact, surface) {
            entry.1 = true;
        } else if entry.2.is_none_or(|current| &fact.window < current) {
            entry.2 = Some(&fact.window);
        }
    }
    surfaces
}

fn unhomed_slots(
    surfaces: UnhomedSurfaces<'_>,
    row: &crate::world_report::NativeObservation,
) -> Vec<(PagerDetachedSlot, WindowId)> {
    let mut proven: Vec<(PagerDetachedSlot, WindowId)> = surfaces
        .into_values()
        .filter_map(|(surface, suppressed, member)| {
            if suppressed {
                return None;
            }
            let member = member?;
            Some((
                PagerDetachedSlot {
                    surface: (*surface).clone(),
                    current: row.detached_current.as_ref() == Some(surface),
                },
                member.clone(),
            ))
        })
        .collect();
    // Reply validation caps detached slots per output; projecting more
    // would invalidate every reply from this output. Keep the exact
    // current surface first, then the remaining proven surfaces in
    // deterministic (surface-id) order, up to the cap. Witnesses are
    // retained only for projected slots (the caller inserts from this
    // returned vec), so dropped surfaces stay unclickable.
    if proven.len() > MAX_NATIVE_PER_OUTPUT {
        let mut kept: Vec<(PagerDetachedSlot, WindowId)> =
            Vec::with_capacity(MAX_NATIVE_PER_OUTPUT);
        let mut rest: Vec<(PagerDetachedSlot, WindowId)> = Vec::new();
        for item in proven {
            if item.0.current && kept.is_empty() {
                kept.push(item);
            } else {
                rest.push(item);
            }
        }
        kept.extend(rest.into_iter().take(MAX_NATIVE_PER_OUTPUT - kept.len()));
        proven = kept;
    }
    proven
}

fn proves_unhomed_peer(
    staged: &StagedReport,
    workspace: &WorkspaceState,
    fact: &WindowFact,
    surface: &DetachedRef,
) -> bool {
    staged
        .derived
        .get(&fact.window)
        .is_some_and(|row| !row.hold || row.hold_for_missing_detached_home)
        && grounded(fact, surface, workspace)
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
