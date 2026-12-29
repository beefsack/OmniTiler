use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::cursor_targeting::FreshPlacement;
use crate::directional::{Node, NodeId, WindowId};
use crate::geometry::Rect;
use crate::policy::{LayoutPolicy, default_policy};
#[cfg(test)]
use crate::session::MinimizedSlot;
use crate::session::{DomainKey, ExceptionFlags, ExceptionRecord};
use crate::size_hints::WindowSizeHints;

use super::group_alloc::GroupAllocator;
use crate::size_hints::FixedSizePredicate;

/// One generation's retained layout storage.
///
/// Every field here is private to `world_layout`. There is no mutable-map
/// API: callers supply validated keys/windows and receive read-only views or
/// typed outcomes. Outer clones share the group allocator counter, so burned
/// serials survive discarded trials and discarded clones.
#[derive(Debug, Clone)]
pub(crate) struct WorldLayout {
    /// Per-domain layout data keyed by the logical domain. The key is the
    /// sole home of its exceptions and restore slots: no stored row carries
    /// an independent output/workspace home.
    pub(super) domains: BTreeMap<DomainKey, DomainLayout>,
    /// The single layout policy. Stateless transactionally; carried once and
    /// never copied into domains.
    pub(super) policy: Arc<dyn LayoutPolicy>,
    /// Generation-shared monotonic group allocator.
    pub(super) group_alloc: GroupAllocator,
    /// Layout-wide first-successful-tiled-admission sequence value (D7 victim
    /// order input). One high-water, not one per domain.
    pub(super) admission_seq_next: u64,
    /// Layout configuration held once, never propagated into domains.
    pub(super) config: LayoutConfig,
    /// Retained-tile fixed-hint pins (S3): lifetimes admitted tiled whose
    /// fixed-size hints the retained-tile pin suppressed. The pin bridges a
    /// rule-only float so rule removal retiles instead of reclassifying as
    /// an automatic fixed float. It is layout provenance only, never an
    /// explicit user tile preference: pinned retries insert no
    /// `fixed_tile_override` marker. Lifetime-keyed (like membership), so
    /// domain moves need no carry.
    pub(super) fixed_pins: BTreeSet<WindowId>,
    /// Frame-scoped supplemental hints for owned-suppressed retained
    /// tiled leaves: the current report's declared hints (with retained
    /// learned minima merged by the transaction) for leaves project-owned
    /// suppression hides this report. Refreshed by the transaction at
    /// every staged-domain build; empty on hosts without owned state-neutral
    /// level-triggered suppression and in direct layout use. Projection
    /// input only: never observed geometry, membership, or authority.
    pub(super) hidden_tiled_hints: BTreeMap<WindowId, WindowSizeHints>,
}

/// Layout configuration, owned once by [`WorldLayout`].
#[derive(Debug, Clone, Copy)]
pub(super) struct LayoutConfig {
    pub(super) fixed_size_admission: bool,
    pub(super) fixed_size_predicate: FixedSizePredicate,
    pub(super) fresh_placement: FreshPlacement,
    pub(super) fresh_cursor: Option<(i32, i32)>,
}

/// Retained layout data for one logical domain.
///
/// No owner, generation, fingerprint, reconciler, pending plan, drag state
/// or native-settlement machine lives here. An accepted layout revision is
/// per-domain and distinct from the world publication revision.
#[derive(Debug, Clone)]
pub(super) struct DomainLayout {
    pub(super) tree: Option<Node>,
    /// Leaf association only, never a second homing authority: membership in
    /// `WorldEngine` remains the sole owner of window lifetimes.
    pub(super) leaves: BTreeMap<WindowId, NodeId>,
    pub(super) bounds: Rect,
    pub(super) gap: i32,
    pub(super) outer_gap: i32,
    pub(super) focused_leaf: Option<NodeId>,
    /// Logical focus recency (oldest-to-newest) for removal fallback.
    pub(super) focus_stack: Vec<NodeId>,
    /// Focus-only per-domain history for directional descent.
    pub(super) focus_history: Vec<NodeId>,
    pub(super) last_active: Option<NodeId>,
    pub(super) exceptions: BTreeMap<WindowId, DomainException>,
    /// Non-sticky exceptions, including born-fullscreen holds, retained
    /// while project-owned suppression hides them. Non-visible membership
    /// only: never published as visible exceptions or used as minimize slots.
    pub(super) suppressed_exceptions: BTreeMap<WindowId, DomainException>,
    /// Tiled leaves project-owned suppression hides this report. They stay
    /// in `tree`/`leaves` (the workspace layout is the tiling tree); only
    /// publication and visible-only queries treat them as non-visible.
    /// Subset of `leaves`, disjoint from exceptions and restore slots.
    pub(super) suppressed_leaves: BTreeSet<WindowId>,
    pub(super) retained_float_geometry: BTreeMap<WindowId, Rect>,
    /// Classifier-created automatic fixed floats.
    pub(super) automatic_fixed: BTreeSet<WindowId>,
    /// Explicit user tile wins.
    pub(super) fixed_tile_override: BTreeSet<WindowId>,
    /// Capacity-float provenance.
    pub(super) capacity_floats: BTreeSet<WindowId>,
    pub(super) admission_order: BTreeMap<WindowId, u64>,
    pub(super) minimized_slots: BTreeMap<WindowId, DomainRestoreSlot>,
    pub(super) accepted_revision: u64,
}

/// Stored exception with no independent home. Output/workspace are derived
/// from the owning [`DomainKey`] when a public snapshot is produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DomainException {
    pub(super) flags: ExceptionFlags,
    pub(super) floating_geometry: Option<Rect>,
    /// Internal provenance, never projected into [`ExceptionRecord`]: this
    /// record was minted as a slotless born-fullscreen hold. Its published
    /// flags carry the floating placeholder while the truthful observation
    /// is non-floating fullscreen. Cleared when convergence observes the
    /// window truthfully floating or keeps it as an automatic fixed float;
    /// plain exit removes the record through re-admission instead.
    pub(super) born_fullscreen_hold: bool,
}

/// Stored minimize restore slot with no independent home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DomainRestoreSlot {
    pub(super) leaf: NodeId,
    pub(super) tree: Node,
}

impl DomainLayout {
    /// Initialize an empty retained domain with the given geometry. No tree,
    /// bindings, focus history or provenance marks are present yet.
    #[must_use]
    pub(super) fn new(bounds: Rect, gap: i32, outer_gap: i32) -> Self {
        Self {
            tree: None,
            leaves: BTreeMap::new(),
            bounds,
            gap,
            outer_gap,
            focused_leaf: None,
            focus_stack: Vec::new(),
            focus_history: Vec::new(),
            last_active: None,
            exceptions: BTreeMap::new(),
            suppressed_exceptions: BTreeMap::new(),
            suppressed_leaves: BTreeSet::new(),
            retained_float_geometry: BTreeMap::new(),
            automatic_fixed: BTreeSet::new(),
            fixed_tile_override: BTreeSet::new(),
            capacity_floats: BTreeSet::new(),
            admission_order: BTreeMap::new(),
            minimized_slots: BTreeMap::new(),
            accepted_revision: 0,
        }
    }

    /// Whether `window` owns a live (non-slot) membership in this domain:
    /// a tiled leaf, a visible exception, or a parked suppressed exception.
    /// Minimized restore slots are deliberately excluded.
    #[must_use]
    pub(super) fn contains_member(&self, window: &WindowId) -> bool {
        self.leaves.contains_key(window)
            || self.exceptions.contains_key(window)
            || self.suppressed_exceptions.contains_key(window)
    }

    /// Visible (non-suppressed) tiled leaves in this domain.
    pub(super) fn visible_leaves(&self) -> impl Iterator<Item = &WindowId> + '_ {
        self.leaves
            .keys()
            .filter(|id| !self.suppressed_leaves.contains(*id))
    }
}

impl WorldLayout {
    /// Empty layout storage with default configuration. A fresh generation
    /// constructs a fresh `WorldLayout`, which also restarts its allocator.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            domains: BTreeMap::new(),
            policy: default_policy(),
            group_alloc: GroupAllocator::new(),
            admission_seq_next: 0,
            config: LayoutConfig {
                fixed_size_admission: false,
                fixed_size_predicate: FixedSizePredicate::default(),
                fresh_placement: FreshPlacement::default(),
                fresh_cursor: None,
            },
            fixed_pins: BTreeSet::new(),
            hidden_tiled_hints: BTreeMap::new(),
        }
    }

    /// Replace the frame-scoped supplemental hints for owned-suppressed
    /// retained tiled leaves (see the field). Transaction-owned: set from
    /// the current report at restage, never persisted as layout truth.
    pub(crate) fn set_hidden_tiled_hints(&mut self, hints: BTreeMap<WindowId, WindowSizeHints>) {
        self.hidden_tiled_hints = hints;
    }

    /// Merge supplemental suppressed-leaf hints for `wanted` windows into
    /// an observed hint map. Only `wanted` lifetimes are looked up, so a
    /// per-domain caller never copies the global hidden map. Observed
    /// (visible) entries win: a window present in observation keeps its
    /// visible hints, and missing/held hidden facts simply have no entry,
    /// resolving to no hints downstream exactly as visible.
    pub(super) fn merge_hidden_tiled_hints_for<'w>(
        &self,
        hints: &mut BTreeMap<WindowId, WindowSizeHints>,
        wanted: impl IntoIterator<Item = &'w WindowId>,
    ) {
        merge_hidden_hints(hints, &self.hidden_tiled_hints, wanted);
    }

    /// Select fixed-size float admission for subsequent admissions only.
    pub(crate) fn set_fixed_size_admission(&mut self, enabled: bool) {
        self.config.fixed_size_admission = enabled;
    }

    /// Select the fixed-size admission predicate for subsequent admissions.
    pub(crate) fn set_fixed_size_predicate(&mut self, predicate: FixedSizePredicate) {
        self.config.fixed_size_predicate = predicate;
    }

    /// Select cursor-first fresh placement for subsequent admissions.
    pub(crate) fn set_fresh_placement(&mut self, placement: FreshPlacement) {
        self.config.fresh_placement = placement;
    }

    /// Retain the latest accepted report's normalized cursor.
    pub(crate) fn set_fresh_cursor(&mut self, cursor: Option<(i32, i32)>) {
        self.config.fresh_cursor = cursor;
    }

    pub(super) fn domain(&self, key: &DomainKey) -> Option<&DomainLayout> {
        self.domains.get(key)
    }

    /// Keys of all domains with retained layout data, in stable order.
    #[must_use]
    pub(crate) fn domain_keys(&self) -> Vec<DomainKey> {
        self.domains.keys().cloned().collect()
    }

    /// Borrowed check whether any retained domain key matches `workspace`.
    #[must_use]
    pub(crate) fn has_workspace(&self, workspace: &str) -> bool {
        self.domains.keys().any(|key| key.workspace.0 == workspace)
    }

    /// Logical focus leaf retained for a domain.
    #[must_use]
    pub(crate) fn focus_leaf(&self, key: &DomainKey) -> Option<&NodeId> {
        self.domain(key)
            .and_then(|domain| domain.focused_leaf.as_ref())
    }

    /// Retained tree for a domain (`None` for an empty retained domain).
    #[must_use]
    pub(crate) fn tree(&self, key: &DomainKey) -> Option<&Node> {
        self.domain(key).and_then(|domain| domain.tree.as_ref())
    }

    /// Retained window-to-leaf bindings for a domain.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn leaves(&self, key: &DomainKey) -> Option<&BTreeMap<WindowId, NodeId>> {
        self.domain(key).map(|domain| &domain.leaves)
    }

    /// Public exception snapshot. Output and workspace come from the owning
    /// map key, never from an independently mutable stored home.
    #[must_use]
    pub(crate) fn exception_record(
        &self,
        key: &DomainKey,
        window: &WindowId,
    ) -> Option<ExceptionRecord> {
        self.domain(key)
            .and_then(|domain| domain.exceptions.get(window))
            .map(|exception| ExceptionRecord {
                window: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.clone(),
                flags: exception.flags,
                floating_geometry: exception.floating_geometry,
            })
    }
}

/// Merge supplemental hints for `wanted` lifetimes into `hints`; existing
/// (observed) entries win. Lookup is per wanted window, never a scan of
/// the whole supplemental map.
pub(super) fn merge_hidden_hints<'w>(
    hints: &mut BTreeMap<WindowId, WindowSizeHints>,
    hidden: &BTreeMap<WindowId, WindowSizeHints>,
    wanted: impl IntoIterator<Item = &'w WindowId>,
) {
    if hidden.is_empty() {
        return;
    }
    for window in wanted {
        if !hints.contains_key(window)
            && let Some(declared) = hidden.get(window)
        {
            hints.insert(window.clone(), *declared);
        }
    }
}

/// The one shared way to build a hint map from observed entries plus
/// supplemental hidden entries scoped to `wanted` candidate lifetimes.
pub(super) fn build_hints<'w>(
    observed: impl IntoIterator<Item = (WindowId, WindowSizeHints)>,
    hidden: &BTreeMap<WindowId, WindowSizeHints>,
    wanted: impl IntoIterator<Item = &'w WindowId>,
) -> BTreeMap<WindowId, WindowSizeHints> {
    let mut hints: BTreeMap<WindowId, WindowSizeHints> = observed.into_iter().collect();
    merge_hidden_hints(&mut hints, hidden, wanted);
    hints
}

impl WorldLayout {
    /// Public minimize restore-slot snapshot, homed by the owning map key.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn restore_slot_snapshot(
        &self,
        key: &DomainKey,
        window: &WindowId,
    ) -> Option<MinimizedSlot> {
        self.domain(key)
            .and_then(|domain| domain.minimized_slots.get(window))
            .map(|slot| MinimizedSlot {
                window: window.clone(),
                output: key.output.clone(),
                workspace: key.workspace.clone(),
                leaf: slot.leaf.clone(),
                tree: slot.tree.clone(),
            })
    }
}
