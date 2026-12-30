//! World-owned directional policy (stage 5): the ordered refusal lattice,
//! sticky/current-view routing, float-focus candidates/target, constrained
//! half-snap geometry, and maximize-clear need for directional focus/move.
//!
//! Pure over staged [`EngineWindow`](crate::seed::EngineWindow) carriers,
//! screens, and views: no native calls, no Engine mutation. The Windows
//! adapter dispatches [`WorldCommand::FocusDirectional`]/[`MoveDirectional`](crate::world_report::WorldCommand)
//! for every origin (tiled and float alike) and mechanically actuates the
//! returned effect/result; this module owns every logical decision behind
//! those replies. Native exact-subject, input/foreground/view/freshness,
//! lifetime/scope, suspension/elevation, and fullscreen last-moment vetoes
//! stay in the adapter.

use std::collections::BTreeMap;

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::seed::EngineWindow;
use crate::session::DomainKey;
use crate::world_report::TilingMode;

/// Ordered directional refusal / authorization verdict. The `Outcome` token
/// is the exact snap vocabulary the adapter logs (e.g.
/// `focus-refused-floating`); the adapter maps it 1:1 with no re-decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectionalVerdict {
    /// Logical refusal: no mutation, no actuation. The adapter logs
    /// `outcome` (with `cause` when present) and settles the intent.
    Refused {
        outcome: DirectionalOutcome,
        cause: Option<String>,
    },
    /// Move subject is maximized (non-fullscreen) on a tiled workspace:
    /// the core binds the original intent and publishes a one-shot
    /// automatic `maximized: false` state desire under the originating op;
    /// the adapter dispatches the native clear at most once and reports a
    /// correlated `StateAttempt`; the commandless core settlement resumes
    /// the original intent on proof. Never a refusal by itself, never a
    /// second command.
    NeedClear { window: WindowId },
}

/// Fixed directional outcome vocabulary (snap parity). `as_str` is the exact
/// log token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionalOutcome {
    FocusRefusedFloating,
    MoveRefusedFloating,
    FocusRefusedWorkspaceFloating,
    MoveRefusedWorkspaceFloating,
    MoveRefusedFullscreen,
    FocusRefusedMaximize,
    FocusFloatRetained,
    FocusFloatRefusedStale,
    /// Direction-only focus with no focused window that resolves to no
    /// focus change: unknown current output, no adjacent output, or no
    /// existing destination selection. Never a current-workspace pick.
    FocusUnfocusedRetained,
    MoveFloatRefusedStale,
    MoveFloatRefusedInvalidGeometry,
    MoveFloatRefusedConstraints,
    MoveFloatRefusedUnknownOutput,
    FocusFloatApplied,
    MoveFloatApplied,
    NeedClear,
}

impl DirectionalOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FocusRefusedFloating => "focus-refused-floating",
            Self::MoveRefusedFloating => "move-refused-floating",
            Self::FocusRefusedWorkspaceFloating => "focus-refused-workspace-floating",
            Self::MoveRefusedWorkspaceFloating => "move-refused-workspace-floating",
            Self::MoveRefusedFullscreen => "move-refused-fullscreen",
            Self::FocusRefusedMaximize => "focus-refused-maximize",
            Self::FocusFloatRetained => "focus-float-retained",
            Self::FocusUnfocusedRetained => "focus-unfocused-retained",
            Self::FocusFloatRefusedStale => "focus-float-refused-stale",
            Self::MoveFloatRefusedStale => "move-float-refused-stale",
            Self::MoveFloatRefusedInvalidGeometry => "move-float-refused-invalid-geometry",
            Self::MoveFloatRefusedConstraints => "move-float-refused-constraints",
            Self::MoveFloatRefusedUnknownOutput => "move-float-unknown-output",
            Self::FocusFloatApplied => "focus-float-applied",
            Self::MoveFloatApplied => "move-float-applied",
            Self::NeedClear => "move-maximize-clear",
        }
    }
}

/// Effective routing domain for one directional subject: sticky subjects
/// show on every workspace of their output, so they route in the displayed
/// (current) view when homed elsewhere; ordinary windows keep strict
/// home-domain routing. `home` is the core logical homing, `sticky` the
/// staged sticky flag, `view` the current logical view of `home.output`.
#[must_use]
pub fn effective_domain(home: &DomainKey, sticky: bool, view: Option<&str>) -> DomainKey {
    if sticky
        && let Some(active) = view
        && !active.is_empty()
        && active != home.workspace.0
    {
        return DomainKey {
            output: home.output.clone(),
            workspace: crate::directional::WorkspaceId(active.to_owned()),
        };
    }
    home.clone()
}

/// Order (adapter parity): automatic-float refusal, floating-workspace
/// refusal, fullscreen (move only), maximize need-clear (move only), then
/// float vs tiled routing. Focus never fences on maximize: a maximized
/// origin skips same-output candidates through the ordinary focus legs
/// (Nov 1 rule) instead of refusing here. Returns `None` when no early
/// verdict applies and the caller must continue (float geometry/target
/// or the tiled engine path).
pub fn early_verdict(
    subject: &EngineWindow,
    tiling: TilingMode,
    is_move: bool,
) -> Option<DirectionalVerdict> {
    let automatic = subject.fixed_auto && !subject.fixed_suppress;
    // Focus only: a native pin alone (sticky without a float origin)
    // keeps the subject a tile; only actual floats take float
    // routing. Move treats sticky as a float subject. OmniTiler pins classify floating=true
    // (semantic sticky), so they are floats on both legs.
    let float_subject = if is_move {
        subject.floating || subject.sticky
    } else {
        subject.floating
    };
    if automatic && float_subject {
        return Some(DirectionalVerdict::Refused {
            outcome: if is_move {
                DirectionalOutcome::MoveRefusedFloating
            } else {
                DirectionalOutcome::FocusRefusedFloating
            },
            cause: None,
        });
    }
    if !matches!(tiling, TilingMode::Tiled) {
        return Some(DirectionalVerdict::Refused {
            outcome: if is_move {
                DirectionalOutcome::MoveRefusedWorkspaceFloating
            } else {
                DirectionalOutcome::FocusRefusedWorkspaceFloating
            },
            cause: None,
        });
    }
    if is_move && subject.fullscreen {
        return Some(DirectionalVerdict::Refused {
            outcome: DirectionalOutcome::MoveRefusedFullscreen,
            cause: None,
        });
    }
    if is_move && subject.maximized && !subject.fullscreen {
        return Some(DirectionalVerdict::NeedClear {
            window: subject.window.clone(),
        });
    }
    None
}

/// One same-domain floating/sticky candidate for float-origin directional
/// focus (R-FLT-07..11, KDE `selectFloatFocusTarget` caller parity).
/// `x`/`y` are the observed visible top-left coordinates; `sticky`
/// selects the sticky layer. Encounter order with the subject excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloatFocusCandidate {
    pub token: WindowId,
    pub x: i32,
    pub y: i32,
    pub sticky: bool,
}

/// Float-focus candidates from staged carriers: observed floats in
/// encounter order, subject excluded. Pinned floats (floating +
/// sticky, including OmniTiler semantic pins) qualify output-wide on
/// the subject's output; ordinary floats keep strict effective-domain
/// membership. Automatic fixed floats never take focus writes and
/// never enter. Tiles never enter - including native-pinned tiles
/// (sticky alone, floating=false), which stay on the tiled leg.
pub fn float_focus_candidates(
    staged: &[EngineWindow],
    homing: &BTreeMap<WindowId, DomainKey>,
    subject: &WindowId,
    output: &OutputId,
    workspace: &str,
) -> Vec<FloatFocusCandidate> {
    let mut out = Vec::new();
    for window in staged {
        if &window.window == subject {
            continue;
        }
        if !window.floating {
            continue;
        }
        if window.fixed_auto && !window.fixed_suppress {
            continue;
        }
        let Some(home) = homing.get(&window.window) else {
            continue;
        };
        let sticky_candidate = window.sticky;
        if sticky_candidate {
            if &home.output != output {
                continue;
            }
        } else if &home.output != output || home.workspace.0 != workspace {
            continue;
        }
        out.push(FloatFocusCandidate {
            token: window.window.clone(),
            x: window.rect.x,
            y: window.rect.y,
            sticky: sticky_candidate,
        });
    }
    out
}

/// Float-origin directional focus target (R-FLT-07..11, KDE
/// `selectFloatFocusTarget` parity): strictly same-domain floating/sticky
/// candidates compared by top-left coordinate on the requested axis only.
/// Candidate order is the sticky layer first in encounter order, then
/// ordinary floats in encounter order through one shared distance race.
/// Up/Left admit non-positive deltas (equal included) and keep the first
/// nearest tie; Down/Right require strictly positive deltas and keep the
/// last nearest tie. Returns the winning token, or `None` for a miss or
/// an invalid direction.
#[must_use]
pub fn select_float_focus_target(
    subject_x: i32,
    subject_y: i32,
    direction: &str,
    candidates: &[FloatFocusCandidate],
) -> Option<WindowId> {
    let vertical = match direction {
        "up" | "down" => true,
        "left" | "right" => false,
        _ => return None,
    };
    let negative = matches!(direction, "up" | "left");
    let mut best: Option<&FloatFocusCandidate> = None;
    let mut best_dist: i64 = 0;
    for entry in candidates
        .iter()
        .filter(|c| c.sticky)
        .chain(candidates.iter().filter(|c| !c.sticky))
    {
        let delta: i64 = if vertical {
            i64::from(entry.y) - i64::from(subject_y)
        } else {
            i64::from(entry.x) - i64::from(subject_x)
        };
        if negative {
            if delta > 0 {
                continue;
            }
        } else if delta <= 0 {
            continue;
        }
        let dist = delta.abs();
        if best.is_none() || dist < best_dist {
            best = Some(entry);
            best_dist = dist;
        } else if dist == best_dist && !negative {
            best = Some(entry);
        }
    }
    best.map(|b| b.token.clone())
}

/// COSMIC float half-snap rectangle (stateless first step, R-FLT-10..11,
/// KDE `floatHalfSnapRect` parity): left/top origin `loc + inner`; right
/// `x = loc.x + trunc(W/2) + trunc(inner/2)`; widths
/// `trunc(W/2) - trunc(3*inner/2)`; height `H - 2*inner` (up/down
/// analogous). `bounds` is the work area in adapter units, `inner_gap`
/// the configured inner gap. Every repeated arrow requests the same half
/// again. `None` for invalid/nonpositive input or output rectangles.
#[must_use]
pub fn float_half_snap_rect(bounds: Rect, inner_gap: i32, direction: &str) -> Option<Rect> {
    if !target_rect_valid(bounds) {
        return None;
    }
    if !(0..=64).contains(&inner_gap) {
        return None;
    }
    match direction {
        "left" | "right" | "up" | "down" => {}
        _ => return None,
    }
    let inner = i64::from(inner_gap);
    let (bx, by, w, h) = (
        i64::from(bounds.x),
        i64::from(bounds.y),
        i64::from(bounds.w),
        i64::from(bounds.h),
    );
    let half_w = w / 2;
    let half_h = h / 2;
    let half_inner = inner / 2;
    let three_half_inner = (3 * inner) / 2;
    let rect = match direction {
        "left" => Rect {
            x: bounded_i32(bx + inner)?,
            y: bounded_i32(by + inner)?,
            w: bounded_i32(half_w - three_half_inner)?,
            h: bounded_i32(h - 2 * inner)?,
        },
        "right" => Rect {
            x: bounded_i32(bx + half_w + half_inner)?,
            y: bounded_i32(by + inner)?,
            w: bounded_i32(half_w - three_half_inner)?,
            h: bounded_i32(h - 2 * inner)?,
        },
        "up" => Rect {
            x: bounded_i32(bx + inner)?,
            y: bounded_i32(by + inner)?,
            w: bounded_i32(w - 2 * inner)?,
            h: bounded_i32(half_h - three_half_inner)?,
        },
        _ => Rect {
            x: bounded_i32(bx + inner)?,
            y: bounded_i32(by + half_h + half_inner)?,
            w: bounded_i32(w - 2 * inner)?,
            h: bounded_i32(half_h - three_half_inner)?,
        },
    };
    if !target_rect_valid(rect) {
        return None;
    }
    Some(rect)
}

/// Native target-rectangle validity (KDE `isTargetRect` parity).
#[must_use]
pub const fn target_rect_valid(rect: Rect) -> bool {
    crate::bounds::valid_carried_rect(rect.x, rect.y, rect.w, rect.h)
}

fn bounded_i32(value: i64) -> Option<i32> {
    if value < i64::from(i32::MIN) || value > i64::from(i32::MAX) {
        None
    } else {
        Some(value as i32)
    }
}

/// Declared-size gate for one computed half-snap rectangle (R-FLT-10..11,
/// KDE `move-float-refused-constraints` parity): an incompatible half
/// never fights the client. True when the half meets every meaningful
/// declared bound; per-axis-zero bounds are unset.
#[must_use]
pub fn half_snap_constraints_ok(half: Rect, hints: crate::size_hints::WindowSizeHints) -> bool {
    if hints.meaningful_min_w().is_some_and(|min| half.w < min) {
        return false;
    }
    if hints.meaningful_min_h().is_some_and(|min| half.h < min) {
        return false;
    }
    if hints.meaningful_max_w().is_some_and(|max| max < half.w) {
        return false;
    }
    if hints.meaningful_max_h().is_some_and(|max| max < half.h) {
        return false;
    }
    true
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::directional::{OutputId, WindowId};
    use crate::size_hints::WindowSizeHints;
    use crate::world_engine::WorldEngine;
    use crate::world_report::{CommandDisposition, CommandResult, WindowFact, WorldCommand};
    use crate::world_v4_support_tests::{
        accepted as accepted_v4, outcome_str, report as report_v4, report_full as report_full_v4,
    };

    use crate::world_v4_support_tests::{fact, float_fact, rect, screen};

    fn carrier(window: &str, output: &str, workspace: &str, x: i32, y: i32) -> EngineWindow {
        EngineWindow {
            window: WindowId(window.to_owned()),
            output: OutputId(output.to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
            rect: rect(x, y, 200, 200),
            floating: false,
            fit_excluded: false,
            fullscreen: false,
            maximized: false,
            sticky: false,
            fixed_auto: false,
            fixed_suppress: false,
            hints: WindowSizeHints::none(),
        }
    }

    fn float_carrier(window: &str, output: &str, workspace: &str, x: i32, y: i32) -> EngineWindow {
        EngineWindow {
            floating: true,
            ..carrier(window, output, workspace, x, y)
        }
    }

    #[test]
    fn ordered_refusal_automatic_beats_floating_workspace() {
        // Automatic floats refuse even on a floating workspace: the
        // automatic gate runs first in the ordered lattice.
        let mut subject = float_carrier("win-a", "out-a", "ws-1", 0, 0);
        subject.fixed_auto = true;
        let verdict = early_verdict(&subject, crate::world_report::TilingMode::Floating, true)
            .expect("refuses");
        assert_eq!(
            verdict,
            DirectionalVerdict::Refused {
                outcome: DirectionalOutcome::MoveRefusedFloating,
                cause: None,
            }
        );
        let verdict = early_verdict(&subject, crate::world_report::TilingMode::Floating, false)
            .expect("refuses");
        assert_eq!(
            verdict,
            DirectionalVerdict::Refused {
                outcome: DirectionalOutcome::FocusRefusedFloating,
                cause: None,
            }
        );
    }

    #[test]
    fn ordered_refusal_floating_workspace_fullscreen_maximize() {
        // Floating workspaces refuse both ops; fullscreen refuses move
        // only; maximized needs clear for move and routes focus through
        // the ordinary skip/cross legs (Nov 1 rule), never refusing here.
        let tiled = carrier("win-a", "out-a", "ws-1", 0, 0);
        for is_move in [true, false] {
            let verdict = early_verdict(&tiled, crate::world_report::TilingMode::Floating, is_move)
                .expect("refuses");
            assert_eq!(
                verdict,
                DirectionalVerdict::Refused {
                    outcome: if is_move {
                        DirectionalOutcome::MoveRefusedWorkspaceFloating
                    } else {
                        DirectionalOutcome::FocusRefusedWorkspaceFloating
                    },
                    cause: None,
                }
            );
        }
        let mut fullscreen = carrier("win-a", "out-a", "ws-1", 0, 0);
        fullscreen.fullscreen = true;
        assert!(
            early_verdict(&fullscreen, crate::world_report::TilingMode::Tiled, false).is_none()
        );
        assert_eq!(
            early_verdict(&fullscreen, crate::world_report::TilingMode::Tiled, true),
            Some(DirectionalVerdict::Refused {
                outcome: DirectionalOutcome::MoveRefusedFullscreen,
                cause: None,
            })
        );
        // Fullscreen wins over maximize: never needs clear.
        let mut both = carrier("win-a", "out-a", "ws-1", 0, 0);
        both.fullscreen = true;
        both.maximized = true;
        assert_eq!(
            early_verdict(&both, crate::world_report::TilingMode::Tiled, true),
            Some(DirectionalVerdict::Refused {
                outcome: DirectionalOutcome::MoveRefusedFullscreen,
                cause: None,
            })
        );
        // Maximized focus falls through to the skip/cross legs.
        let mut maximized = carrier("win-a", "out-a", "ws-1", 0, 0);
        maximized.maximized = true;
        assert!(early_verdict(&maximized, crate::world_report::TilingMode::Tiled, false).is_none());
        assert_eq!(
            early_verdict(&maximized, crate::world_report::TilingMode::Tiled, true),
            Some(DirectionalVerdict::NeedClear {
                window: WindowId("win-a".to_owned()),
            })
        );
    }

    #[test]
    fn sticky_routes_in_displayed_view_ordinary_keeps_home() {
        let home = DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
        };
        // Sticky homed elsewhere routes in the displayed workspace.
        assert_eq!(
            effective_domain(&home, true, Some("ws-2")),
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-2".to_owned()),
            }
        );
        // Sticky already displayed, unknown, or empty views keep home.
        assert_eq!(effective_domain(&home, true, Some("ws-1")), home);
        assert_eq!(effective_domain(&home, true, None), home);
        assert_eq!(effective_domain(&home, true, Some("")), home);
        // Ordinary windows keep strict home-domain routing.
        assert_eq!(effective_domain(&home, false, Some("ws-2")), home);
    }

    #[test]
    fn float_candidates_keep_output_wide_sticky_strict_floats_and_drop_automatic() {
        // A pinned float (floating + sticky) qualifies output-wide;
        // ordinary floats keep strict domain; automatic floats and
        // tiles never enter - including a native-pinned tile
        // (sticky alone, floating=false), which stays on the tiled
        // leg; the subject is excluded.
        let mut pinned_tile = carrier("tile-a", "out-a", "ws-1", 40, 40);
        pinned_tile.sticky = true;
        let mut staged = vec![
            float_carrier("sticky-a", "out-a", "ws-9", 10, 10),
            float_carrier("float-a", "out-a", "ws-1", 20, 20),
            float_carrier("float-b", "out-b", "ws-1", 30, 30),
            pinned_tile,
        ];
        staged[0].sticky = true;
        let mut auto = float_carrier("auto-a", "out-a", "ws-1", 50, 50);
        auto.fixed_auto = true;
        staged.push(auto);
        let mut homing = BTreeMap::new();
        for id in [
            "sticky-a", "float-a", "float-b", "tile-a", "auto-a", "subject",
        ] {
            homing.insert(
                WindowId(id.to_owned()),
                DomainKey {
                    output: OutputId(if id == "float-b" { "out-b" } else { "out-a" }.to_owned()),
                    workspace: crate::directional::WorkspaceId(
                        if id == "sticky-a" { "ws-9" } else { "ws-1" }.to_owned(),
                    ),
                },
            );
        }
        let candidates = float_focus_candidates(
            &staged,
            &homing,
            &WindowId("subject".to_owned()),
            &OutputId("out-a".to_owned()),
            "ws-1",
        );
        let tokens: Vec<&str> = candidates.iter().map(|c| c.token.0.as_str()).collect();
        // sticky-a qualifies output-wide despite ws-9; float-a qualifies
        // strictly; float-b is cross-output and never qualifies (physical
        // output vs membership-home direction preserved).
        assert_eq!(tokens, vec!["sticky-a", "float-a"]);
        assert!(candidates[0].sticky);
        assert!(!candidates[1].sticky);
    }

    #[test]
    fn float_target_selection_races_stickies_first_with_tie_rules() {
        // A nearer ordinary entry wins over a farther sticky one through
        // the shared race; ties keep first for up/left, last for
        // down/right.
        let candidates = vec![
            FloatFocusCandidate {
                token: WindowId("sticky".to_owned()),
                x: 0,
                y: 0,
                sticky: true,
            },
            FloatFocusCandidate {
                token: WindowId("near".to_owned()),
                x: 10,
                y: 0,
                sticky: false,
            },
        ];
        assert_eq!(
            select_float_focus_target(100, 0, "left", &candidates),
            Some(WindowId("near".to_owned()))
        );
        let ties = vec![
            FloatFocusCandidate {
                token: WindowId("first".to_owned()),
                x: 90,
                y: 0,
                sticky: true,
            },
            FloatFocusCandidate {
                token: WindowId("second".to_owned()),
                x: 90,
                y: 0,
                sticky: false,
            },
        ];
        assert_eq!(
            select_float_focus_target(100, 0, "left", &ties),
            Some(WindowId("first".to_owned()))
        );
        assert_eq!(
            select_float_focus_target(80, 0, "right", &ties),
            Some(WindowId("second".to_owned()))
        );
        assert_eq!(select_float_focus_target(100, 0, "sideways", &ties), None);
        assert!(select_float_focus_target(100, 0, "right", &[]).is_none());
    }

    #[test]
    fn half_snap_geometry_matches_stateless_halves_and_bounds() {
        // Bounded constrained halves: first step requests the same half
        // again; the adapter writes it at most once per command.
        let bounds = rect(0, 0, 800, 560);
        assert_eq!(
            float_half_snap_rect(bounds, 8, "left"),
            Some(rect(8, 8, 400 - 12, 560 - 16))
        );
        assert_eq!(
            float_half_snap_rect(bounds, 8, "right"),
            Some(rect(404, 8, 400 - 12, 560 - 16))
        );
        assert_eq!(
            float_half_snap_rect(bounds, 8, "up"),
            Some(rect(8, 8, 800 - 16, 280 - 12))
        );
        assert_eq!(
            float_half_snap_rect(bounds, 8, "down"),
            Some(rect(8, 284, 800 - 16, 280 - 12))
        );
        assert_eq!(float_half_snap_rect(bounds, 65, "left"), None);
        assert_eq!(float_half_snap_rect(bounds, 8, "sideways"), None);
        assert_eq!(float_half_snap_rect(rect(0, 0, 0, 560), 8, "left"), None);
        // Declared sizes gate the write: an incompatible half never
        // fights the client.
        let half = float_half_snap_rect(bounds, 8, "left").expect("half");
        assert!(half_snap_constraints_ok(half, WindowSizeHints::none()));
        let mut oversized = WindowSizeHints::none();
        oversized.min_w = Some(half.w + 1);
        assert!(!half_snap_constraints_ok(half, oversized));
        let mut capped = WindowSizeHints::none();
        capped.max_w = Some(half.w - 1);
        assert!(!half_snap_constraints_ok(half, capped));
    }

    // --- Engine integration: world-owned directional commands. ---

    fn bootstrap_pair(engine: &mut WorldEngine) {
        accepted_v4(
            engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![
                    float_fact("win-subject", "out-a", 100, 100),
                    float_fact("win-target", "out-a", 300, 100),
                ],
                None,
                None,
            ),
        );
    }

    fn accepted_v4_with_result(
        engine: &mut WorldEngine,
        report: &crate::world_report::WorldReportV4,
    ) -> (
        crate::world_report::WorldReplyV4,
        Option<CommandDisposition>,
    ) {
        let (outcome, settlements) = engine.handle_report(report, &[]);
        let reply = match outcome {
            crate::world_engine::WorldOutcome::Accepted(reply) => reply,
            other => panic!("expected accepted report, got {other:?}"),
        };
        let result = settlements.into_iter().next().map(|s| s.disposition);
        (reply, result)
    }

    fn directional(
        engine: &mut WorldEngine,
        seq: u64,
        command: WorldCommand,
    ) -> (
        crate::world_report::WorldReplyV4,
        Option<CommandDisposition>,
    ) {
        accepted_v4_with_result(
            engine,
            &report_v4(
                seq,
                seq,
                vec![screen("out-a", 0)],
                vec![
                    float_fact("win-subject", "out-a", 100, 100),
                    float_fact("win-target", "out-a", 300, 100),
                ],
                Some(10 + seq),
                Some(command),
            ),
        )
    }

    #[test]
    fn float_focus_hit_emits_effect_and_applied_result() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        bootstrap_pair(&mut engine);
        let (reply, result) = directional(
            &mut engine,
            2,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-applied")
        );
        let target = match &result {
            Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                target, ..
            }))) => target.clone(),
            other => panic!("directional result, got {other:?}"),
        };
        assert_eq!(target, Some(WindowId("win-target".to_owned())));
        let request = reply
            .focus_request
            .as_ref()
            .expect("explicit focus request");
        assert_eq!(
            request
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            "win-target"
        );
        assert_eq!(request.id, format!("focus-{}", reply.state_revision));
        assert_eq!(request.issued_revision, reply.state_revision);
        assert_eq!(
            request.cause,
            crate::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(request.cmd_seq, Some(12));
        assert_eq!(request.after_shown, None);
    }

    #[test]
    fn float_focus_miss_retains_and_float_move_authorizes_bounded_half() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        bootstrap_pair(&mut engine);
        // Left of the leftmost float: no candidate, focus retains.
        let (_reply, result) = directional(
            &mut engine,
            2,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-retained")
        );
        // Right half-snap authorizes the bounded half in work-area
        // space; the adapter applies it exactly once.
        let (_reply, result) = directional(
            &mut engine,
            3,
            WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId(
                    "win-subject".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            },
        );
        let half = match &result {
            Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                outcome,
                rect,
                ..
            }))) => {
                assert_eq!(outcome.as_str(), "move-float-applied");
                rect.expect("authorized half")
            }
            other => panic!("directional result, got {other:?}"),
        };
        assert_eq!(half, rect(404, 8, 388, 544));
    }

    #[test]
    fn automatic_float_and_fullscreen_fences_refuse_without_mutation() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        accepted_v4(
            &mut engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        hints: Some(WindowSizeHints {
                            min_w: Some(40),
                            min_h: Some(90),
                            max_w: Some(40),
                            max_h: Some(90),
                        }),
                        ..fact("win-auto", "out-a", 100)
                    },
                    WindowFact {
                        fullscreen: Some(true),
                        transient: Some(true),
                        ..fact("win-full", "out-a", 300)
                    },
                ],
                None,
                None,
            ),
        );
        let mut report2 = |seq: u64, command: WorldCommand| {
            accepted_v4_with_result(
                &mut engine,
                &report_v4(
                    seq,
                    seq,
                    vec![screen("out-a", 0)],
                    vec![
                        WindowFact {
                            hints: Some(WindowSizeHints {
                                min_w: Some(40),
                                min_h: Some(90),
                                max_w: Some(40),
                                max_h: Some(90),
                            }),
                            ..fact("win-auto", "out-a", 100)
                        },
                        WindowFact {
                            fullscreen: Some(true),
                            transient: Some(true),
                            ..fact("win-full", "out-a", 300)
                        },
                    ],
                    Some(10 + seq),
                    Some(command),
                ),
            )
        };
        let (_reply, result) = report2(
            2,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-auto".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-refused-floating")
        );
        let (_reply, result) = report2(
            3,
            WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-auto".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("move-refused-floating")
        );
        // Fullscreen refuses the move but leaves focus to the float
        // lattice: from the rightmost float there is no target, so
        // focus retains instead of refusing.
        let (_reply, result) = report2(
            4,
            WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-full".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::default(),
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("move-refused-fullscreen")
        );
        let (_reply, result) = report2(
            5,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-full".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            },
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-retained")
        );
    }

    #[test]
    fn float_candidates_keep_retained_maximized_overlays() {
        // Overlay parity with the retired adapter leg: retained maximized
        // floats/stickies (never eligible-observed) stay focus targets.
        // The adapter projects them as staged carriers with the maximized
        // flag; the core must not drop them from the candidate set.
        let mut maximized_float = float_carrier("max-float", "out-a", "ws-1", 30, 30);
        maximized_float.maximized = true;
        let mut maximized_sticky = float_carrier("max-sticky", "out-a", "ws-9", 10, 10);
        maximized_sticky.sticky = true;
        maximized_sticky.maximized = true;
        let fullscreen_float = WindowFact {
            fullscreen: Some(true),
            transient: Some(true),
            ..fact("win-full", "out-a", 100)
        };
        let _ = fullscreen_float;
        let staged = vec![
            maximized_sticky,
            maximized_float,
            float_carrier("float-a", "out-a", "ws-1", 20, 20),
        ];
        let mut homing = BTreeMap::new();
        for (id, ws) in [
            ("max-sticky", "ws-9"),
            ("max-float", "ws-1"),
            ("float-a", "ws-1"),
            ("subject", "ws-1"),
        ] {
            homing.insert(
                WindowId(id.to_owned()),
                DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: crate::directional::WorkspaceId(ws.to_owned()),
                },
            );
        }
        let candidates = float_focus_candidates(
            &staged,
            &homing,
            &WindowId("subject".to_owned()),
            &OutputId("out-a".to_owned()),
            "ws-1",
        );
        let tokens: Vec<&str> = candidates.iter().map(|c| c.token.0.as_str()).collect();
        // Sticky overlay qualifies output-wide; the maximized ordinary
        // float keeps its strict domain seat alongside ordinary floats.
        assert_eq!(tokens, vec!["max-sticky", "max-float", "float-a"]);
    }

    #[test]
    fn sticky_half_snap_authorized_through_retained_lane() {
        // Sticky half-snaps ride the same uniform retained float-placement
        // lane: the authorized half publishes under the stable command
        // identity with the desire as its proof-to-come. Ordinary
        // unsolicited sticky frame writes stay prohibited: rows without a
        // `frame_operation` token authorize nothing.
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        accepted_v4(
            &mut engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-sticky", "out-a", 100)
                    },
                    float_fact("win-target", "out-a", 300, 100),
                ],
                None,
                None,
            ),
        );
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_v4(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-sticky", "out-a", 100)
                    },
                    float_fact("win-target", "out-a", 300, 100),
                ],
                Some(11),
                Some(WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId(
                        "win-sticky".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                    same_axis: crate::directional::SameAxisMove::default(),
                }),
            ),
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("move-float-applied")
        );
        let half = match &result {
            Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                rect, ..
            }))) => *rect,
            other => panic!("directional result, got {other:?}"),
        };
        assert_eq!(half, Some(rect(404, 8, 388, 544)));
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-sticky")
            .expect("window keeps a row");
        assert_eq!(row.frame_operation.as_deref(), Some("op-11"));
        assert_eq!(row.effective_frame, half);
        // Legacy pinned the command-result encoding on the canonical wire;
        // v4 has no full-reply canonical encoder in core (wire encoding
        // lives in the protocol crate), so the port rests on the typed
        // outcome/rect/token assertions above.
    }

    #[test]
    fn native_pinned_tiled_subject_uses_tiled_focus_path() {
        // Focus only: a native GNOME pin (sticky fact alone, no float
        // origin) keeps the window a tile, so directional focus runs
        // the tiled leg, never the float lattice reserved for actual
        // floats (including OmniTiler-pinned semantic-sticky floats,
        // which classify floating=true). Move treats sticky as a float subject.
        let pinned_fact = || WindowFact {
            sticky: Some(true),
            ..fact("win-pin", "out-a", 100)
        };
        let plain_fact = || fact("win-b", "out-a", 300);

        // Focus: the neighbouring tile wins through the tiled leg.
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        accepted_v4(
            &mut engine,
            &report_full_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![pinned_fact(), plain_fact()],
                Vec::new(),
                "win-pin",
                None,
                None,
            ),
        );
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_full_v4(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![pinned_fact(), plain_fact()],
                Vec::new(),
                "win-pin",
                Some(12),
                Some(WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-pin".to_owned(),
                    )),
                    direction: crate::directional::Direction::Left,
                }),
            ),
        );
        assert_ne!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-applied")
        );
        assert_ne!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-retained")
        );
        let request = reply
            .focus_request
            .as_ref()
            .expect("tiled focus emits a focus request");
        assert_eq!(
            request.target,
            crate::world_report::FocusTarget::Window(WindowId("win-b".to_owned()))
        );
    }

    #[test]
    fn native_pinned_tile_move_takes_float_half_snap_path() {
        // Move treats sticky as a float subject, so a native pin alone
        // takes the float half-snap path instead of swapping tile frames.
        let mut automatic_pinned = carrier("win-pin", "out-a", "ws-1", 0, 0);
        automatic_pinned.sticky = true;
        automatic_pinned.fixed_auto = true;
        // The automatic float guard refuses move but not focus for this tile.
        assert_eq!(
            early_verdict(
                &automatic_pinned,
                crate::world_report::TilingMode::Tiled,
                true
            ),
            Some(DirectionalVerdict::Refused {
                outcome: DirectionalOutcome::MoveRefusedFloating,
                cause: None,
            })
        );
        assert_eq!(
            early_verdict(
                &automatic_pinned,
                crate::world_report::TilingMode::Tiled,
                false
            ),
            None
        );

        let pinned_fact = || WindowFact {
            sticky: Some(true),
            ..fact("win-pin", "out-a", 100)
        };
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let first = accepted_v4(
            &mut engine,
            &report_full_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![pinned_fact(), fact("win-b", "out-a", 300)],
                Vec::new(),
                "win-pin",
                None,
                None,
            ),
        );
        let frame_of = |reply: &crate::world_report::WorldReplyV4, id: &str| {
            reply
                .windows
                .iter()
                .find(|row| row.lifetime.0 == id)
                .unwrap_or_else(|| panic!("window {id} keeps a row"))
                .effective_frame
        };
        let pin_before = frame_of(&first, "win-pin");
        let b_before = frame_of(&first, "win-b");
        assert_ne!(pin_before, b_before, "bootstrap tiles them apart");
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_full_v4(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![pinned_fact(), fact("win-b", "out-a", 300)],
                Vec::new(),
                "win-pin",
                Some(12),
                Some(WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId(
                        "win-pin".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                    same_axis: crate::directional::SameAxisMove::default(),
                }),
            ),
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("move-float-applied")
        );
        let half = match &result {
            Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                rect, ..
            }))) => *rect,
            other => panic!("directional result, got {other:?}"),
        };
        assert_eq!(half, Some(rect(404, 8, 388, 544)));
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-pin")
            .expect("window keeps a row");
        // The half-snap verdict applies, but the tiled row has no
        // frame_operation token and both tiles keep their frames.
        assert_eq!(row.frame_operation, None);
        assert_eq!(row.effective_frame, pin_before);
        assert_eq!(frame_of(&reply, "win-b"), b_before);
    }

    #[test]
    fn sticky_subject_routes_in_displayed_view_end_to_end() {
        // Sticky homed on one workspace but shown on another routes the
        // directional policy in the displayed (current) view: candidates
        // come from the displayed workspace, never the home one.
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let first = accepted_v4(
            &mut engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-s", "out-a", 100)
                    },
                    float_fact("win-old", "out-a", 50, 100),
                ],
                None,
                None,
            ),
        );
        let mut ids: Vec<String> = first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .collect();
        ids.sort();
        assert_eq!(ids.len(), 2, "bootstrap seeds head plus trailing");
        let (head, spare) = (ids[0].clone(), ids[1].clone());
        // Switch the displayed view to the spare workspace. Legacy echoed
        // the post-switch view (`("out-a", spare)`); v4 has no views lane,
        // so the port sends an empty lane: the SelectWorkspace command
        // below carries the target and must drive the switch alone.
        accepted_v4(
            &mut engine,
            &report_full_v4(
                2,
                2,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-s", "out-a", 100)
                    },
                    float_fact("win-old", "out-a", 50, 100),
                ],
                Vec::new(),
                "",
                Some(11),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-a".to_owned()),
                    workspace: crate::directional::WorkspaceId(spare.clone()),
                }),
            ),
        );
        // A newcomer floats on the displayed spare; the home-workspace
        // float stays behind. Focusing right from the sticky subject must
        // resolve the displayed newcomer, never the home float.
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_full_v4(
                3,
                3,
                vec![screen("out-a", 0)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-s", "out-a", 100)
                    },
                    float_fact("win-old", "out-a", 50, 100),
                    float_fact("win-new", "out-a", 300, 100),
                ],
                // Same empty views lane: the switch above must have stuck
                // through the command alone for the displayed newcomer to
                // resolve below.
                Vec::new(),
                "",
                Some(12),
                Some(WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-s".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                }),
            ),
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-applied"),
            "sticky routes in displayed {spare}, not home {head}"
        );
        let target = match &result {
            Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                target, ..
            }))) => target.clone(),
            other => panic!("directional result, got {other:?}"),
        };
        assert_eq!(target, Some(WindowId("win-new".to_owned())));
        let request = reply
            .focus_request
            .as_ref()
            .expect("explicit focus request");
        assert_eq!(
            request.target,
            crate::world_report::FocusTarget::Window(WindowId("win-new".to_owned()))
        );
        assert_eq!(request.id, format!("focus-{}", reply.state_revision));
        assert_eq!(request.issued_revision, reply.state_revision);
        assert_eq!(
            request.cause,
            crate::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(request.cmd_seq, Some(12));
        assert_eq!(request.after_shown, None);
    }

    #[test]
    fn tiled_move_keeps_focus_on_mover_through_one_effect() {
        // Tiled directional moves stay world-owned with a single spent
        // follow-focus effect on the mover: the adapter verifies the
        // foreground for its snap chain and never actuates twice.
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        accepted_v4(
            &mut engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 900)],
                None,
                None,
            ),
        );
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_v4(
                2,
                2,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 900)],
                Some(11),
                Some(WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    direction: crate::directional::Direction::Right,
                    same_axis: crate::directional::SameAxisMove::default(),
                }),
            ),
        );
        // Tiled success carries no result: the transfer plus the single
        // follow-focus effect ARE the outcome.
        assert!(
            matches!(result, Some(CommandDisposition::Executed(None))),
            "tiled success carries no result, got {:?}",
            result
        );
        assert!(
            reply
                .transfers
                .iter()
                .any(|transfer| transfer.target_output.0 == "out-b"),
            "cross-output move retains a transfer, got {:?}",
            reply.transfers
        );
        let request = reply
            .focus_request
            .as_ref()
            .expect("explicit focus request");
        assert_eq!(
            request.target,
            crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
        );
        assert_eq!(request.id, format!("focus-{}", reply.state_revision));
        assert_eq!(request.issued_revision, reply.state_revision);
        assert_eq!(
            request.cause,
            crate::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(request.cmd_seq, Some(11));
    }

    #[test]
    fn cross_output_floats_never_match_and_tiled_paths_stay_world_owned() {
        // Physical output vs membership home preserved: a sticky on
        // out-a never matches a float homed on out-b.
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        accepted_v4(
            &mut engine,
            &report_v4(
                1,
                1,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-sticky", "out-a", 100)
                    },
                    float_fact("win-far", "out-b", 900, 100),
                ],
                None,
                None,
            ),
        );
        let (_reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_v4(
                2,
                2,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-sticky", "out-a", 100)
                    },
                    float_fact("win-far", "out-b", 900, 100),
                ],
                Some(11),
                Some(WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-sticky".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                }),
            ),
        );
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-retained")
        );
        // Unknown windows refuse stale with the preserved cause and no
        // mutation: no continuation on stale lifetime evidence, one shared
        // vocabulary instead of a bare rejection.
        let (reply, result) = accepted_v4_with_result(
            &mut engine,
            &report_v4(
                3,
                3,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![
                    WindowFact {
                        sticky: Some(true),
                        transient: Some(true),
                        ..fact("win-sticky", "out-a", 100)
                    },
                    float_fact("win-far", "out-b", 900, 100),
                ],
                Some(12),
                Some(WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-gone".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                }),
            ),
        );
        assert!(reply.focus_request.is_none());
        assert_eq!(
            outcome_str(result.as_ref().expect("directional disposition")),
            Some("focus-float-refused-stale")
        );
        assert_eq!(
            match &result {
                Some(CommandDisposition::Executed(Some(CommandResult::Directional {
                    cause,
                    ..
                }))) => cause.clone(),
                _ => None,
            },
            Some("unknown-window".to_owned())
        );
    }
}
