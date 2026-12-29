//! Suppressed-leaf unit tests moved out of `gesture_tests`: drag and
//! local-candidate guards, convergence reveal, topology, and the
//! relocated `reconcile_retained` exact-set fence. Fixtures are shared
//! with `gesture_tests` (no duplicate scaffolding).

use crate::directional::WindowId;
use crate::geometry::Rect;
use crate::session::RefusalKind;
use crate::size_hints::WindowSizeHints;

use super::gesture_tests::{
    domain_desc, eng, gap_nested_layout, inner_v_group_geom, nid, rect_contains, two_tile_domain,
    win, ws_key,
};
use super::outcome::{LayoutFailure, PairOperationFailure};
use super::pair_operation::PairOperationContext;
use super::state::WorldLayout;

#[test]
fn suppressed_drag_target_refuses() {
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let key = ws_key("out-1", "ws-1");
    let desc = domain_desc(&key, bounds, 0);
    let mut layout = WorldLayout::new();
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    d.suppressed_leaves.insert(win("w2"));
    layout.domains.insert(key.clone(), d);
    // w2 is suppressed (absent from the visible observation); w1 is
    // the focused visible mover.
    let obs = vec![eng("w1", &key, 0, 400)];
    // A point inside w2's cell-edge zone (right half) must refuse:
    // the drag target would be the suppressed tile.
    for point in [(795, 200), (600, 200)] {
        assert!(
            layout
                .run_local_drag_preview(
                    &desc,
                    0,
                    crate::policy::ScaledResize::unscaled(),
                    &win("w1"),
                    &win("w1"),
                    &obs,
                    point.0,
                    point.1,
                    None,
                )
                .is_err(),
            "preview over suppressed w2 at {point:?} must refuse"
        );
        assert!(
            layout
                .run_local_drag_drop(
                    &desc,
                    0,
                    crate::policy::ScaledResize::unscaled(),
                    &win("w1"),
                    &win("w1"),
                    &obs,
                    point.0,
                    point.1,
                    None,
                )
                .is_err(),
            "drop over suppressed w2 at {point:?} must refuse"
        );
    }
    // Suppressed-mover refusal on drop is covered by
    // `suppressed_mover_refuses_local_drag_drop` (preview converges
    // the suppressed leaf away before the guard could run).
}

#[test]
fn suppressed_group_representative_refuses_edge_and_interior_drag() {
    // Nested shape: w1 alone, plus vertical group g-v holding w2 over
    // w3. The group representative for g-v (mover excluded) is w2.
    // Suppressing w2 must fence both group-edge and group-interior
    // resolution, on hover (preview) and drop alike: neither may
    // route through the suppressed representative.
    let (mut layout, desc, key, obs) = gap_nested_layout();
    layout
        .domains
        .get_mut(&key)
        .expect("domain")
        .suppressed_leaves
        .insert(win("w2"));
    let obs: Vec<_> = obs.into_iter().filter(|e| e.window != win("w2")).collect();
    let (inner_rect, _, leaf_rects) = inner_v_group_geom(&layout, &key);
    let cx = inner_rect.x + inner_rect.w / 2;
    let gy = (inner_rect.y..inner_rect.y + inner_rect.h)
        .find(|&y| {
            !leaf_rects.iter().any(|r| rect_contains(r, cx, y))
                && y - inner_rect.y >= 32
                && inner_rect.y + inner_rect.h - y > 32
        })
        .expect("inner gap row");
    let edge_point = (inner_rect.x + 5, gy);
    let interior_point = (cx, gy);
    // Drop resolves against the retained (unconverged) working copy,
    // so the suppressed representative is still present there and
    // both group branches must refuse MalformedTopology.
    for point in [edge_point, interior_point] {
        assert!(
            matches!(
                layout.run_local_drag_drop(
                    &desc,
                    0,
                    crate::policy::ScaledResize::unscaled(),
                    &win("w1"),
                    &win("w1"),
                    &obs,
                    point.0,
                    point.1,
                    None,
                ),
                Err(LayoutFailure::Semantics(RefusalKind::MalformedTopology))
            ),
            "drop over group with suppressed representative at {point:?} must refuse MalformedTopology"
        );
    }
    // Hover (preview) converges its working copy, which strips the
    // unobserved suppressed leaf before resolution: the interior
    // point must still refuse outright rather than propose a move
    // routed through the group.
    assert!(
        layout
            .run_local_drag_preview(
                &desc,
                0,
                crate::policy::ScaledResize::unscaled(),
                &win("w1"),
                &win("w1"),
                &obs,
                interior_point.0,
                interior_point.1,
                None,
            )
            .is_err(),
        "hover over group interior with suppressed representative must refuse"
    );
}

#[test]
fn converge_domain_reveal_removes_suppressed_leaf_mark() {
    // The suppressed=None convergence lane (direct candidate
    // convergence) has no suppressed-set retain to fall back on: an
    // observed formerly-suppressed leaf must lose its mark here, or
    // it keeps publishing as suppressed despite being revealed.
    use crate::session::ObservedWindow;
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let key = ws_key("out-1", "ws-1");
    let mut layout = WorldLayout::new();
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    d.suppressed_leaves.insert(win("w2"));
    layout.domains.insert(key.clone(), d);
    let observed = |id: &str| ObservedWindow {
        window: win(id),
        output: key.output.clone(),
        workspace: key.workspace.clone(),
        floating: false,
        fullscreen: false,
        maximized: false,
        sticky: false,
        fixed_auto: false,
        fixed_suppress: false,
        hints: crate::size_hints::WindowSizeHints::none(),
    };
    layout
        .converge_domain(
            &key,
            &[observed("w1"), observed("w2")],
            Some(&win("w1")),
            &std::collections::BTreeSet::new(),
        )
        .expect("reveal convergence");
    let domain = layout.domain(&key).expect("domain");
    assert!(domain.leaves.contains_key(&win("w2")), "w2 leaf retained");
    assert!(
        !domain.suppressed_leaves.contains(&win("w2")),
        "revealed w2 suppressed mark removed by convergence"
    );
}

#[test]
fn suppressed_subject_refuses_local_candidate_entries() {
    use crate::session::ObservedWindow;
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let key = ws_key("out-1", "ws-1");
    let layout = WorldLayout::new();
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    // Retained suppressed w2 is also the retained focused leaf: the
    // exact case the subject guards exist for (observed excludes it,
    // focus sync falls back to it).
    d.suppressed_leaves.insert(win("w2"));
    d.focused_leaf = Some(nid("b"));
    let obs = vec![ObservedWindow {
        window: win("w1"),
        output: key.output.clone(),
        workspace: key.workspace.clone(),
        floating: false,
        fullscreen: false,
        maximized: false,
        sticky: false,
        fixed_auto: false,
        fixed_suppress: false,
        hints: WindowSizeHints::none(),
    }];
    let empty_focus = WindowId(String::new());
    fn refused<T>(result: &Result<T, LayoutFailure>) -> bool {
        matches!(
            result,
            Err(LayoutFailure::Semantics(RefusalKind::UnknownWindow))
        )
    }
    assert!(
        refused(&layout.toggle_orientation_on_candidate(
            &key,
            &d,
            &win("w2"),
            &empty_focus,
            &obs,
            false,
        )),
        "orientation on suppressed subject must refuse UnknownWindow"
    );
    assert!(
        refused(&layout.local_move_on_candidate(
            &key,
            &d,
            &win("w2"),
            crate::directional::Direction::Right,
            crate::directional::SameAxisMove::SwapWithNeighbor,
            &empty_focus,
            &obs,
            false,
        )),
        "local move on suppressed subject must refuse UnknownWindow"
    );
    assert!(
        refused(&layout.local_focus_on_candidate(
            &key,
            &d,
            &win("w2"),
            crate::directional::Direction::Right,
            &empty_focus,
            &obs,
            false,
        )),
        "local focus from suppressed subject must refuse UnknownWindow"
    );
    assert!(
        refused(&layout.keyboard_resize_on_candidate(
            &key,
            &d,
            &win("w2"),
            crate::directional::Direction::Right,
            crate::contract::ResizeMode::Outwards,
            0,
            &empty_focus,
            &obs,
            false,
            crate::policy::ScaledResize::unscaled(),
        )),
        "keyboard resize on suppressed subject must refuse UnknownWindow"
    );
    assert!(
        refused(&layout.pointer_resize_on_candidate(
            &key,
            &d,
            &win("w2"),
            crate::directional::Direction::Right,
            400,
            &empty_focus,
            &obs,
            crate::policy::ScaledResize::unscaled(),
        )),
        "pointer resize on suppressed subject must refuse UnknownWindow"
    );
    assert!(
        refused(&layout.pointer_resize_corner_on_candidate(
            &key,
            &d,
            &win("w2"),
            crate::directional::Direction::Right,
            400,
            crate::directional::Direction::Down,
            200,
            &empty_focus,
            &obs,
            crate::policy::ScaledResize::unscaled(),
        )),
        "corner resize on suppressed subject must refuse UnknownWindow"
    );
}

#[test]
fn topology_refuses_suppressed_leaf_outside_leaves() {
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let key = ws_key("out-1", "ws-1");
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    assert!(super::topology::validate_domain_topology(&key, &d));
    d.suppressed_leaves.insert(win("orphan"));
    assert!(
        !super::topology::validate_domain_topology(&key, &d),
        "suppressed leaf outside leaves must fail topology validation"
    );
    d.suppressed_leaves.remove(&win("orphan"));
    d.suppressed_leaves.insert(win("w2"));
    assert!(super::topology::validate_domain_topology(&key, &d));
}

#[test]
fn suppressed_mover_refuses_local_drag_drop() {
    // Drop (unlike preview) resolves against the retained working
    // copy, so the suppressed mover w2 is still in `leaves` and the
    // retained focused leaf. Only the suppressed-mover guard in
    // `begin_local_drag_validated` can refuse it as UnknownWindow:
    // removing that guard lets the drop onto w1's cell commit.
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let key = ws_key("out-1", "ws-1");
    let desc = domain_desc(&key, bounds, 0);
    let mut layout = WorldLayout::new();
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    d.suppressed_leaves.insert(win("w2"));
    d.focused_leaf = Some(nid("b"));
    layout.domains.insert(key.clone(), d);
    // w2 unobserved (suppressed); w1 the only visible tile.
    let obs = vec![eng("w1", &key, 0, 400)];
    assert!(
        matches!(
            layout.run_local_drag_drop(
                &desc,
                0,
                crate::policy::ScaledResize::unscaled(),
                &win("w2"),
                &win("w2"),
                &obs,
                200,
                200,
                None,
            ),
            Err(LayoutFailure::Semantics(RefusalKind::UnknownWindow))
        ),
        "suppressed focused mover must refuse local drag drop UnknownWindow"
    );
}

#[test]
fn suppressed_mover_refuses_pair_drag_drop() {
    // Pair analogue: converged pair retains the suppressed source
    // leaf (hidden, unobserved) with focus synced to the mover, so
    // only the suppressed-mover guard in `begin_pair_drag_validated`
    // refusals it as UnknownWindow.
    let bounds_a = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let bounds_b = Rect {
        x: 800,
        y: 0,
        w: 800,
        h: 400,
    };
    let key_a = ws_key("out-a", "ws-1");
    let key_b = ws_key("out-b", "ws-1");
    let desc_a = domain_desc(&key_a, bounds_a, 0);
    let desc_b = domain_desc(&key_b, bounds_b, 0);
    let mut layout = WorldLayout::new();
    let mut d_a = two_tile_domain(bounds_a, 0, "g-a", [("w1", "a1"), ("w2", "a2")], 2);
    d_a.suppressed_leaves.insert(win("w2"));
    d_a.focused_leaf = Some(nid("a2"));
    let d_b = two_tile_domain(bounds_b, 0, "g-b", [("w3", "b1"), ("w4", "b2")], 5);
    layout.domains.insert(key_a.clone(), d_a);
    layout.domains.insert(key_b.clone(), d_b);
    // w2 unobserved (suppressed); observed focus is the mover itself.
    let obs = vec![
        eng("w1", &key_a, 0, 400),
        eng("w3", &key_b, 800, 400),
        eng("w4", &key_b, 1200, 400),
    ];
    let ctx = PairOperationContext {
        source_domain: &desc_a,
        target_domain: &desc_b,
        source_outer_gap: 0,
        target_outer_gap: Some(0),
        observed_focus: &win("w2"),
        observed: &obs,
        closed: &[],
    };
    assert!(
        matches!(
            layout.run_pair_drag_drop(
                &ctx,
                crate::policy::ScaledResize::unscaled(),
                &win("w2"),
                1000,
                200,
                None,
            ),
            Err(PairOperationFailure::Layout(LayoutFailure::Semantics(
                RefusalKind::UnknownWindow
            )))
        ),
        "suppressed focused mover must refuse pair drag drop UnknownWindow"
    );
}

#[test]
fn relocated_reconcile_retained_carries_mixed_visible_and_suppressed() {
    // Unique old-output source domain (same workspace) holding a
    // mixed visible + suppressed roster is genuinely relocated by
    // `reconcile_retained` onto a new output key: `relocated` is
    // true and only the exact-set fence's suppressed-leaf filter
    // lets the visible-only observation pass (without it the fence
    // returns PartialObservation).
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 400,
    };
    let new_bounds = Rect {
        x: 1000,
        y: 0,
        w: 800,
        h: 400,
    };
    let source_key = ws_key("out-old", "ws-1");
    let target_key = ws_key("out-new", "ws-1");
    let mut layout = WorldLayout::new();
    let mut d = two_tile_domain(bounds, 0, "g-root", [("w1", "a"), ("w2", "b")], 4);
    d.suppressed_leaves.insert(win("w2"));
    layout.domains.insert(source_key.clone(), d);
    // Only the visible tile is observed, at the new output.
    let observed = vec![eng("w1", &target_key, 1000, 400)];
    let outcome = layout
        .reconcile_retained(&target_key, new_bounds, 0, 0, &win("w1"), &observed, &[])
        .expect("relocated reconcile must accept")
        .expect("unique source must relocate, not fresh-route");
    assert!(outcome.focus_leaf.is_some());
    assert!(
        layout.domain(&source_key).is_none(),
        "source domain moved off the old output"
    );
    let landed = layout.domain(&target_key).expect("landed domain");
    assert_eq!(landed.bounds, new_bounds, "landed domain adopts new bounds");
    assert!(
        landed.leaves.contains_key(&win("w1")) && landed.leaves.contains_key(&win("w2")),
        "both tiles retained through relocation"
    );
    assert!(
        landed.suppressed_leaves.contains(&win("w2")),
        "suppressed mark retained through relocation"
    );
}
