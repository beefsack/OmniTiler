use std::collections::BTreeMap;

use crate::directional::{Direction, Node, NodeId, OutputId, WindowId};
use crate::geometry::Rect;
use crate::session::{DomainKey, ExceptionFlags};

use super::projection::project_borrowed_geometry;
use super::state::WorldLayout;
use super::topology::collect_leaves;

impl WorldLayout {
    /// Retained fixed-size admission predicate, read directly for tests.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn fixed_size_predicate(&self) -> crate::size_hints::FixedSizePredicate {
        self.config.fixed_size_predicate
    }

    /// Whether a domain slot is retained.
    #[must_use]
    pub(crate) fn contains_domain(&self, key: &DomainKey) -> bool {
        self.domains.contains_key(key)
    }

    /// Whether a window has a retained tiled leaf in this domain.
    #[must_use]
    pub(crate) fn is_tiled_window(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.leaves.contains_key(window))
    }

    /// Whether a window is a retained exception in this domain.
    #[must_use]
    pub(crate) fn is_exception(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.exceptions.contains_key(window))
    }

    /// Whether a window has a retained suppressed non-sticky exception
    /// in this domain, including a born-fullscreen hold.
    #[must_use]
    pub(crate) fn has_suppressed_exception(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.suppressed_exceptions.contains_key(window))
    }

    /// Whether `window` has a parkable exception (any non-sticky
    /// exception) in `key`: the only record eligible to move to the
    /// suppressed map.
    #[must_use]
    pub(crate) fn has_parkable_exception(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key).is_some_and(|domain| {
            domain
                .exceptions
                .get(window)
                .is_some_and(super::convergence_phases::is_parkable_exception)
        })
    }

    /// Whether `window` is a suppressed (project-owned hidden) tiled leaf
    /// in this domain: retained in the tree, non-visible for publication
    /// and visible-only queries.
    #[must_use]
    pub(crate) fn has_suppressed_leaf(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.suppressed_leaves.contains(window))
    }

    /// Suppressed tiled leaves retained in one domain, in window-id order.
    pub(crate) fn suppressed_leaf_windows(
        &self,
        key: &DomainKey,
    ) -> impl Iterator<Item = &WindowId> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.suppressed_leaves.iter())
    }

    /// Whether a window has a retained minimize restore slot in this domain.
    #[must_use]
    pub(crate) fn has_minimized_slot(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.minimized_slots.contains_key(window))
    }

    /// Whether any retained domain links, excepts or restore-slots a window.
    #[must_use]
    pub(crate) fn knows_window_any(&self, window: &WindowId) -> bool {
        self.domains.values().any(|domain| {
            domain.leaves.contains_key(window)
                || domain.exceptions.contains_key(window)
                || domain.suppressed_exceptions.contains_key(window)
                || domain.minimized_slots.contains_key(window)
        })
    }

    /// Whether any retained domain links a window as a tiled leaf or exception.
    #[must_use]
    pub(crate) fn is_tiled_or_exception_any(&self, window: &WindowId) -> bool {
        self.domains.values().any(|domain| {
            domain.leaves.contains_key(window) || domain.exceptions.contains_key(window)
        })
    }

    /// Whether any retained domain links a window as a tiled leaf.
    #[must_use]
    pub(crate) fn is_tiled_window_any(&self, window: &WindowId) -> bool {
        self.domains
            .values()
            .any(|domain| domain.leaves.contains_key(window))
    }

    /// Durable retained intentional-float geometry for `window` from any
    /// retained domain: a re-float restores this placement instead of
    /// adopting the window's current tiled frame.
    #[must_use]
    pub(crate) fn retained_float_geometry_any(&self, window: &WindowId) -> Option<Rect> {
        self.domains
            .values()
            .find_map(|domain| domain.retained_float_geometry.get(window).copied())
    }

    /// Whether any retained domain excepts a window.
    #[must_use]
    pub(crate) fn is_exception_window_any(&self, window: &WindowId) -> bool {
        self.domains
            .values()
            .any(|domain| domain.exceptions.contains_key(window))
    }

    /// Tiled window identities retained in one domain, in window-id order.
    pub(crate) fn tiled_windows(&self, key: &DomainKey) -> impl Iterator<Item = &WindowId> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.leaves.keys())
    }

    /// Exception window identities retained in one domain, in window-id order.
    pub(crate) fn exception_windows(&self, key: &DomainKey) -> impl Iterator<Item = &WindowId> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.exceptions.keys())
    }

    /// Retained exception flags for one window, if it is an exception here.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn exception_flags(
        &self,
        key: &DomainKey,
        window: &WindowId,
    ) -> Option<ExceptionFlags> {
        self.domain(key)
            .and_then(|domain| domain.exceptions.get(window))
            .map(|exception| exception.flags)
    }

    /// Exception identities with flags for one domain, in window-id order.
    #[cfg(test)]
    pub(crate) fn exception_windows_with_flags(
        &self,
        key: &DomainKey,
    ) -> impl Iterator<Item = (WindowId, ExceptionFlags)> {
        self.domain(key).into_iter().flat_map(|domain| {
            domain
                .exceptions
                .iter()
                .map(|(window, exception)| (window.clone(), exception.flags))
        })
    }

    /// Suppressed non-sticky exceptions retained in one domain, including
    /// born-fullscreen holds, in window-id order.
    pub(crate) fn suppressed_exception_windows(
        &self,
        key: &DomainKey,
    ) -> impl Iterator<Item = &WindowId> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.suppressed_exceptions.keys())
    }

    /// Minimize restore-slot identities retained in one domain.
    pub(crate) fn minimized_windows(&self, key: &DomainKey) -> impl Iterator<Item = &WindowId> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.minimized_slots.keys())
    }

    /// Whether one domain retains any intentional-float geometry.
    #[must_use]
    pub(crate) fn has_retained_float_geometry(&self, key: &DomainKey) -> bool {
        self.domain(key)
            .is_some_and(|domain| !domain.retained_float_geometry.is_empty())
    }

    /// Retained tiled counts for one domain.
    #[must_use]
    pub(crate) fn tiled_count(&self, key: &DomainKey) -> usize {
        self.domain(key).map_or(0, |domain| domain.leaves.len())
    }

    /// Retained exception count for one domain.
    #[must_use]
    pub(crate) fn exception_count(&self, key: &DomainKey) -> usize {
        self.domain(key).map_or(0, |domain| domain.exceptions.len())
    }

    /// Minimized-slot windows in view-return MRU order: the slot
    /// holding the remembered leaf first, then slots named by the
    /// focus stack and focus history newest-first, then every
    /// remaining slot in window-id order. A suppression-hidden
    /// domain holds its leaves only as slots, so this is the slot
    /// analogue of [`Self::view_return_candidates`].
    #[must_use]
    pub(crate) fn view_return_slot_candidates(&self, key: &DomainKey) -> Vec<WindowId> {
        let Some(domain) = self.domain(key) else {
            return Vec::new();
        };
        let window_for_leaf = |leaf: &NodeId| {
            domain
                .minimized_slots
                .iter()
                .find(|(_, slot)| &slot.leaf == leaf)
                .map(|(window, _)| window.clone())
        };
        let mut out: Vec<WindowId> = Vec::new();
        let mut push_leaf = |leaf: &NodeId| {
            if let Some(window) = window_for_leaf(leaf)
                && !out.contains(&window)
            {
                out.push(window);
            }
        };
        if let Some(leaf) = &domain.last_active {
            push_leaf(leaf);
        }
        for leaf in domain.focus_stack.iter().rev() {
            push_leaf(leaf);
        }
        for leaf in domain.focus_history.iter().rev() {
            push_leaf(leaf);
        }
        for window in domain.minimized_slots.keys() {
            if !out.contains(window) {
                out.push(window.clone());
            }
        }
        out
    }

    /// Retained minimize-slot count for one domain.
    #[must_use]
    pub(crate) fn minimized_count(&self, key: &DomainKey) -> usize {
        self.domain(key)
            .map_or(0, |domain| domain.minimized_slots.len())
    }

    /// Upper bound of retained layout rows: every domain's tiled links plus
    /// exceptions plus minimize slots. A union lifetime counted twice still
    /// fits the conservative sum.
    #[must_use]
    pub(crate) fn retained_bound_count(&self) -> usize {
        self.domains.values().fold(0usize, |total, domain| {
            total
                .saturating_add(domain.leaves.len())
                .saturating_add(domain.exceptions.len())
                .saturating_add(domain.suppressed_exceptions.len())
                .saturating_add(domain.minimized_slots.len())
        })
    }

    /// All retained tiled windows, in domain/window-id order.
    pub(crate) fn all_tiled_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.domains
            .values()
            .flat_map(|domain| domain.leaves.keys().cloned())
    }

    /// All retained exception windows with their flags.
    pub(crate) fn all_exception_windows_with_flags(
        &self,
    ) -> impl Iterator<Item = (WindowId, ExceptionFlags)> + '_ {
        self.domains.values().flat_map(|domain| {
            domain
                .exceptions
                .iter()
                .map(|(window, exception)| (window.clone(), exception.flags))
        })
    }

    /// All retained exception windows.
    pub(crate) fn all_exception_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.domains
            .values()
            .flat_map(|domain| domain.exceptions.keys().cloned())
    }

    /// All retained suppressed non-sticky exceptions, including born-fullscreen holds.
    pub(crate) fn all_suppressed_exception_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.domains
            .values()
            .flat_map(|domain| domain.suppressed_exceptions.keys().cloned())
    }

    /// All retained minimize-slot windows.
    pub(crate) fn all_minimized_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.domains
            .values()
            .flat_map(|domain| domain.minimized_slots.keys().cloned())
    }

    /// First tiled window bound to a leaf in a domain, in window-id order.
    /// Used by stay-source focus; duplicate leaf bindings are malformed but
    /// resolve deterministically here.
    #[must_use]
    pub(crate) fn window_for_leaf(&self, key: &DomainKey, leaf: &NodeId) -> Option<WindowId> {
        self.domain(key)?
            .leaves
            .iter()
            .find_map(|(window, bound)| (bound == leaf).then(|| window.clone()))
    }

    /// Whether `group` names a live group node in the retained tree for `key`.
    /// Leaves share the id namespace but never match: only `Node::Group` arms match.
    #[must_use]
    pub(crate) fn has_group(&self, key: &DomainKey, group: &NodeId) -> bool {
        self.domain(key)
            .and_then(|domain| domain.tree.as_ref())
            .is_some_and(|tree| tree_has_group(tree, group))
    }

    /// Sorted tiled residents of a domain for focus fallback.
    #[must_use]
    pub(crate) fn resident_windows(&self, key: &DomainKey) -> Vec<WindowId> {
        self.tiled_windows(key).cloned().collect()
    }

    /// Whether any retained domain carries an explicit tile override.
    #[must_use]
    pub(crate) fn has_fixed_tile_override_any(&self, window: &WindowId) -> bool {
        self.domains
            .values()
            .any(|domain| domain.fixed_tile_override.contains(window))
    }

    /// Whether the lifetime carries a retained-tile fixed-hint pin (S3).
    /// Pin provenance only: never an explicit user tile preference.
    #[must_use]
    pub(crate) fn is_fixed_pinned_any(&self, window: &WindowId) -> bool {
        self.fixed_pins.contains(window)
    }

    /// Record or clear one lifetime's retained-tile fixed-hint pin (S3).
    pub(crate) fn set_fixed_pinned(&mut self, window: &WindowId, pinned: bool) {
        if pinned {
            self.fixed_pins.insert(window.clone());
        } else {
            self.fixed_pins.remove(window);
        }
    }

    /// Drop pins whose lifetime left the retained membership (S3).
    /// `live` borrows the caller's membership map: retention allocates
    /// nothing and clones no keys.
    pub(crate) fn retain_fixed_pinned(&mut self, live: impl Fn(&WindowId) -> bool) {
        self.fixed_pins.retain(|window| live(window));
    }

    /// Whether any retained domain carries an automatic fixed float.
    #[must_use]
    pub(crate) fn is_automatic_fixed_float_any(&self, window: &WindowId) -> bool {
        self.domains
            .values()
            .any(|domain| domain.automatic_fixed.contains(window))
    }

    /// Whether any retained domain carries capacity-float provenance.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_capacity_float_any(&self, window: &WindowId) -> bool {
        self.domains
            .values()
            .any(|domain| domain.capacity_floats.contains(window))
    }

    /// Whether `window` carries capacity-float provenance in `key` only.
    #[must_use]
    pub(crate) fn is_capacity_float(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.capacity_floats.contains(window))
    }

    /// Retained admission sequence for a window in one domain, if any.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn admission_sequence(&self, key: &DomainKey, window: &WindowId) -> Option<u64> {
        self.domain(key)
            .and_then(|domain| domain.admission_order.get(window))
            .copied()
    }

    /// Retained output home for a window from live tiled membership: the
    /// first retained domain (in key order) linking the window names its
    /// output. Port of `Engine::retained_home_any`; the key is the sole home
    /// of every tiled link. `None` means unhomed with no authority.
    #[must_use]
    pub(crate) fn retained_home_any(&self, window: &WindowId) -> Option<OutputId> {
        self.domains
            .iter()
            .find(|(_, domain)| domain.leaves.contains_key(window))
            .map(|(key, _)| key.output.clone())
    }

    /// Tiled window/leaf bindings in one domain, in window-id order. The
    /// inverse leaf-to-window map is derived by callers; no mutable view or
    /// map is exposed.
    #[cfg(test)]
    pub(crate) fn bindings(&self, key: &DomainKey) -> impl Iterator<Item = (&WindowId, &NodeId)> {
        self.domain(key)
            .into_iter()
            .flat_map(|domain| domain.leaves.iter())
    }

    /// Retained bounds and inner gap for one domain, if it exists.
    #[must_use]
    pub(crate) fn domain_geometry(&self, key: &DomainKey) -> Option<(Rect, i32)> {
        self.domain(key).map(|domain| (domain.bounds, domain.gap))
    }

    /// Retained outer gap for one domain, if it exists.
    #[must_use]
    pub(crate) fn domain_outer_gap(&self, key: &DomainKey) -> Option<i32> {
        self.domain(key).map(|domain| domain.outer_gap)
    }

    /// Whether `window` is marked as an automatic fixed-size float in `key`.
    #[must_use]
    pub(crate) fn is_automatic_fixed_float(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.automatic_fixed.contains(window))
    }

    /// Whether `window` carries an explicit fixed-tile override in `key`.
    #[must_use]
    pub(crate) fn has_fixed_tile_override(&self, key: &DomainKey, window: &WindowId) -> bool {
        self.domain(key)
            .is_some_and(|domain| domain.fixed_tile_override.contains(window))
    }

    /// Production commit for a restored explicit tile. Records the override
    /// in every domain currently linking the window tiled; unknown windows
    /// are ignored and existing marks are kept. Revision-neutral.
    pub(crate) fn commit_fixed_tile_override(&mut self, window: &WindowId) {
        for domain in self.domains.values_mut() {
            if domain.leaves.contains_key(window) {
                domain.fixed_tile_override.insert(window.clone());
            }
        }
    }

    /// Test-only slot installer mirroring [`Self::restore_slot_snapshot`]:
    /// places a restore slot directly so publish-guard tests can build
    /// multi-slot states no production path reaches after the source
    /// prune.
    #[cfg(test)]
    pub(crate) fn install_minimized_slot(
        &mut self,
        key: &DomainKey,
        window: &WindowId,
        slot: crate::session::MinimizedSlot,
    ) {
        if let Some(domain) = self.domains.get_mut(key) {
            domain.minimized_slots.insert(
                window.clone(),
                super::state::DomainRestoreSlot {
                    leaf: slot.leaf,
                    tree: slot.tree,
                },
            );
        }
    }

    /// Forget any minimize restore slot for `window` in `key`, returning
    /// whether a slot was removed. Revision-neutral.
    pub(crate) fn forget_minimized_slot(&mut self, key: &DomainKey, window: &WindowId) -> bool {
        self.domains
            .get_mut(key)
            .is_some_and(|domain| domain.minimized_slots.remove(window).is_some())
    }

    /// Durable retained intentional-float geometry that survives unfloat. A
    /// window keeps its last floating placement here while tiled, so the next
    /// float can select it instead of recomputing the centered fallback.
    #[must_use]
    pub(crate) fn retained_float_geometry(
        &self,
        key: &DomainKey,
        window: &WindowId,
    ) -> Option<Rect> {
        self.domain(key)
            .and_then(|domain| domain.retained_float_geometry.get(window))
            .copied()
    }

    /// Updates both the live exception geometry and the durable retained
    /// placement so clear/unfloat restore the user placement exactly. Only
    /// for floating non-sticky exceptions; refuses unknown windows,
    /// non-float exceptions, and malformed rects with no mutation.
    /// Revision-neutral.
    pub(crate) fn adopt_float_placement(
        &mut self,
        key: &DomainKey,
        window: &WindowId,
        rect: Rect,
    ) -> bool {
        if rect.w <= 0
            || rect.h <= 0
            || rect.x.checked_add(rect.w).is_none()
            || rect.y.checked_add(rect.h).is_none()
        {
            return false;
        }
        let Some(domain) = self.domains.get_mut(key) else {
            return false;
        };
        let Some(record) = domain.exceptions.get_mut(window) else {
            return false;
        };
        if !record.flags.floating
            || record.flags.sticky
            || record.flags.fullscreen
            || record.flags.maximized
        {
            return false;
        }
        record.floating_geometry = Some(rect);
        domain.retained_float_geometry.insert(window.clone(), rect);
        true
    }

    /// Adopt a positively observed native rehome's frame after destination
    /// convergence. Destination acceptance proves this exact mover left the
    /// source; retire its source records and stale admission provenance
    /// without a source sweep. The destination's freshly classified record
    /// is authoritative and is not overwritten. This does not infer
    /// departures for any other held source member.
    pub(crate) fn adopt_rehomed_float_placement(
        &mut self,
        source: &DomainKey,
        target: &DomainKey,
        window: &WindowId,
        rect: Rect,
    ) -> bool {
        if source == target || !self.adopt_float_placement(target, window, rect) {
            return false;
        }
        let Some(source_domain) = self.domains.get_mut(source) else {
            return true;
        };
        source_domain.exceptions.remove(window);
        source_domain.suppressed_exceptions.remove(window);
        source_domain.retained_float_geometry.remove(window);
        source_domain.automatic_fixed.remove(window);
        source_domain.fixed_tile_override.remove(window);
        source_domain.capacity_floats.remove(window);
        source_domain.admission_order.remove(window);
        true
    }

    /// Atomically move a floating non-sticky exception from `from` to `to`
    /// while adopting `rect` as its live and durable float placement.
    /// Revision-neutral. Returns `false` without mutating either domain when
    /// the rectangle, domains, or exception flags are invalid.
    pub(crate) fn move_exception_float_with_placement(
        &mut self,
        from: &DomainKey,
        to: &DomainKey,
        window: &WindowId,
        rect: Rect,
    ) -> bool {
        if from == to
            || rect.w <= 0
            || rect.h <= 0
            || rect.x.checked_add(rect.w).is_none()
            || rect.y.checked_add(rect.h).is_none()
        {
            return false;
        }
        let Some(source) = self.domains.get(from) else {
            return false;
        };
        let Some(target) = self.domains.get(to) else {
            return false;
        };
        let Some(record) = source.exceptions.get(window) else {
            return false;
        };
        if !record.flags.floating
            || record.flags.sticky
            || record.flags.fullscreen
            || record.flags.maximized
        {
            return false;
        }
        if target.contains_member(window) {
            return false;
        }

        let mut moved_record = {
            let source_mut = self.domains.get_mut(from).expect("checked source");
            let record = source_mut
                .exceptions
                .remove(window)
                .expect("checked exception");
            source_mut.retained_float_geometry.remove(window);
            let automatic_fixed = source_mut.automatic_fixed.remove(window);
            let fixed_tile_override = source_mut.fixed_tile_override.remove(window);
            let capacity_float = source_mut.capacity_floats.remove(window);
            let admission_order = source_mut.admission_order.remove(window);
            (
                record,
                automatic_fixed,
                fixed_tile_override,
                capacity_float,
                admission_order,
            )
        };
        moved_record.0.floating_geometry = Some(rect);

        let target_mut = self.domains.get_mut(to).expect("checked target");
        target_mut.exceptions.insert(window.clone(), moved_record.0);
        target_mut
            .retained_float_geometry
            .insert(window.clone(), rect);
        if moved_record.1 {
            target_mut.automatic_fixed.insert(window.clone());
        }
        if moved_record.2 {
            target_mut.fixed_tile_override.insert(window.clone());
        }
        if moved_record.3 {
            target_mut.capacity_floats.insert(window.clone());
        }
        if let Some(order) = moved_record.4 {
            target_mut.admission_order.insert(window.clone(), order);
        }
        true
    }

    /// Live floating geometry from a retained exception record only.
    /// Does not read the durable `retained_float_geometry` map, which can
    /// survive while tiled or differ from the live exception frame.
    #[must_use]
    pub(crate) fn exception_float_geometry(
        &self,
        key: &DomainKey,
        window: &WindowId,
    ) -> Option<Rect> {
        self.domain(key)
            .and_then(|domain| domain.exceptions.get(window))
            .and_then(|record| record.floating_geometry)
    }

    /// Select the cross-output entry-edge target leaf in `target` for a
    /// directional focus crossing in `direction` with source perpendicular
    /// span `source_perp`.
    #[must_use]
    pub(crate) fn select_cross_output_edge_target(
        &self,
        target: &DomainKey,
        direction: Direction,
        source_perp: (i32, i32),
    ) -> Option<NodeId> {
        let domain = self.domains.get(target)?;
        let tree = domain.tree.as_ref()?;
        let projected = project_borrowed_geometry(
            target,
            tree,
            &domain.leaves,
            domain.bounds,
            domain.gap,
            &BTreeMap::new(),
        )?;
        let rects: BTreeMap<&NodeId, Rect> = projected
            .iter()
            .map(|entry| (&entry.leaf, entry.rect))
            .collect();
        let mut rects_dfs: Vec<(NodeId, Rect)> = Vec::new();
        for leaf in collect_leaves(tree) {
            if !domain.leaves.values().any(|bound| bound == &leaf) {
                continue;
            }
            if let Some(rect) = rects.get(&leaf) {
                rects_dfs.push((leaf, *rect));
            }
        }
        let history = self.cross_output_history_newest_first(target);
        rank_cross_output_edge_candidates(&rects_dfs, direction, &history, source_perp)
    }
}

fn tree_has_group(tree: &Node, id: &NodeId) -> bool {
    match tree {
        Node::Leaf { .. } => false,
        Node::Group {
            id: gid, children, ..
        } => gid == id || children.iter().any(|child| tree_has_group(child, id)),
    }
}

/// Cross-output edge-candidate ranking for directional focus (REQ-OUT-02).
///
/// Filters `rects_dfs` (projected target domain leaves in layout DFS order)
/// to leaves touching the entry edge facing `direction` (minimum `x` for
/// `Right`, maximum `x + w` for `Left`, minimum `y` for `Down`, maximum
/// `y + h` for `Up`).
///
/// Ranking: the most-recently-focused candidate first
/// (`history_newest_first`, newest first; stale entries simply miss the
/// candidate set), else the largest perpendicular overlap with
/// `source_perp` (`(start, end)` along the perpendicular axis), else DFS
/// child order (stable: only a strictly larger overlap replaces, so ties
/// keep the first layout leaf). An empty candidate set returns `None`.
/// Coordinates need only a consistent frame: the entry extremes are
/// relative to the candidate set and overlap is span differences, so
/// globally-offset outputs rank correctly when `source_perp` shares the
/// canonical frame.
pub(crate) fn rank_cross_output_edge_candidates(
    rects_dfs: &[(NodeId, Rect)],
    direction: Direction,
    history_newest_first: &[NodeId],
    source_perp: (i32, i32),
) -> Option<NodeId> {
    if rects_dfs.is_empty() {
        return None;
    }
    let min_x = rects_dfs.iter().map(|(_, r)| r.x).min().expect("non-empty");
    let max_x = rects_dfs
        .iter()
        .map(|(_, r)| i64::from(r.x) + i64::from(r.w))
        .max()
        .expect("non-empty");
    let min_y = rects_dfs.iter().map(|(_, r)| r.y).min().expect("non-empty");
    let max_y = rects_dfs
        .iter()
        .map(|(_, r)| i64::from(r.y) + i64::from(r.h))
        .max()
        .expect("non-empty");
    let touches = |rect: &Rect| match direction {
        Direction::Right => rect.x == min_x,
        Direction::Left => i64::from(rect.x) + i64::from(rect.w) == max_x,
        Direction::Down => rect.y == min_y,
        Direction::Up => i64::from(rect.y) + i64::from(rect.h) == max_y,
    };
    let candidates: Vec<&(NodeId, Rect)> =
        rects_dfs.iter().filter(|(_, rect)| touches(rect)).collect();
    if candidates.is_empty() {
        return None;
    }
    for remembered in history_newest_first {
        if candidates.iter().any(|(leaf, _)| leaf == remembered) {
            return Some(remembered.clone());
        }
    }
    let horizontal = matches!(direction, Direction::Left | Direction::Right);
    let (source_start, source_end) = (i64::from(source_perp.0), i64::from(source_perp.1));
    let mut best: Option<(&NodeId, i64)> = None;
    for (leaf, rect) in candidates {
        let (start, end) = if horizontal {
            (i64::from(rect.y), i64::from(rect.y) + i64::from(rect.h))
        } else {
            (i64::from(rect.x), i64::from(rect.x) + i64::from(rect.w))
        };
        let overlap = (end.min(source_end) - start.max(source_start)).max(0);
        let replace = match &best {
            None => true,
            Some((_, top)) => overlap > *top,
        };
        if replace {
            best = Some((leaf, overlap));
        }
    }
    best.map(|(leaf, _)| leaf.clone())
}

#[cfg(test)]
mod tests {
    use crate::directional::{OutputId, WindowId, WorkspaceId};
    use crate::geometry::Rect;
    use crate::session::{DomainKey, ExceptionFlags};

    use super::super::state::{DomainException, DomainLayout, WorldLayout};

    #[test]
    fn exception_float_geometry_discriminates_live_exception_from_durable_retained() {
        let mut layout = WorldLayout::new();
        let key = DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        let win_a = WindowId("win-a".to_owned());
        let win_b = WindowId("win-b".to_owned());
        let live_rect = Rect {
            x: 10,
            y: 20,
            w: 300,
            h: 200,
        };
        let durable_rect = Rect {
            x: 50,
            y: 60,
            w: 400,
            h: 300,
        };

        let mut domain = DomainLayout::new(
            Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            0,
            0,
        );
        domain.exceptions.insert(
            win_a.clone(),
            DomainException {
                flags: ExceptionFlags {
                    floating: true,
                    sticky: false,
                    fullscreen: false,
                    maximized: false,
                },
                floating_geometry: Some(live_rect),
                born_fullscreen_hold: false,
            },
        );
        domain
            .retained_float_geometry
            .insert(win_a.clone(), durable_rect);
        domain
            .retained_float_geometry
            .insert(win_b.clone(), durable_rect);
        layout.domains.insert(key.clone(), domain);

        assert_eq!(
            layout.exception_float_geometry(&key, &win_a),
            Some(live_rect)
        );
        assert_eq!(
            layout.retained_float_geometry(&key, &win_a),
            Some(durable_rect)
        );
        assert_eq!(layout.exception_float_geometry(&key, &win_b), None);
        assert_eq!(
            layout.retained_float_geometry(&key, &win_b),
            Some(durable_rect)
        );
    }

    fn float_exception(geometry: Rect) -> DomainException {
        DomainException {
            flags: ExceptionFlags {
                floating: true,
                sticky: false,
                fullscreen: false,
                maximized: false,
            },
            floating_geometry: Some(geometry),
            born_fullscreen_hold: false,
        }
    }

    fn key(output: &str) -> DomainKey {
        DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        }
    }

    fn bounds() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        }
    }

    #[test]
    fn adopt_rehomed_float_placement_removes_source_suppressed_record() {
        let mut layout = WorldLayout::new();
        let source_key = key("out-a");
        let target_key = key("out-b");
        let window = WindowId("win-float".to_owned());
        let old_rect = Rect {
            x: 1,
            y: 2,
            w: 100,
            h: 80,
        };
        let new_rect = Rect {
            x: 900,
            y: 50,
            w: 300,
            h: 200,
        };

        let mut source = DomainLayout::new(bounds(), 0, 0);
        source
            .suppressed_exceptions
            .insert(window.clone(), float_exception(old_rect));
        source
            .retained_float_geometry
            .insert(window.clone(), old_rect);
        let mut target = DomainLayout::new(bounds(), 0, 0);
        target
            .exceptions
            .insert(window.clone(), float_exception(old_rect));
        layout.domains.insert(source_key.clone(), source);
        layout.domains.insert(target_key.clone(), target);

        assert!(layout.adopt_rehomed_float_placement(&source_key, &target_key, &window, new_rect));

        let source = layout.domain(&source_key).expect("source retained");
        assert!(!source.suppressed_exceptions.contains_key(&window));
        assert!(!source.exceptions.contains_key(&window));
        assert!(!source.retained_float_geometry.contains_key(&window));
        assert_eq!(
            layout.exception_float_geometry(&target_key, &window),
            Some(new_rect)
        );
    }

    #[test]
    fn move_exception_float_refuses_parked_target_duplicate_without_mutation() {
        let mut layout = WorldLayout::new();
        let source_key = key("out-a");
        let target_key = key("out-b");
        let window = WindowId("win-float".to_owned());
        let old_rect = Rect {
            x: 1,
            y: 2,
            w: 100,
            h: 80,
        };
        let parked_rect = Rect {
            x: 3,
            y: 4,
            w: 120,
            h: 90,
        };
        let new_rect = Rect {
            x: 900,
            y: 50,
            w: 300,
            h: 200,
        };

        let mut source = DomainLayout::new(bounds(), 0, 0);
        source
            .exceptions
            .insert(window.clone(), float_exception(old_rect));
        let mut target = DomainLayout::new(bounds(), 0, 0);
        target
            .suppressed_exceptions
            .insert(window.clone(), float_exception(parked_rect));
        layout.domains.insert(source_key.clone(), source);
        layout.domains.insert(target_key.clone(), target);

        assert!(!layout.move_exception_float_with_placement(
            &source_key,
            &target_key,
            &window,
            new_rect
        ));

        let source = layout.domain(&source_key).expect("source retained");
        assert_eq!(
            source
                .exceptions
                .get(&window)
                .and_then(|r| r.floating_geometry),
            Some(old_rect)
        );
        let target = layout.domain(&target_key).expect("target retained");
        assert!(!target.exceptions.contains_key(&window));
        assert_eq!(
            target
                .suppressed_exceptions
                .get(&window)
                .and_then(|r| r.floating_geometry),
            Some(parked_rect)
        );
    }
}
