//! Reusable observation-convergence phase helpers shared by single-domain
//! and canonical-pair convergence.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{Node, NodeId, WindowId};
use crate::geometry::Rect;
use crate::policy::LayoutPolicy;
use crate::session::{DomainKey, ExceptionFlags, ObservedWindow, RefusalKind};

use super::group_alloc::GroupAllocator;
use crate::size_hints::{FixedSizePredicate, WindowSizeHints, is_fixed_size_with};

use super::admission::plan_admission_leg;
use super::focus::domain_focus_resolves;
use super::outcome::LayoutFailure;
use super::restore::best_effort_rejoin;
use super::state::{DomainException, DomainLayout, DomainRestoreSlot, LayoutConfig};
use super::tree_edit::{admission_placement_for, remove_leaf_from_tree};

/// Target domain selector for shared classification without duplicating logic
/// between single-domain and pair convergence.
pub(super) enum ClassificationDomains<'a> {
    Single(&'a mut DomainLayout),
    Pair {
        source_key: &'a DomainKey,
        source: &'a mut DomainLayout,
        target_key: &'a DomainKey,
        target: &'a mut DomainLayout,
    },
}

impl ClassificationDomains<'_> {
    fn contains_exception(&self, id: &WindowId) -> bool {
        match self {
            Self::Single(domain) => domain.exceptions.contains_key(id),
            Self::Pair { source, target, .. } => {
                source.exceptions.contains_key(id) || target.exceptions.contains_key(id)
            }
        }
    }

    fn remove_exception(&mut self, id: &WindowId) {
        match self {
            Self::Single(domain) => {
                domain.exceptions.remove(id);
            }
            Self::Pair { source, target, .. } => {
                source.exceptions.remove(id);
                target.exceptions.remove(id);
            }
        }
    }

    fn clear_born_fullscreen_hold(&mut self, id: &WindowId) {
        match self {
            Self::Single(domain) => {
                if let Some(exception) = domain.exceptions.get_mut(id) {
                    exception.born_fullscreen_hold = false;
                }
            }
            Self::Pair { source, target, .. } => {
                if let Some(exception) = source.exceptions.get_mut(id) {
                    exception.born_fullscreen_hold = false;
                }
                if let Some(exception) = target.exceptions.get_mut(id) {
                    exception.born_fullscreen_hold = false;
                }
            }
        }
    }

    fn insert_exception(&mut self, entry: &ObservedWindow, exception: DomainException) {
        match self {
            Self::Single(domain) => {
                domain.exceptions.insert(entry.window.clone(), exception);
            }
            Self::Pair {
                source_key,
                source,
                target_key,
                target,
            } => {
                if entry.output == source_key.output && entry.workspace == source_key.workspace {
                    source.exceptions.insert(entry.window.clone(), exception);
                } else if entry.output == target_key.output
                    && entry.workspace == target_key.workspace
                {
                    target.exceptions.insert(entry.window.clone(), exception);
                }
            }
        }
    }
}

/// Floating exception with every overlay flag clear; geometry kept only where
/// already held, never fabricated.
pub(super) fn floating_exception(geometry: Option<Rect>) -> DomainException {
    DomainException {
        flags: ExceptionFlags {
            floating: true,
            fullscreen: false,
            maximized: false,
            sticky: false,
        },
        floating_geometry: geometry,
        born_fullscreen_hold: false,
    }
}

/// Slotless born-fullscreen hold: the same floating placeholder, stamped
/// with internal hold provenance so observation matching can tell it from a
/// genuine float whose truthful observation is non-floating fullscreen.
pub(super) fn born_fullscreen_exception() -> DomainException {
    DomainException {
        born_fullscreen_hold: true,
        ..floating_exception(None)
    }
}

/// Whether `exception` may park in the suppressed (non-visible) map:
/// every non-sticky exception, including maximised/fullscreen-flagged
/// records and born-fullscreen holds. Sticky windows stay visible
/// across views, so they never park.
pub(super) fn is_parkable_exception(exception: &DomainException) -> bool {
    !exception.flags.sticky
}

/// Move a parkable exception in `domain` to the suppressed map,
/// keeping the exact record (flags and live floating geometry). Returns
/// whether a record moved.
pub(super) fn park_exception(domain: &mut DomainLayout, id: &WindowId) -> bool {
    match domain.exceptions.get(id) {
        Some(exception) if is_parkable_exception(exception) => {
            let record = domain.exceptions.remove(id).expect("checked above");
            domain.suppressed_exceptions.insert(id.clone(), record);
            true
        }
        _ => false,
    }
}

/// Restore a suppressed exception in `domain` to the visible exceptions
/// map with its exact record. Returns whether a record moved.
pub(super) fn restore_suppressed_exception(domain: &mut DomainLayout, id: &WindowId) -> bool {
    match domain.suppressed_exceptions.remove(id) {
        Some(record) => {
            domain.exceptions.insert(id.clone(), record);
            true
        }
        None => false,
    }
}

/// Whether the union of visible+suppressed exception records is equal
/// across two domains, without cloning either map: the common exact
/// per-map equality short-circuits, otherwise both unions are compared
/// by a merge walk over the sorted maps. Disjointness within a domain
/// is a topology invariant; a duplicated id across maps would surface
/// as a length mismatch in the walk.
pub(super) fn exception_unions_equal(
    a_exceptions: &BTreeMap<WindowId, DomainException>,
    a_suppressed: &BTreeMap<WindowId, DomainException>,
    b_exceptions: &BTreeMap<WindowId, DomainException>,
    b_suppressed: &BTreeMap<WindowId, DomainException>,
) -> bool {
    if a_exceptions == b_exceptions && a_suppressed == b_suppressed {
        return true;
    }
    if a_exceptions.len() + a_suppressed.len() != b_exceptions.len() + b_suppressed.len() {
        return false;
    }
    type Merged<'a> =
        std::iter::Peekable<std::collections::btree_map::Iter<'a, WindowId, DomainException>>;
    fn next_merged<'a>(
        exceptions: &mut Merged<'a>,
        suppressed: &mut Merged<'a>,
    ) -> Option<(&'a WindowId, &'a DomainException)> {
        match (exceptions.peek(), suppressed.peek()) {
            (Some((id, _)), Some((sid, _))) if sid < id => suppressed.next(),
            (Some(_), _) => exceptions.next(),
            (None, _) => suppressed.next(),
        }
    }
    let mut a_exc = a_exceptions.iter().peekable();
    let mut a_sup = a_suppressed.iter().peekable();
    let mut b_exc = b_exceptions.iter().peekable();
    let mut b_sup = b_suppressed.iter().peekable();
    loop {
        match (
            next_merged(&mut a_exc, &mut a_sup),
            next_merged(&mut b_exc, &mut b_sup),
        ) {
            (None, None) => return true,
            (Some((aid, arec)), Some((bid, brec))) if aid == bid && arec == brec => {}
            _ => return false,
        }
    }
}

/// Remove a missing known tiled window (storing its pre-removal restore slot)
/// or missing exception from `domain`.
pub(super) fn remove_missing_known_window(
    domain: &mut DomainLayout,
    id: &WindowId,
    policy: &dyn LayoutPolicy,
) -> Result<(), LayoutFailure> {
    domain.suppressed_leaves.remove(id);
    if let Some(leaf) = domain.leaves.remove(id) {
        let current = domain.tree.clone();
        let stored = current.clone();
        domain.tree = remove_leaf_from_tree(policy, current, &leaf);
        if let Some(tree) = stored {
            domain
                .minimized_slots
                .insert(id.clone(), DomainRestoreSlot { leaf, tree });
        }
        Ok(())
    } else if domain.exceptions.remove(id).is_some() {
        Ok(())
    } else {
        Err(LayoutFailure::Semantics(RefusalKind::MalformedTopology))
    }
}

/// Demote a tiled window observed floating into a floating exception, keeping
/// any retained float geometry (`retained_geometry` overrides `domain` when
/// provided for global pair lookups).
pub(super) fn demote_tiled_to_floating(
    domain: &mut DomainLayout,
    id: &WindowId,
    retained_geometry: Option<&BTreeMap<WindowId, Rect>>,
    policy: &dyn LayoutPolicy,
) {
    domain.suppressed_leaves.remove(id);
    let leaf = domain.leaves.remove(id).expect("checked by caller");
    let current = domain.tree.clone();
    domain.tree = remove_leaf_from_tree(policy, current, &leaf);
    let geometry = retained_geometry
        .unwrap_or(&domain.retained_float_geometry)
        .get(id)
        .copied();
    domain
        .exceptions
        .insert(id.clone(), floating_exception(geometry));
}

/// Shared known-float-observed-tiled, sticky adoption, fixed_auto origin, and
/// brand-new floating/fullscreen/fixed classification. Returns `(to_tile, flags_adopted)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn classify_observed_windows(
    domains: &mut ClassificationDomains<'_>,
    observed_by_id: &BTreeMap<&WindowId, &ObservedWindow>,
    originally_known: &BTreeSet<WindowId>,
    original_exceptions: &BTreeSet<WindowId>,
    original_override: &BTreeSet<WindowId>,
    automatic_fixed: &mut BTreeSet<WindowId>,
    fixed_tile_override: &mut BTreeSet<WindowId>,
    capacity_floats: &mut BTreeSet<WindowId>,
    fixed_pinned: &BTreeSet<WindowId>,
    fixed_admission: bool,
    fixed_predicate: FixedSizePredicate,
) -> (Vec<WindowId>, usize) {
    let mut flags_adopted = 0usize;

    // Known floating observed tiled: automatic/fullscreen holds and
    // sticky/suppress origin rules. Hint changes never reclassify.
    let mut to_tile: Vec<WindowId> = Vec::new();
    for id in original_exceptions {
        if observed_by_id
            .get(id)
            .is_some_and(|entry| !entry.floating && (!fixed_admission || !entry.fullscreen))
            && domains.contains_exception(id)
        {
            to_tile.push(id.clone());
        }
    }
    for id in &to_tile {
        let entry = observed_by_id.get(id).expect("to_tile observed");
        let suppressed = entry.fixed_suppress;
        let overridden = original_override.contains(id);
        let was_automatic = automatic_fixed.contains(id);
        let fixed_now = is_fixed_size_with(entry.hints, fixed_predicate);
        if fixed_admission && was_automatic && !suppressed && !overridden {
            // Kept as an automatic fixed float: any born hold and any
            // stale capacity provenance are spent.
            domains.clear_born_fullscreen_hold(id);
            capacity_floats.remove(id);
            flags_adopted += 1;
            continue;
        }
        if fixed_admission
            && !was_automatic
            && !suppressed
            && !overridden
            && !entry.sticky
            && fixed_now
        {
            automatic_fixed.insert(id.clone());
            // Kept as an automatic fixed float: any born hold is spent, so
            // a later non-floating fullscreen observation mismatches like
            // any genuine float instead of riding the hold tolerance. Any
            // stale capacity provenance is spent with it.
            domains.clear_born_fullscreen_hold(id);
            capacity_floats.remove(id);
            flags_adopted += 1;
            continue;
        }
        domains.remove_exception(id);
        automatic_fixed.remove(id);
        // A retained-fixed pin retry is provenance only, never an
        // explicit user tile preference: retile without the marker so a
        // later rule (or rule removal) still re-evaluates the lane.
        if fixed_admission && suppressed && !fixed_pinned.contains(id) {
            fixed_tile_override.insert(id.clone());
        }
        flags_adopted += 1;
    }

    // Sticky observations adopt automatics as intentional. A hold
    // observed truthfully floating is an ordinary float from here:
    // spend the born provenance so only the placeholder-truthful shape
    // binds it afterwards.
    for (id, entry) in observed_by_id {
        if entry.sticky && automatic_fixed.contains(*id) {
            automatic_fixed.remove(*id);
        }
        if entry.floating {
            domains.clear_born_fullscreen_hold(id);
        }
    }

    // Adapter-asserted origin on a known floating exception adopts the
    // marker unless a tile win competes. A fullscreen overlay never adopts:
    // its `fixed_auto` only mirrors birth hints, not a float origin, so the
    // latch would outlive the overlay and a later hintless exit could never
    // leave the exception lane.
    for (id, entry) in observed_by_id {
        if !entry.floating
            || !entry.fixed_auto
            || entry.fullscreen
            || entry.fixed_suppress
            || entry.sticky
        {
            continue;
        }
        if !domains.contains_exception(id) {
            continue;
        }
        if automatic_fixed.contains(*id) {
            capacity_floats.remove(*id);
            continue;
        }
        if original_override.contains(*id) || fixed_tile_override.contains(*id) {
            continue;
        }
        if !fixed_admission {
            continue;
        }
        automatic_fixed.insert((*id).clone());
        // Adoption into the automatic lane spends any capacity provenance.
        capacity_floats.remove(*id);
        flags_adopted += 1;
    }

    // Brand-new floating windows become exceptions directly.
    for (id, entry) in observed_by_id {
        if entry.floating && !originally_known.contains(*id) {
            domains.insert_exception(entry, floating_exception(None));
            if fixed_admission
                && entry.fixed_auto
                && !entry.fullscreen
                && !entry.sticky
                && !entry.fixed_suppress
                && !original_override.contains(*id)
            {
                automatic_fixed.insert((*id).clone());
            }
            flags_adopted += 1;
        }
    }

    // Brand-new fullscreen holds slotless without a marker; born maximized
    // floats under its overlay with no reserved tile.
    for (id, entry) in observed_by_id {
        if !fixed_admission || entry.sticky {
            continue;
        }
        if originally_known.contains(*id) || domains.contains_exception(id) {
            continue;
        }
        if !entry.fullscreen || entry.floating {
            continue;
        }
        domains.insert_exception(entry, born_fullscreen_exception());
        flags_adopted += 1;
    }

    // Brand-new fixed windows float with an automatic marker.
    for (id, entry) in observed_by_id {
        if originally_known.contains(*id) || domains.contains_exception(id) {
            continue;
        }
        if fixed_admission
            && !entry.floating
            && !entry.fullscreen
            && !entry.sticky
            && !entry.fixed_suppress
            && !fixed_tile_override.contains(*id)
            && is_fixed_size_with(entry.hints, fixed_predicate)
        {
            domains.insert_exception(entry, floating_exception(None));
            automatic_fixed.insert((*id).clone());
            flags_adopted += 1;
        }
    }

    (to_tile, flags_adopted)
}

/// Attempt exact-tree or best-effort rejoin of a consumed minimize restore
/// slot into `domain`.
pub(super) fn restore_slot_into_domain(
    domain: &mut DomainLayout,
    id: &WindowId,
    slot: &DomainRestoreSlot,
    policy: &dyn LayoutPolicy,
    group_alloc: &GroupAllocator,
    existing_ids: &mut BTreeSet<NodeId>,
) -> bool {
    if existing_ids.contains(&slot.leaf) {
        return false;
    }
    let current = domain.tree.clone();
    let expected = remove_leaf_from_tree(policy, Some(slot.tree.clone()), &slot.leaf);
    let rejoined = if current == expected {
        Some(slot.tree.clone())
    } else {
        best_effort_rejoin(group_alloc, slot, &current, &domain.leaves, existing_ids)
    };
    let Some(tree) = rejoined else {
        return false;
    };
    domain.tree = Some(tree);
    domain.leaves.insert(id.clone(), slot.leaf.clone());
    existing_ids.insert(slot.leaf.clone());
    true
}

/// Newest resolving leaf from a candidate's MRU base.
pub(super) fn candidate_focus_stack_fallback(
    candidate: &DomainLayout,
    base: &[NodeId],
) -> Option<NodeId> {
    base.iter()
        .rev()
        .find_map(|leaf| domain_focus_resolves(candidate, leaf).then(|| leaf.clone()))
}

/// Cursor-first fresh-admission anchor fallback. `original_remembered` reads
/// the original domain's resolving `last_active` (with pair-remapped IDs when
/// applicable), while the MRU fallback reads `candidate`.
pub(super) fn fresh_admit_anchor(
    config: LayoutConfig,
    current: Option<&Node>,
    original_remembered: Option<NodeId>,
    candidate: &DomainLayout,
    hypr: bool,
) -> Option<NodeId> {
    let projected: Vec<(NodeId, Rect)> = current
        .and_then(|tree| crate::geometry::project(tree, candidate.bounds, candidate.gap).ok())
        .map(|leaves| {
            leaves
                .into_iter()
                .map(|entry| (entry.leaf, entry.rect))
                .collect()
        })
        .unwrap_or_default();
    if hypr
        && let Some(cursor) = config.fresh_cursor
        && let Some(closest) = crate::cursor_targeting::cursor_closest_leaf(&projected, cursor)
    {
        return Some(closest);
    }
    if let Some(leaf) = original_remembered
        .or_else(|| candidate_focus_stack_fallback(candidate, &candidate.focus_stack))
    {
        return Some(leaf);
    }
    if hypr {
        return projected.into_iter().next().map(|(leaf, _)| leaf);
    }
    None
}

/// Admit one fresh normal window leg into `domain`, updating tree/leaves or
/// falling back to a capacity float. Returns `Ok(Some(leaf_id))` when tiled,
/// `Ok(None)` when capacity-floated.
#[allow(clippy::too_many_arguments)]
pub(super) fn admit_observed_window_leg(
    domain: &mut DomainLayout,
    entry: &ObservedWindow,
    eligible: Option<NodeId>,
    policy: &dyn LayoutPolicy,
    group_alloc: &GroupAllocator,
    config: LayoutConfig,
    existing_ids: &mut BTreeSet<NodeId>,
    hints_all: &BTreeMap<WindowId, WindowSizeHints>,
    retained_geometry: Option<&BTreeMap<WindowId, Rect>>,
    automatic_fixed: &mut BTreeSet<WindowId>,
    fixed_tile_override: &mut BTreeSet<WindowId>,
    fixed_pinned: &BTreeSet<WindowId>,
    capacity_floats: &mut BTreeSet<WindowId>,
    admission_order: &mut BTreeMap<WindowId, u64>,
    admission_counter: &mut u64,
) -> Result<Option<NodeId>, LayoutFailure> {
    let id = &entry.window;
    let current = domain.tree.clone();
    let placement = admission_placement_for(
        current.as_ref(),
        domain.bounds,
        domain.gap,
        eligible.as_ref(),
    );
    let orientation = policy.admission_axis_for_rect(&placement);
    let leaf_links: BTreeMap<NodeId, WindowId> = domain
        .leaves
        .iter()
        .map(|(window, leaf)| (leaf.clone(), window.clone()))
        .collect();
    let Some(leg) = plan_admission_leg(
        policy,
        group_alloc,
        current,
        domain.bounds,
        domain.gap,
        eligible,
        orientation,
        id,
        existing_ids,
        hints_all,
        &leaf_links,
    ) else {
        return Err(LayoutFailure::Semantics(RefusalKind::MalformedTopology));
    };
    let leaf_id = leg.leaf_id;
    let ordinary = leg.ordinary_tree;
    // Exhaustion fail-closed: empty domains never mint.
    if ordinary.is_none() && leg.selected.is_err() {
        return Err(LayoutFailure::Semantics(RefusalKind::MalformedTopology));
    }
    let admitted_tree = match leg.selected {
        Ok(target) => Some(target.tree),
        Err(()) => None,
    };
    if let Some(next) = admitted_tree {
        domain.tree = Some(next);
        domain.leaves.insert(id.clone(), leaf_id.clone());
        // First-successful-tiled sequence only; same-lifetime first number
        // kept, restores and floats take no number.
        if !admission_order.contains_key(id) {
            admission_order.insert(id.clone(), *admission_counter);
            *admission_counter = admission_counter.saturating_add(1);
        }
        if config.fixed_size_admission && entry.fixed_suppress {
            automatic_fixed.remove(id);
            if !fixed_pinned.contains(id) {
                fixed_tile_override.insert(id.clone());
            }
        }
        capacity_floats.remove(id);
        Ok(Some(leaf_id))
    } else {
        let geometry = retained_geometry
            .unwrap_or(&domain.retained_float_geometry)
            .get(id)
            .copied();
        domain
            .exceptions
            .insert(id.clone(), floating_exception(geometry));
        capacity_floats.insert(id.clone());
        // Suppression can come from a hydrated override without current
        // fixed hints. Keep that tile intent even when capacity forces a float.
        // Pinned retries stay provenance-only and take no marker.
        if entry.fixed_suppress && !fixed_pinned.contains(id) && !fixed_tile_override.contains(id) {
            automatic_fixed.remove(id);
            fixed_tile_override.insert(id.clone());
        }
        Ok(None)
    }
}

/// Collect tiled windows carrying protected overlay flags for D7 repair.
pub(super) fn collect_protected_tiled(
    observed_by_id: &BTreeMap<&WindowId, &ObservedWindow>,
    domain: &DomainLayout,
) -> BTreeSet<WindowId> {
    let mut protected = BTreeSet::new();
    for (id, entry) in observed_by_id {
        if (entry.fullscreen || entry.maximized || entry.sticky) && domain.leaves.contains_key(*id)
        {
            protected.insert((*id).clone());
        }
    }
    protected
}

/// Append newly seeded/restored leaves to an MRU stack base without
/// reordering existing entries.
pub(super) fn append_seeded_order(stack_base: &mut Vec<NodeId>, seeded_order: &[NodeId]) {
    for leaf in seeded_order {
        if !stack_base.contains(leaf) {
            stack_base.push(leaf.clone());
        }
    }
}

/// Prune automatic/override markers, capacity provenance, and admission order
/// against final presence, restore slots, and the hidden set.
pub(super) fn retain_convergence_provenance(
    automatic_fixed: &mut BTreeSet<WindowId>,
    fixed_tile_override: &mut BTreeSet<WindowId>,
    capacity_floats: &mut BTreeSet<WindowId>,
    admission_order: &mut BTreeMap<WindowId, u64>,
    hidden: &BTreeSet<WindowId>,
    is_present: impl Fn(&WindowId) -> bool,
    has_slot: impl Fn(&WindowId) -> bool,
) {
    automatic_fixed.retain(|id| is_present(id) || hidden.contains(id));
    fixed_tile_override.retain(|id| is_present(id) || hidden.contains(id));
    capacity_floats.retain(|id| is_present(id));
    admission_order.retain(|id, _| is_present(id) || has_slot(id));
}
