//! Hints-aware geometry projection over retained layout storage.
//!
//! A temporary borrowed leaf-to-window index is built once per call from the
//! retained window-to-leaf bindings; geometry and hinted projection run
//! through `geometry::project` and `size_hints::project_with_hints` unchanged.
//! Three distinct gates share one projector implementation:
//!
//! - advisory: hinted geometry in child order (`project_domain`);
//! - affected-domain geometry: hinted geometry plus a nonempty check
//!   (`project_domain_geometry`, the gate orientation uses);
//! - admission/repair fit: complete binding plus plain and hinted projection
//!   (`project_domain_fit`), kept separate and never used for orientation.

use std::collections::{BTreeMap, BTreeSet};

use crate::active_group::{ActiveGroup, describe_active_group_with_hints};
use crate::directional::{Node, NodeId, WindowId};
use crate::geometry::Rect;
use crate::seed::EngineWindow;
use crate::session::{DesiredGeometry, DomainKey};
use crate::size_hints::WindowSizeHints;
use crate::world_presentation::GroupHideReason;

use super::state::{DomainLayout, WorldLayout};
use super::topology::collect_leaves;

/// Typed advisory projection failure. An unknown domain or a domain with no
/// tree projects to an empty vector, while an unprojectable tree, unbound
/// projected leaf or non-positive rectangle fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectionFailure {
    Unprojectable,
    UnboundLeaf,
    NonPositiveRect,
}

type LeafWindowIndex<'a> = BTreeMap<&'a NodeId, &'a WindowId>;

fn leaf_window_index(leaves: &BTreeMap<WindowId, NodeId>) -> LeafWindowIndex<'_> {
    leaves.iter().map(|(window, leaf)| (leaf, window)).collect()
}

fn project_with_index(
    key: &DomainKey,
    tree: &Node,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
    leaf_to_window: &LeafWindowIndex<'_>,
) -> Result<Vec<DesiredGeometry>, ProjectionFailure> {
    let resolve = |leaf: &NodeId| {
        leaf_to_window
            .get(leaf)
            .and_then(|window| hints.get(*window))
            .copied()
            .unwrap_or_else(WindowSizeHints::none)
    };
    let hinted = crate::size_hints::project_with_hints(tree, bounds, gap, &resolve)
        .map_err(|_| ProjectionFailure::Unprojectable)?;
    let over: BTreeSet<&NodeId> = hinted.overconstrained.iter().collect();
    let mut out = Vec::with_capacity(hinted.leaves.len());
    for leaf in hinted.leaves {
        let Some(window) = leaf_to_window.get(&leaf.leaf) else {
            return Err(ProjectionFailure::UnboundLeaf);
        };
        if leaf.rect.w <= 0 || leaf.rect.h <= 0 {
            return Err(ProjectionFailure::NonPositiveRect);
        }
        out.push(DesiredGeometry {
            window: (*window).clone(),
            leaf: leaf.leaf.clone(),
            output: key.output.clone(),
            workspace: key.workspace.clone(),
            rect: leaf.rect,
            overconstrained: over.contains(&leaf.leaf),
            client_clamped: false,
        });
    }
    Ok(out)
}

fn project_borrowed(
    key: &DomainKey,
    tree: &Node,
    leaves: &BTreeMap<WindowId, NodeId>,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
) -> Result<Vec<DesiredGeometry>, ProjectionFailure> {
    let index = leaf_window_index(leaves);
    project_with_index(key, tree, bounds, gap, hints, &index)
}

/// Affected-domain geometry gate: hinted projection plus a nonempty check for
/// a non-empty tree. Complete leaf binding and topology are the caller's
/// validation duty; minimum overconstraint is reported per window and never
/// disqualifies. Child order preserved.
pub(super) fn project_borrowed_geometry(
    key: &DomainKey,
    tree: &Node,
    leaves: &BTreeMap<WindowId, NodeId>,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
) -> Option<Vec<DesiredGeometry>> {
    let geometry = project_borrowed(key, tree, leaves, bounds, gap, hints).ok()?;
    if geometry.is_empty() && !collect_leaves(tree).is_empty() {
        return None;
    }
    Some(geometry)
}

/// Admission/repair fit proof: complete, non-duplicated leaf binding plus
/// plain geometric fit and successful hinted projection. Kept separate from
/// the affected-domain geometry gate; minimum overconstraint never
/// disqualifies here either.
#[must_use]
pub(super) fn project_borrowed_fit(
    key: &DomainKey,
    tree: &Node,
    leaves: &BTreeMap<WindowId, NodeId>,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
) -> bool {
    let index = leaf_window_index(leaves);
    if index.len() != collect_leaves(tree).len() {
        return false;
    }
    if crate::geometry::project(tree, bounds, gap).is_err() {
        return false;
    }
    project_with_index(key, tree, bounds, gap, hints, &index).is_ok()
}

/// Sort order for projected geometry rows.
#[derive(Clone, Copy)]
enum GeometryOrder {
    /// Internal layout order: `(output, workspace, leaf)`.
    Leaf,
    /// Projected tiled reply `windows` order: `(output, workspace, window)`.
    Window,
}

/// Order affected-domain geometry by `(output, workspace, leaf)`, matching
/// the affected projector so single-domain orientation stays byte-identical.
pub(super) fn sort_geometry(geometry: &mut [DesiredGeometry]) {
    geometry.sort_by(|a, b| {
        a.output
            .0
            .cmp(&b.output.0)
            .then(a.workspace.0.cmp(&b.workspace.0))
            .then(a.leaf.0.cmp(&b.leaf.0))
    });
}

/// Order projected tiled geometry by `(output, workspace, window)` using
/// bytewise `String` `Ord`.
fn sort_geometry_by_window(geometry: &mut [DesiredGeometry]) {
    geometry.sort_by(|a, b| {
        a.output
            .0
            .cmp(&b.output.0)
            .then(a.workspace.0.cmp(&b.workspace.0))
            .then(a.window.0.cmp(&b.window.0))
    });
}

/// Hinted projection of one retained candidate domain at caller-supplied
/// bounds/gap, reusing the advisory `project_borrowed` implementation for all
/// hint/positive/unbound/overconstraint geometry. Observed client-clamp flags
/// are layered on (shared by gap updates and reconcile), then the geometry is
/// ordered by `order` and gated on complete window-binding coverage. No
/// `Session` is read and no world is cloned. `None` means no tree, a failed
/// borrowed projection, or incomplete coverage.
fn project_retained_candidate_with_order(
    key: &DomainKey,
    domain: &DomainLayout,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
    observed: &[EngineWindow],
    order: GeometryOrder,
) -> Option<Vec<DesiredGeometry>> {
    let tree = domain.tree.as_ref()?;
    let mut geometry = project_borrowed(key, tree, &domain.leaves, bounds, gap, hints).ok()?;
    let mut observed_rects: BTreeMap<&str, &Rect> = BTreeMap::new();
    for entry in observed {
        if entry.floating || entry.fit_excluded {
            continue;
        }
        observed_rects.insert(entry.window.0.as_str(), &entry.rect);
    }
    for entry in &mut geometry {
        let client_clamped = !entry.overconstrained
            && observed_rects
                .get(entry.window.0.as_str())
                .is_some_and(|rect| {
                    **rect != entry.rect
                        && crate::size_hints::assess_window_clamp(
                            rect,
                            &entry.rect,
                            &hints
                                .get(&entry.window)
                                .copied()
                                .unwrap_or_else(WindowSizeHints::none),
                        )
                        .accepted
                });
        entry.client_clamped = client_clamped;
    }
    match order {
        GeometryOrder::Leaf => sort_geometry(&mut geometry),
        GeometryOrder::Window => sort_geometry_by_window(&mut geometry),
    }
    if geometry.len() != domain.leaves.len() {
        return None;
    }
    Some(geometry)
}

/// Hinted projection of one retained candidate domain ordered by
/// `(output, workspace, leaf)`.
pub(super) fn project_retained_candidate(
    key: &DomainKey,
    domain: &DomainLayout,
    bounds: Rect,
    gap: i32,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
    observed: &[EngineWindow],
) -> Option<Vec<DesiredGeometry>> {
    project_retained_candidate_with_order(
        key,
        domain,
        bounds,
        gap,
        hints,
        observed,
        GeometryOrder::Leaf,
    )
}

impl WorldLayout {
    /// Affected-domain geometry gate: hinted projection plus a nonempty check
    /// for a non-empty tree, in source child order. `None` means the domain is
    /// unknown, has no tree, or fails the hinted/nonempty gate. Complete
    /// binding and topology are validated separately by the caller.
    #[cfg(test)]
    pub(crate) fn project_domain_geometry(
        &self,
        key: &DomainKey,
        hints: &BTreeMap<WindowId, WindowSizeHints>,
    ) -> Option<Vec<DesiredGeometry>> {
        let domain = self.domain(key)?;
        let tree = domain.tree.as_ref()?;
        project_borrowed_geometry(key, tree, &domain.leaves, domain.bounds, domain.gap, hints)
    }

    /// Reconcile-projection geometry for one retained domain at already-inset
    /// bounds/gap: hinted geometry with client-clamp assessment, ordered by
    /// `(output, workspace, window)` and gated on complete window-binding coverage.
    /// `None` means no domain/tree, a failed projection, or incomplete coverage.
    pub(crate) fn project_retained_tiled_geometry(
        &self,
        key: &DomainKey,
        bounds: Rect,
        gap: i32,
        mut hints: BTreeMap<WindowId, WindowSizeHints>,
        observed: &[EngineWindow],
    ) -> Option<Vec<DesiredGeometry>> {
        let domain = self.domain(key)?;
        self.merge_hidden_tiled_hints_for(&mut hints, domain.leaves.keys());
        project_retained_candidate_with_order(
            key,
            domain,
            bounds,
            gap,
            &hints,
            observed,
            GeometryOrder::Window,
        )
    }

    /// Per-domain accepted layout revision (zero for an unknown domain).
    #[must_use]
    pub(crate) fn accepted_revision(&self, key: &DomainKey) -> u64 {
        self.domain(key)
            .map_or(0, |domain| domain.accepted_revision)
    }

    /// Describe the active focused group for `key` when `foreground` matches the
    /// retained focused leaf binding, using caller-supplied size hints.
    /// Single-visible-window-per-leaf reverse binding stays localized here.
    pub(crate) fn describe_active_group(
        &self,
        key: &DomainKey,
        foreground: &WindowId,
        hints_for_domain: impl FnOnce() -> BTreeMap<WindowId, WindowSizeHints>,
    ) -> Result<(NodeId, ActiveGroup), GroupHideReason> {
        let Some(domain) = self.domain(key) else {
            return Err(GroupHideReason::NoGroup);
        };
        let Some(focus_leaf) = domain.focused_leaf.as_ref() else {
            return Err(GroupHideReason::FocusChanged);
        };
        let Some(tree) = domain.tree.as_ref() else {
            return Err(GroupHideReason::NoGroup);
        };
        let leaf_to_window: BTreeMap<NodeId, WindowId> = domain
            .leaves
            .iter()
            .map(|(window, leaf)| (leaf.clone(), window.clone()))
            .collect();
        match leaf_to_window.get(focus_leaf) {
            Some(window) if window == foreground => {}
            _ => return Err(GroupHideReason::FocusChanged),
        }
        let mut hints = hints_for_domain();
        self.merge_hidden_tiled_hints_for(&mut hints, domain.leaves.keys());
        let resolve = |leaf: &NodeId| {
            leaf_to_window
                .get(leaf)
                .and_then(|window| hints.get(window))
                .copied()
                .unwrap_or_else(WindowSizeHints::none)
        };
        let Some(group) = describe_active_group_with_hints(
            tree,
            domain.bounds,
            domain.gap,
            focus_leaf,
            &leaf_to_window,
            &resolve,
        ) else {
            return Err(GroupHideReason::RootLeaf);
        };
        Ok((focus_leaf.clone(), group))
    }
}
