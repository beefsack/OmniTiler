//! Per-domain D7 capacity repair for the sole world layout.
//!
//! A retained tree that no longer projects is repaired in place on the
//! caller's disposable [`DomainLayout`] candidate. The shortest newest-first
//! eligible victim prefix is evicted (first-successful-tiled-admission order,
//! untracked oldest, identity descending for ties) until the tree projects
//! strictly, contracting survivor branches with the shared removal rules.
//! Protected windows never evict: explicit fixed-tile overrides plus the
//! caller-supplied `protected` set. Evicted windows keep their last live
//! frame (live frames, else retained geometry, else none) and record
//! capacity provenance. The caller owns validate-then-install and any
//! revision advance.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{NodeId, WindowId};
use crate::geometry::Rect;
use crate::policy::LayoutPolicy;
use crate::session::{DomainKey, ExceptionFlags};
use crate::size_hints::WindowSizeHints;

use super::focus::domain_focus_resolves;
use super::projection::project_borrowed_fit;
use super::state::{DomainException, DomainLayout};
use super::tree_edit::remove_leaf_from_tree;

/// Repair one domain candidate in place. `None` is a narrow truthful hold;
/// the caller discards the candidate on `None`. `focus_stack` seeds the
/// surviving-MRU fallback and `focused` is this domain's current focus leaf:
/// it is kept when it still resolves after repair, otherwise replaced by the
/// newest surviving MRU leaf (or cleared when none resolves). The returned
/// leaf names only a surviving tile, never a floated victim, with no native
/// effect. No revision is advanced here.
#[allow(clippy::too_many_arguments)]
pub(super) fn repair_domain_candidate(
    domain: &mut DomainLayout,
    policy: &dyn LayoutPolicy,
    key: &DomainKey,
    hints: &BTreeMap<WindowId, WindowSizeHints>,
    protected: &BTreeSet<WindowId>,
    live_frames: &BTreeMap<WindowId, Rect>,
    focus_stack: &[NodeId],
    focused: Option<&NodeId>,
) -> Option<Option<NodeId>> {
    if domain.bounds.w <= 0 || domain.bounds.h <= 0 || domain.gap < 0 {
        return None;
    }
    let Some(tree) = domain.tree.as_ref() else {
        return Some(focused.cloned());
    };
    if project_borrowed_fit(key, tree, &domain.leaves, domain.bounds, domain.gap, hints) {
        return Some(focused.cloned());
    }
    // Evict the shortest newest-first eligible prefix
    // (untracked lifetimes last, treated as oldest).
    let mut members: Vec<(Option<u64>, WindowId)> = domain
        .leaves
        .keys()
        .map(|window| (domain.admission_order.get(window).copied(), window.clone()))
        .collect();
    sort_victims_newest_first(&mut members);
    let eligible: Vec<WindowId> = members
        .into_iter()
        .map(|(_, id)| id)
        .filter(|id| !protected.contains(id) && !domain.fixed_tile_override.contains(id))
        .collect();
    if eligible.is_empty() {
        return None;
    }
    for victim in &eligible {
        let Some(leaf) = domain.leaves.remove(victim) else {
            continue;
        };
        let current = domain.tree.take();
        domain.tree = remove_leaf_from_tree(policy, current, &leaf);
        let frame = live_frames
            .get(victim)
            .copied()
            .or_else(|| domain.retained_float_geometry.get(victim).copied());
        if let Some(rect) = frame {
            domain.retained_float_geometry.insert(victim.clone(), rect);
        }
        // A suppressed (hidden) victim parks in the suppressed map with
        // its capacity provenance, never the visible exceptions: it has
        // no visible float to publish until it is revealed.
        let was_suppressed = domain.suppressed_leaves.remove(victim);
        let exception = DomainException {
            flags: ExceptionFlags {
                floating: true,
                fullscreen: false,
                maximized: false,
                sticky: false,
            },
            floating_geometry: frame,
            born_fullscreen_hold: false,
        };
        if was_suppressed {
            domain
                .suppressed_exceptions
                .insert(victim.clone(), exception);
        } else {
            domain.exceptions.insert(victim.clone(), exception);
        }
        domain.capacity_floats.insert(victim.clone());
        let projects = match domain.tree.as_ref() {
            None => true,
            Some(tree) => {
                project_borrowed_fit(key, tree, &domain.leaves, domain.bounds, domain.gap, hints)
            }
        };
        if projects {
            break;
        }
    }
    let projects = match domain.tree.as_ref() {
        None => true,
        Some(tree) => {
            project_borrowed_fit(key, tree, &domain.leaves, domain.bounds, domain.gap, hints)
        }
    };
    if !projects {
        return None;
    }
    // Surviving-MRU focus only; never a floated victim, no native set.
    if focused.is_none_or(|leaf| domain_focus_resolves(domain, leaf)) {
        return Some(focused.cloned());
    }
    let fallback = focus_stack
        .iter()
        .rev()
        .find_map(|leaf| domain_focus_resolves(domain, leaf).then(|| leaf.clone()));
    Some(fallback)
}

/// Newest-first victim order: higher first-successful-tiled-admission
/// sequence first, untracked lifetimes last (treated as oldest),
/// stable window-identity descending for ties.
fn sort_victims_newest_first(members: &mut [(Option<u64>, WindowId)]) {
    members.sort_by(|a, b| match (a.0, b.0) {
        (Some(x), Some(y)) => x.cmp(&y).reverse().then(b.1.0.cmp(&a.1.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.1.0.cmp(&a.1.0),
    });
}

#[cfg(test)]
mod tests {
    use crate::directional::{Axis, Node, OutputId, WorkspaceId};
    use crate::policy::default_policy;

    use super::super::topology::validate_domain_topology;
    use super::*;

    fn win(id: &str) -> WindowId {
        WindowId(id.to_owned())
    }

    fn leaf(id: &str) -> NodeId {
        NodeId(id.to_owned())
    }

    #[test]
    fn repair_parks_suppressed_victim_in_suppressed_exceptions() {
        let key = DomainKey {
            output: OutputId("out".to_owned()),
            workspace: WorkspaceId("ws".to_owned()),
        };
        // Three tiles on a 16x16 extent with gap 8 cannot project
        // ((16 - 2*8) / 3 <= 0); evicting the newest leaf leaves two
        // tiles at 4px each, which project.
        let mut domain = DomainLayout::new(
            Rect {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
            },
            8,
            0,
        );
        domain.tree = Some(Node::Group {
            id: leaf("root"),
            axis: Axis::Horizontal,
            children: vec![
                Node::Leaf { id: leaf("leaf-a") },
                Node::Leaf { id: leaf("leaf-b") },
                Node::Leaf { id: leaf("leaf-c") },
            ],
            shares: vec![1, 1, 1],
        });
        for (id, node) in [
            ("win-a", "leaf-a"),
            ("win-b", "leaf-b"),
            ("win-c", "leaf-c"),
        ] {
            domain.leaves.insert(win(id), leaf(node));
        }
        domain.focused_leaf = Some(leaf("leaf-a"));
        domain.suppressed_leaves.insert(win("win-b"));
        domain.suppressed_leaves.insert(win("win-c"));
        domain.admission_order.insert(win("win-a"), 1);
        domain.admission_order.insert(win("win-b"), 2);
        domain.admission_order.insert(win("win-c"), 3);
        let live_frame = Rect {
            x: 100,
            y: 100,
            w: 40,
            h: 90,
        };
        let live_frames = BTreeMap::from([(win("win-c"), live_frame)]);
        let focus_stack = vec![leaf("leaf-a"), leaf("leaf-b"), leaf("leaf-c")];
        let policy = default_policy();

        let repaired = repair_domain_candidate(
            &mut domain,
            policy.as_ref(),
            &key,
            &BTreeMap::new(),
            &BTreeSet::new(),
            &live_frames,
            &focus_stack,
            Some(&leaf("leaf-a")),
        );

        assert_eq!(repaired, Some(Some(leaf("leaf-a"))));
        // Newest victim win-c is evicted; win-a/win-b remain tiled and
        // the contracted tree keeps only their leaves, in order.
        let remaining: Vec<WindowId> = domain.leaves.keys().cloned().collect();
        assert_eq!(remaining, vec![win("win-a"), win("win-b")]);
        assert_eq!(
            domain.tree,
            Some(Node::Group {
                id: leaf("root"),
                axis: Axis::Horizontal,
                children: vec![
                    Node::Leaf { id: leaf("leaf-a") },
                    Node::Leaf { id: leaf("leaf-b") },
                ],
                shares: vec![1, 1],
            })
        );
        // The suppressed victim parks in suppressed_exceptions with its
        // exact live geometry and floating-only flags; nothing lands in
        // the visible exceptions map.
        assert!(
            domain.exceptions.is_empty(),
            "victim must not enter visible exceptions: {:?}",
            domain.exceptions.keys().collect::<Vec<_>>()
        );
        let parked = domain
            .suppressed_exceptions
            .get(&win("win-c"))
            .expect("win-c parked");
        assert_eq!(
            parked.flags,
            ExceptionFlags {
                floating: true,
                fullscreen: false,
                maximized: false,
                sticky: false
            }
        );
        assert_eq!(parked.floating_geometry, Some(live_frame));
        assert!(!parked.born_fullscreen_hold);
        assert_eq!(
            domain.retained_float_geometry.get(&win("win-c")),
            Some(&live_frame)
        );
        // Its suppressed-leaf mark is spent; the still-hidden survivor
        // win-b keeps its mark. Capacity provenance and admission
        // order ride along exactly for the victim only.
        assert_eq!(domain.suppressed_leaves, BTreeSet::from([win("win-b")]));
        assert_eq!(domain.capacity_floats, BTreeSet::from([win("win-c")]));
        assert_eq!(domain.admission_order.get(&win("win-c")), Some(&3));
        assert!(
            validate_domain_topology(&key, &domain),
            "repaired domain must validate without any caller-side mark stripping"
        );
    }
}
