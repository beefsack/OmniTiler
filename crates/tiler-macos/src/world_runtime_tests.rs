//! World-runtime unit tests (offline): command mapping covers every
//! supported tiling action plus exactly the armed select subset;
//! refusal vocabulary, geometry convergence, minimized homing/close
//! paths, and honest completion outcomes. No live AX, no threads.

use std::collections::BTreeMap;
use std::sync::Arc;

use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::session::DomainKey;

use crate::runtime::{InputSemanticAction, NativeContext, ObservedWindow, window_id};
use crate::runtime_core::{RetainedApp, RetainedCore, RosterEntry};
use crate::runtime_thread::{EngineJob, Inbox};
use crate::runtime_types::{
    AxCompletion, CreationWitness, NativeDomain, NativePublication, PHASE1_GAP, PHASE1_OUTER_GAP,
    ScopedBackendSnapshot,
};
use crate::world_command_map::*;
use crate::world_runtime::*;

fn retained_with_window(pid: u32, wid: u32, domain: &DomainKey) -> RetainedCore {
    let mut retained = RetainedCore::default();
    retained.apps.insert(
        pid,
        RetainedApp {
            generation: 1,
            seq_last: 1,
            cmd_counter: 0,
            windows: vec![ObservedWindow {
                wid,
                x: 0,
                y: 0,
                w: 100,
                h: 100,
                floating: false,
                fullscreen: false,
                hints: tiler_core::size_hints::WindowSizeHints::none(),
            }],
            focused_wid: Some(wid),
            roster: std::collections::BTreeMap::new(),
            roster_incomplete: false,
            roster_cause: String::new(),
        },
    );
    retained
        .window_domains
        .insert(window_id(pid, wid), domain.clone());
    retained
}

fn domain_key() -> DomainKey {
    DomainKey {
        output: OutputId("macos-display-1".to_owned()),
        workspace: WorkspaceId("space-11".to_owned()),
    }
}

#[test]
fn select_commands_cover_exactly_the_armed_subset() {
    use crate::workspace_input::{is_armed_select, workspace_unsupported_outcome};
    let output = OutputId("macos-display-1".to_owned());
    // Every armed select maps to a planner-owned select command. Numbered
    // selects ride positional indices over the adopted ring (core resolves
    // them against native Desktop order); relative and previous keep
    // their shared core semantics.
    for action in [
        InputSemanticAction::WorkspaceSelect { index: 0 },
        InputSemanticAction::WorkspaceSelect { index: 1 },
        InputSemanticAction::WorkspaceSelect { index: 9 },
        InputSemanticAction::WorkspaceRelative { prev: true },
        InputSemanticAction::WorkspaceRelative { prev: false },
        InputSemanticAction::WorkspacePrevious,
    ] {
        assert!(is_armed_select(&action), "{action:?} is armed");
        assert!(
            select_command(&action, Some(output.clone())).is_some(),
            "{action:?} has a planner route"
        );
    }
    // Numbered send-follow 0..9 plus numbered stays 1..9 dispatch (never
    // the select route) with a planner-owned send route; trailing
    // stay-0, relative sends/stays, and outputs
    // have no dispatch route beyond their honest refusal. Trailing
    // select-0 dispatches through the select route.
    for index in 0..=9u8 {
        let action = InputSemanticAction::WorkspaceSend {
            index,
            follow: true,
        };
        assert_eq!(
            workspace_unsupported_outcome(&action),
            None,
            "{action:?} dispatches"
        );
        assert!(
            select_command(&action, Some(output.clone())).is_none(),
            "{action:?} never selects"
        );
        if index == 0 {
            assert!(
                send_command(&action, "4242_7", output.clone()).is_some(),
                "{action:?} has the product trailing send route"
            );
        } else {
            assert!(
                send_command(&action, "4242_7", output.clone()).is_some(),
                "{action:?} has the product send route"
            );
        }
    }
    for index in 1..=9u8 {
        let stay = InputSemanticAction::WorkspaceSend {
            index,
            follow: false,
        };
        assert_eq!(
            workspace_unsupported_outcome(&stay),
            None,
            "{stay:?} dispatches (armed, bindable unbound)"
        );
        assert!(
            select_command(&stay, Some(output.clone())).is_none(),
            "{stay:?} never selects"
        );
        assert!(
            send_command(&stay, "4242_7", output.clone()).is_some(),
            "{stay:?} has the product send route"
        );
    }
    // Trailing select-0 dispatches through the planner-owned select route.
    assert_eq!(
        workspace_unsupported_outcome(&InputSemanticAction::WorkspaceSelect { index: 0 }),
        None,
        "select-0 dispatches"
    );
    assert!(
        select_command(
            &InputSemanticAction::WorkspaceSelect { index: 0 },
            Some(output.clone())
        )
        .is_some(),
        "select-0 has the planner trailing route"
    );
    for action in [
        InputSemanticAction::WorkspaceSend {
            index: 0,
            follow: false,
        },
        InputSemanticAction::WorkspaceSendRelative {
            prev: true,
            follow: false,
        },
        InputSemanticAction::WorkspaceOutput {
            direction: crate::runtime_types::InputDirection::Left,
            follow: true,
        },
    ] {
        assert!(workspace_unsupported_outcome(&action).is_some());
        assert!(
            select_command(&action, Some(output.clone())).is_none(),
            "{action:?} stays refused"
        );
        assert!(
            send_command(&action, "4242_7", output.clone()).is_none(),
            "{action:?} stays refused"
        );
    }
}

#[test]
fn operation_commands_cover_every_supported_tiling_action() {
    let mut retained = RetainedCore::default();
    for (action, op) in [
        (
            InputSemanticAction::FocusStep {
                direction: crate::runtime_types::InputDirection::Left,
            },
            OP_FOCUS,
        ),
        (
            InputSemanticAction::MoveStep {
                direction: crate::runtime_types::InputDirection::Right,
            },
            OP_MOVE,
        ),
        (
            InputSemanticAction::ResizeStep {
                direction: crate::runtime_types::InputDirection::Right,
                mode: tiler_core::contract::ResizeMode::Outwards,
            },
            OP_RESIZE,
        ),
        (InputSemanticAction::ToggleFloat, OP_TOGGLE_FLOAT),
        (
            InputSemanticAction::ToggleOrientation,
            OP_TOGGLE_ORIENTATION,
        ),
        (InputSemanticAction::ToggleMaximize, OP_TOGGLE_MAXIMIZE),
    ] {
        let (command, token) = operation_command(&action, &mut retained)
            .unwrap_or_else(|| panic!("{action:?} has an operation route"));
        assert_eq!(token, op);
        assert!(
            tiler_core::world_report::valid_command(&command),
            "{action:?} carries a valid world command"
        );
        // Every operation shape names the execution-time core subject; no
        // observed foreground is substituted adapter-side.
        match &command {
            tiler_core::world_report::WorldCommand::FocusDirectional {
                window: tiler_core::world_report::FocusDirectionalSubject::CurrentFocus,
                ..
            }
            | tiler_core::world_report::WorldCommand::MoveDirectional {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
                ..
            }
            | tiler_core::world_report::WorldCommand::Operation(
                tiler_core::boundary::CoreCommand::Resize {
                    window: tiler_core::directional::WindowSubject::CurrentFocus,
                    ..
                }
                | tiler_core::boundary::CoreCommand::ToggleFloat {
                    window: tiler_core::directional::WindowSubject::CurrentFocus,
                    ..
                }
                | tiler_core::boundary::CoreCommand::ToggleOrientation {
                    window: tiler_core::directional::WindowSubject::CurrentFocus,
                },
            ) => {}
            tiler_core::world_report::WorldCommand::ToggleMaximize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            } => {}
            other => panic!("{action:?} must carry the current-focus subject, got {other:?}"),
        }
    }
    // Neutral current-workspace tiling toggle: the implicit active
    // command names neither output nor workspace; core resolves the
    // shown workspace on its active display and flips it at execution.
    // Full focus-state coverage lives in
    // `workspace_tiling_shortcut_sends_active_tiling_regardless_of_focus`.
    let mut toggle_retained = retained_with_window(4242, 7, &domain_key());
    toggle_retained.observed_focus = Some(WindowId(window_id(4242, 7)));
    let (command, token) = operation_command(
        &InputSemanticAction::ToggleWorkspaceTiling,
        &mut toggle_retained,
    )
    .expect("workspace toggle has an operation route");
    assert_eq!(token, OP_TOGGLE_WORKSPACE_TILING);
    assert_eq!(
        command,
        tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling
    );
    assert!(
        tiler_core::world_report::valid_command(&command),
        "toggle carries a valid world command"
    );
    // Workspace actions never ride the operation route (planner-owned
    // selects or refusals only).
    for action in [
        InputSemanticAction::WorkspaceSelect { index: 2 },
        InputSemanticAction::WorkspaceSend {
            index: 2,
            follow: true,
        },
        InputSemanticAction::WorkspacePrevious,
    ] {
        assert!(
            operation_command(&action, &mut retained).is_none(),
            "{action:?} is never an operation"
        );
    }
}

#[test]
fn workspace_tiling_shortcut_sends_active_tiling_regardless_of_focus() {
    // Settled semantics: the shortcut toggles the workspace shown on
    // the core-active display. The adapter sends the implicit active
    // command (neither `out` nor `ws`) and never selects a target from
    // observed focus, so every focus state maps identically.
    let display1_key = domain_key();
    let display2_key = DomainKey {
        output: OutputId("macos-display-2".to_owned()),
        workspace: WorkspaceId("space-12".to_owned()),
    };
    let mut focus_display1 = retained_with_window(4242, 7, &display1_key);
    focus_display1.observed_focus = Some(WindowId(window_id(4242, 7)));
    let mut focus_display2 = retained_with_window(4242, 7, &display2_key);
    focus_display2.observed_focus = Some(WindowId(window_id(4242, 7)));
    let unmanaged_focus = RetainedCore {
        observed_focus: Some(WindowId(window_id(4242, 7))),
        ..RetainedCore::default()
    };
    for (label, mut retained) in [
        ("focus on display 1", focus_display1),
        ("focus on display 2", focus_display2),
        ("no focus", RetainedCore::default()),
        ("unmanaged focus", unmanaged_focus),
    ] {
        let (command, token) =
            operation_command(&InputSemanticAction::ToggleWorkspaceTiling, &mut retained)
                .unwrap_or_else(|| panic!("{label}: active toggle has an operation route"));
        assert_eq!(token, OP_TOGGLE_WORKSPACE_TILING, "{label}");
        assert_eq!(
            command,
            tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling,
            "{label}: neither out nor ws is named"
        );
        assert!(tiler_core::world_report::valid_command(&command), "{label}");
    }
    // Target selection is not the adapter's job on this route, so the
    // implicit command routes unconditionally and core refuses at
    // execution when nothing resolvable is shown.
    let mut retained = retained_with_window(4242, 7, &domain_key());
    retained.observed_focus = Some(WindowId(window_id(4242, 7)));
    let (command, _) =
        operation_command(&InputSemanticAction::ToggleWorkspaceTiling, &mut retained)
            .expect("active toggle routes without adapter-side target selection");
    assert_eq!(
        command,
        tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling
    );
}

#[test]
fn workspace_tiling_menu_toggle_sends_the_explicit_command() {
    // Menu/tray keeps its original explicit behaviour, split from the
    // shortcut: an equal-generation click forwards the indicator-only
    // action (never the shortcut action), generation drift still
    // refuses, and that action resolves through the explicit adapter
    // target selection to a command naming exactly one workspace.
    assert_eq!(
        crate::workspace_indicator::toggle_click_action(7, 7),
        Ok(InputSemanticAction::IndicatorToggleWorkspaceTiling)
    );
    assert!(crate::workspace_indicator::toggle_click_action(7, 8).is_err());
    let ctx = NativeContext {
        revision: 9,
        domains: vec![toggle_native_domain(11, true, true)],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    let bindings = [crate::pager::PagerWorkspaceBinding {
        output: "macos-display-1".to_owned(),
        workspace: "ws-11".to_owned(),
        native: Some("space-11".to_owned()),
    }];
    let mut retained = retained_with_window(4242, 7, &domain_key());
    retained.observed_focus = Some(WindowId(window_id(4242, 7)));
    let command = toggle_workspace_tiling_command(&retained, Some(&ctx), &bindings)
        .expect("focused current readable home resolves explicitly");
    assert_eq!(
        command,
        tiler_core::world_report::WorldCommand::ToggleWorkspaceTiling {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("ws-11".to_owned()),
        }
    );
    assert!(tiler_core::world_report::valid_command(&command));
    // The shortcut action never takes the explicit route and the menu
    // action never takes the active route.
    assert!(
        operation_command(
            &InputSemanticAction::IndicatorToggleWorkspaceTiling,
            &mut retained
        )
        .is_none(),
        "menu toggle is not an operation-route action"
    );
}

#[test]
fn workspace_tiling_menu_resolver_refuses_stale_hidden_and_unhomed_focus() {
    // Explicit menu resolution keeps its original honest refusals: a
    // focused home that is hidden, unhomed, or unbound never falls
    // through to another domain, and an ambiguous no-focus topology
    // (two current readable domains) never guesses.
    let bindings = [
        crate::pager::PagerWorkspaceBinding {
            output: "macos-display-1".to_owned(),
            workspace: "ws-11".to_owned(),
            native: Some("space-11".to_owned()),
        },
        crate::pager::PagerWorkspaceBinding {
            output: "macos-display-1".to_owned(),
            workspace: "ws-12".to_owned(),
            native: Some("space-12".to_owned()),
        },
    ];
    let mut retained = retained_with_window(4242, 7, &domain_key());
    retained.observed_focus = Some(WindowId(window_id(4242, 7)));
    let hidden_ctx = NativeContext {
        revision: 10,
        domains: vec![
            toggle_native_domain(11, false, true),
            toggle_native_domain(12, true, true),
        ],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        toggle_workspace_tiling_command(&retained, Some(&hidden_ctx), &bindings),
        None,
        "a hidden focused home never toggles another workspace"
    );
    let unhomed = RetainedCore {
        observed_focus: Some(WindowId(window_id(4242, 7))),
        ..RetainedCore::default()
    };
    let unique_ctx = NativeContext {
        revision: 9,
        domains: vec![toggle_native_domain(11, true, true)],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        toggle_workspace_tiling_command(&unhomed, Some(&unique_ctx), &bindings),
        None,
        "an unhomed focused window never borrows the fallback"
    );
    assert_eq!(
        toggle_workspace_tiling_command(&retained, Some(&unique_ctx), &[]),
        None,
        "an unbound focused home refuses"
    );
    let ambiguous_ctx = NativeContext {
        revision: 9,
        domains: vec![
            toggle_native_domain(11, true, true),
            toggle_native_domain(12, true, true),
        ],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    assert_eq!(
        toggle_workspace_tiling_command(&RetainedCore::default(), Some(&ambiguous_ctx), &bindings),
        None,
        "two current readable domains never guess"
    );
    // No focus with exactly one current readable domain still resolves.
    let command =
        toggle_workspace_tiling_command(&RetainedCore::default(), Some(&unique_ctx), &bindings)
            .expect("unique current readable domain resolves");
    assert_eq!(
        command,
        tiler_core::world_report::WorldCommand::ToggleWorkspaceTiling {
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("ws-11".to_owned()),
        }
    );
}

/// One native context carrying `spaces` on the test display, in order.
fn creation_receipt_ctx(revision: u64, spaces: &[u64]) -> NativeContext {
    NativeContext {
        revision,
        domains: spaces
            .iter()
            .enumerate()
            .map(|(index, space)| toggle_native_domain(*space, index == 0, true))
            .collect(),
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    }
}

/// Captured dispatch context paired with an explicit adapter publication.
fn creation_receipt_dispatch(
    ctx: &NativeContext,
    publication: NativePublication,
) -> DispatchContext {
    DispatchContext::captured(Arc::new(ctx.clone()), Some(publication))
}

/// Captured dispatch context under a fresh publication begun at `begun`,
/// returned with its identity for exact-supplier reuse.
fn creation_receipt_published(
    ctx: &NativeContext,
    begun: u64,
) -> (DispatchContext, NativePublication) {
    let publication = NativePublication::begun_at(begun);
    (creation_receipt_dispatch(ctx, publication), publication)
}

fn toggle_native_domain(space: u64, current: bool, readable: bool) -> NativeDomain {
    NativeDomain {
        cg_id: 1,
        uuid: None,
        output: OutputId("macos-display-1".to_owned()),
        workspace: WorkspaceId(format!("space-{space}")),
        space,
        current,
        readable,
        bounds: Rect {
            x: 0,
            y: 0,
            w: 1440,
            h: 900,
        },
        visible: Rect {
            x: 0,
            y: 25,
            w: 1440,
            h: 875,
        },
    }
}

#[test]
fn native_raw_plus_gap_converges_to_legacy_inset() {
    // Handover 1 proof: the world engine insets the reported raw
    // visible bounds by the carried outer gap exactly once — the same
    // arithmetic the retired adapter-side pre-inset applied
    // (`tile_domain_bounds`: shrink by the gap on every side, raw
    // fallback when the margin does not fit). Real displays converge;
    // only degenerate sub-margin areas diverge (world holds
    // constraint-clamp instead of tiling raw) — unreachable live.
    for (visible, expected) in [
        (
            Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            Rect {
                x: 8,
                y: 8,
                w: 1424,
                h: 884,
            },
        ),
        (
            Rect {
                x: 1440,
                y: 0,
                w: 1440,
                h: 900,
            },
            Rect {
                x: 1448,
                y: 8,
                w: 1424,
                h: 884,
            },
        ),
    ] {
        let world = tiler_core::geometry::inset_bounds(visible, PHASE1_OUTER_GAP)
            .expect("real work areas carry the margin");
        assert_eq!(world, expected, "single inset converges: {visible:?}");
    }
    // Degenerate areas document the divergence (never live).
    let tiny = Rect {
        x: 0,
        y: 0,
        w: 10,
        h: 900,
    };
    assert!(tiler_core::geometry::inset_bounds(tiny, PHASE1_OUTER_GAP).is_err());
}

#[test]
fn minimized_entries_home_through_last_known_domains() {
    use crate::classifier::ExcludeReason;
    let key = domain_key();
    let mut retained = retained_with_window(1001, 7, &key);
    retained.known_domains.insert(
        key.clone(),
        tiler_core::session::OutputDomain {
            id: key.output.clone(),
            workspace: key.workspace.clone(),
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            gap: PHASE1_GAP,
            adjacent: BTreeMap::new(),
        },
    );
    // A minimized exclusion with known homing becomes an entry.
    let snapshot = ScopedBackendSnapshot {
        windows: Vec::new(),
        focused_wid: None,
        focus_cg_owned: false,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta: Vec::new(),
        excluded: 1,
        excluded_reasons: vec![crate::runtime_types::ExcludedOmission {
            wid: 7,
            reason: ExcludeReason::Minimized,
        }],
        cg_complete: true,
        cg_owner_wids: vec![7],
        cg_alive: Vec::new(),
        revision: 3,
    };
    refresh_minimized(&mut retained, 1001, &snapshot);
    assert_eq!(minimized_entries(&retained).len(), 1);
    // Live again: the entry drops (never double-rides membership).
    let mut live = snapshot.clone();
    live.windows = retained.apps[&1001].windows.clone();
    live.excluded = 0;
    live.excluded_reasons.clear();
    refresh_minimized(&mut retained, 1001, &live);
    assert!(minimized_entries(&retained).is_empty());
}

#[test]
fn minimized_close_in_app_and_at_terminate_ride_explicit_closes() {
    use crate::classifier::ExcludeReason;
    use crate::runtime_types::ExcludedOmission;
    let key = domain_key();
    let mut retained = retained_with_window(1001, 7, &key);
    retained.known_domains.insert(
        key.clone(),
        tiler_core::session::OutputDomain {
            id: key.output.clone(),
            workspace: key.workspace.clone(),
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            gap: PHASE1_GAP,
            adjacent: BTreeMap::new(),
        },
    );
    let minimized_snapshot = || ScopedBackendSnapshot {
        windows: Vec::new(),
        focused_wid: None,
        focus_cg_owned: false,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta: Vec::new(),
        excluded: 1,
        excluded_reasons: vec![ExcludedOmission {
            wid: 7,
            reason: ExcludeReason::Minimized,
        }],
        cg_complete: true,
        cg_owner_wids: vec![7],
        cg_alive: Vec::new(),
        revision: 3,
    };
    refresh_minimized(&mut retained, 1001, &minimized_snapshot());
    assert_eq!(minimized_entries(&retained).len(), 1);
    // Closed in-app (absent from members AND exclusions): the entry
    // drops instead of leaking a hold for a dead window.
    let mut closed_snap = minimized_snapshot();
    closed_snap.excluded = 0;
    closed_snap.excluded_reasons.clear();
    refresh_minimized(&mut retained, 1001, &closed_snap);
    assert!(minimized_entries(&retained).is_empty());
    // Terminate with a live minimized entry: it rides the explicit
    // close map under its entry homing (recreate, then terminate).
    refresh_minimized(&mut retained, 1001, &minimized_snapshot());
    let flat: Vec<WindowId> = retained
        .minimized
        .values()
        .map(|entry| entry.window.clone())
        .collect();
    assert!(
        flat.contains(&WindowId("1001_7".to_owned())),
        "minimized terminate closes explicitly"
    );
}

#[test]
fn completion_setters_never_claim_arrival() {
    use tiler_core::world_report::FrameSetter;
    // Only a reported success stages `Accepted` (arrival is never claimed
    // here); partial writes and timeouts are ambiguous (`Threw`, never
    // blindly repeated); proven failures are explicit refusals.
    assert_eq!(
        completion_setter(&AxCompletion::Applied {
            elapsed_ms: 3,
            readback_xywh: None
        }),
        FrameSetter::Accepted
    );
    assert_eq!(
        completion_setter(&AxCompletion::PartialApplied {
            elapsed_ms: 3,
            size_first_applied: true,
            position_applied: false,
            size_applied: true,
            readback_xywh: None,
            readback_unreadable: false,
        }),
        FrameSetter::Threw
    );
    assert_eq!(
        completion_setter(&AxCompletion::Failed {
            reason: "refused".to_owned()
        }),
        FrameSetter::Refused
    );
    // A pre-call fence maps like a refusal but is short-circuited by the
    // staging path, so it never becomes a row.
    assert_eq!(
        completion_setter(&AxCompletion::FencedNoCall {
            reason: "fence refused".to_owned()
        }),
        FrameSetter::Refused
    );
    assert_eq!(
        completion_setter(&AxCompletion::Timeout { timeout_ms: 50 }),
        FrameSetter::Threw
    );
    // The immediate post-write readback rides both settled and partial
    // completions; a genuinely unreadable one reports none, never guessed.
    assert_eq!(
        completion_readback(&AxCompletion::PartialApplied {
            elapsed_ms: 3,
            size_first_applied: true,
            position_applied: true,
            size_applied: true,
            readback_xywh: Some((1, 2, 30, 40)),
            readback_unreadable: false,
        }),
        Some(tiler_core::geometry::Rect {
            x: 1,
            y: 2,
            w: 30,
            h: 40
        })
    );
    assert_eq!(
        completion_readback(&AxCompletion::Applied {
            elapsed_ms: 3,
            readback_xywh: Some((1, 2, 30, 40))
        }),
        Some(tiler_core::geometry::Rect {
            x: 1,
            y: 2,
            w: 30,
            h: 40
        })
    );
    assert_eq!(
        completion_readback(&AxCompletion::Applied {
            elapsed_ms: 3,
            readback_xywh: None
        }),
        None
    );
    // A non-carriable AppKit readback (outside the wire rectangle) rides
    // as unreadable: the staging choke point must never emit a rect the
    // report validator would reject.
    assert_eq!(
        completion_readback(&AxCompletion::Applied {
            elapsed_ms: 3,
            readback_xywh: Some((0, 0, 0, 40))
        }),
        None,
        "a non-carriable readback is unreadable, never clamped"
    );
}

#[test]
fn select_output_prefers_focus_home_then_first_current() {
    let key = domain_key();
    let retained = retained_with_window(1001, 7, &key);
    let ctx = NativeContext {
        revision: 1,
        domains: vec![NativeDomain {
            cg_id: 1,
            uuid: None,
            output: key.output.clone(),
            workspace: key.workspace.clone(),
            space: 11,
            current: true,
            readable: true,
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            visible: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
        }],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    // No observed focus yet: first current output.
    let mut unfocused = retained;
    unfocused.observed_focus = None;
    assert_eq!(select_output(&unfocused, &ctx), Some(key.output.clone()));
}

#[test]
fn ordinary_frame_traffic_never_occupies_placement_correlation() {
    use std::sync::Arc;

    use crate::focus_route::FocusRoute;
    use crate::world_sequencer::ObservationClock;
    // Placement rows (explicit `frame_operation` tokens) settle one-shot
    // core tokens, so they keep their own correlation space: ordinary
    // layout traffic correlates in the separate layout lane and must
    // neither insert into nor evict that space.
    let mut session = WorldSession::new(
        false,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    track_write(
        &mut session,
        1001,
        1,
        "1001_1",
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
        Some("op-7"),
    );
    for cmd in 2..=5_000u64 {
        track_layout_write(
            &mut session,
            1001,
            cmd,
            "1001_2",
            tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            },
        );
    }
    assert!(
        session.pending_layout_writes.len() <= FRAME_CORRELATION_CAP,
        "the layout lane is bounded independently"
    );
    // The lone placement entry survives unbounded ordinary traffic. The
    // retained app generation fences stale completions: the live
    // generation stages, a relaunched PID drops.
    let retained = retained_with_window(1001, 7, &domain_key());
    let attempt_ms = Some(crate::input_eligibility::now_ms());
    assert!(
        stage_write_feedback(
            &mut session,
            &retained,
            1001,
            1,
            1,
            &AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None
            },
            attempt_ms,
        ),
        "placement feedback stages from proven completion"
    );
    assert_eq!(
        session.pending_frames["1001_1"].purpose,
        tiler_core::world_report::FramePurpose::FloatPlacement {
            operation_id: "op-7".to_owned(),
            prewrite: None,
        },
        "placement lane keeps the token purpose"
    );
    // Unknown completions stage nothing (never false success).
    assert!(
        !stage_write_feedback(
            &mut session,
            &retained,
            1001,
            1,
            9_999,
            &AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None
            },
            attempt_ms,
        ),
        "unknown commands leave no correlation behind"
    );
    // Stale generations drop even with a live correlation entry: a
    // relaunched PID never settles under an old command.
    track_write(
        &mut session,
        1001,
        77,
        "1001_7",
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
        Some("op-8"),
    );
    assert!(
        !stage_write_feedback(
            &mut session,
            &retained,
            1001,
            2,
            77,
            &AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None
            },
            attempt_ms,
        ),
        "stale generation drops without staging"
    );
}

#[test]
fn raw_attempt_staging_drops_unknown_operations_without_evidence() {
    use tiler_core::world_report::FrameSetter;

    use std::sync::Arc;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;

    // Staging resolves retained transfer targets by operation identity:
    // unknown operations (forged, retired, or never issued) drop without
    // evidence — never fabricated rows, never guessed targets.
    let mut session = WorldSession::new(
        false,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    session.stage_view_attempt(
        "op-404",
        Some(&OutputId("missing-output".to_owned())),
        FrameSetter::Accepted,
        None,
        None,
        None,
        None,
    );
    session.stage_member_attempt("op-404", FrameSetter::Accepted, None, Some(12));
    let retained = RetainedCore::default();
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert!(
        report.view_attempts.is_empty() && report.member_attempts.is_empty(),
        "unknown operations stage no raw evidence"
    );
}

/// One genuine terminal view receipt as the drain owner stages it into
/// the shared slot: exact operation/output/target plus typed reads.
fn terminal_view_receipt(
    operation: &str,
    disposition: tiler_core::world_report::FrameSetter,
) -> tiler_core::world_report::ViewAttempt {
    use tiler_core::world_report::{ViewAttempt, ViewRef};
    let output = OutputId("macos-display-1".to_owned());
    let native = |sid: &str| {
        Some(ViewRef::Native {
            output: output.clone(),
            workspace: tiler_core::ids::NativeWorkspaceId::parse(sid).expect("valid native id"),
        })
    };
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: output.clone(),
        target_workspace: "space-12".to_owned(),
        disposition,
        pre: native("space-11"),
        post: native("space-12"),
        baseline: native("space-11"),
        attempt_ms: 0,
        post_member: None,
    }
}

#[test]
fn held_view_receipt_survives_rejection_no_context_and_rebuilds_until_released() {
    use std::sync::Arc;

    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::world_sequencer::ObservationClock;

    let mut session = WorldSession::new(
        false,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let receipt = terminal_view_receipt("op-7", FrameSetter::Accepted);
    session.adopt_view_receipt(receipt.clone());
    // A legacy pending row for another operation keeps drain-once
    // semantics alongside the durable lane.
    let legacy = terminal_view_receipt("op-8", FrameSetter::Refused);
    session.pending_views.insert(
        (legacy.operation_id.clone(), legacy.target_output.clone()),
        legacy.clone(),
    );
    let retained = RetainedCore::default();
    // First build carries both rows (held wins its pair, legacy drains).
    let first = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert!(first.view_attempts.contains(&receipt));
    assert!(first.view_attempts.contains(&legacy));
    // No ack (the first report was rejected/replayed core-side): the
    // no-context build refuses without draining anything durable.
    let empty_ctx = crate::runtime::NativeContext {
        revision: 0,
        domains: Vec::new(),
        skipped: Vec::new(),
        detached_spaces: BTreeMap::new(),
    };
    assert!(
        build_dispatch_report(
            &mut session,
            &retained,
            &DispatchContext::native(Arc::new(empty_ctx)),
            &[],
            2,
            2,
            None,
            None,
            None,
            "req-2",
        )
        .is_none(),
        "empty context builds no report"
    );
    // Rebuild carries the exact held receipt again; the legacy row is
    // gone (drain-once), proving durability is the held lane's alone.
    let second = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::Synthetic,
        &[],
        3,
        3,
        None,
        None,
        None,
        "req-3",
    )
    .expect("synthetic report builds");
    assert_eq!(second.view_attempts, vec![receipt.clone()]);
    // Only the exact held row releases: a differing row for the same
    // pair stays held.
    let differing = terminal_view_receipt("op-7", FrameSetter::Threw);
    assert!(!session.release_view_receipt(&differing));
    assert!(session.release_view_receipt(&receipt));
    let third = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::Synthetic,
        &[],
        4,
        4,
        None,
        None,
        None,
        "req-4",
    )
    .expect("synthetic report builds");
    assert!(
        third.view_attempts.is_empty(),
        "released receipt never re-carries"
    );
}

#[test]
fn sealed_mask_applies_at_build_even_for_a_late_delivered_stale_capture() {
    use std::sync::Arc;

    use crate::focus_route::FocusRoute;
    use crate::runtime_types::{NativeDomain, NativePublication};
    use crate::world_sequencer::ObservationClock;

    let domain = |cg_id: u32, space: u64, current: bool| NativeDomain {
        cg_id,
        uuid: None,
        output: OutputId(format!("macos-display-{cg_id}")),
        workspace: WorkspaceId(format!("space-{space}")),
        space,
        current,
        readable: true,
        bounds: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        visible: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
    };
    // A capture begun long before sealing (causal stamp 1) delivered
    // late: sealing validates mask state now, never the capture's age,
    // so the read still cannot pose as the post-issue selector.
    let ctx = NativeContext {
        revision: 3,
        domains: vec![domain(1, 11, true), domain(2, 21, true)],
        skipped: Vec::new(),
        detached_spaces: BTreeMap::new(),
    };
    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    session.set_seal_masked_output(Some(OutputId("macos-display-1".to_owned())));
    let retained = RetainedCore::default();
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::captured(Arc::new(ctx), Some(NativePublication::begun_at(1))),
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("native report builds");
    let masked = report
        .native
        .iter()
        .find(|row| row.output.0 == "macos-display-1")
        .expect("masked output row");
    assert!(!masked.current_known);
    assert_eq!(masked.current_native, None);
    assert_eq!(masked.detached_current, None);
    assert_eq!(masked.native_order, vec!["space-11".to_owned()]);
    let sibling = report
        .native
        .iter()
        .find(|row| row.output.0 == "macos-display-2")
        .expect("sibling output row");
    assert!(sibling.current_known);
    assert_eq!(sibling.current_native.as_deref(), Some("space-21"));
}

#[test]
fn held_creation_receipt_carries_only_when_eligible_and_survives_until_released() {
    use std::sync::Arc;

    use tiler_core::world_report::{FrameSetter, NativeCreationAttempt};

    use crate::focus_route::FocusRoute;
    use crate::runtime_types::{CreationWitness, NativeDomain, NativePublication};
    use crate::world_sequencer::ObservationClock;

    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let witness = CreationWitness::acquired_now();
    let attempt = NativeCreationAttempt {
        operation_id: "op-create-1".to_owned(),
        logical_workspace: "ws-9".to_owned(),
        target_output: OutputId("macos-display-1".to_owned()),
        setter: FrameSetter::Accepted,
        order_before: vec!["space-11".to_owned()],
        order_after: vec!["space-11".to_owned(), "space-12".to_owned()],
        created_native: None,
        attempt_ms: 0,
    };
    session.adopt_creation_receipt(attempt.clone(), witness);
    let domain = NativeDomain {
        cg_id: 1,
        uuid: None,
        output: OutputId("macos-display-1".to_owned()),
        workspace: WorkspaceId("space-11".to_owned()),
        space: 11,
        current: true,
        readable: true,
        bounds: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        visible: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
    };
    let ctx = Arc::new(NativeContext {
        revision: 1,
        domains: vec![domain],
        skipped: Vec::new(),
        detached_spaces: BTreeMap::new(),
    });
    let retained = RetainedCore::default();
    let build = |session: &mut WorldSession, begun: u64, seq: u64| {
        build_dispatch_report(
            session,
            &retained,
            &DispatchContext::captured(ctx.clone(), Some(NativePublication::begun_at(begun))),
            &[],
            seq,
            seq,
            None,
            None,
            None,
            &format!("req-{seq}"),
        )
        .expect("native report builds")
    };
    // Publication begun before the witness read: not causal proof, the
    // held receipt does not ride (and is not lost).
    let early = build(&mut session, 1, 1);
    assert!(
        early.creation_attempts.is_empty(),
        "pre-witness publication never carries the held receipt"
    );
    // Publication begun after the completed read: carries the exact row.
    let eligible = build(&mut session, witness.acquired + 1, 2);
    assert_eq!(eligible.creation_attempts, vec![attempt.clone()]);
    // No ack yet (rejected/replayed): the next eligible build carries
    // the exact row again — durability is the held lane's.
    let again = build(&mut session, witness.acquired + 2, 3);
    assert_eq!(again.creation_attempts, vec![attempt.clone()]);
    // Exact release only; afterwards nothing re-carries.
    assert!(session.release_creation_receipt(&attempt));
    let released = build(&mut session, witness.acquired + 3, 4);
    assert!(released.creation_attempts.is_empty());
}

#[test]
fn held_send_carrier_row_survives_rejected_builds_until_exact_release() {
    use std::sync::Arc;

    use tiler_core::world_report::{MemberAttempt, MemberDisposition, WorkspaceRef};

    use crate::focus_route::FocusRoute;
    use crate::world_sequencer::ObservationClock;

    let mut session = WorldSession::new(
        false,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let output = OutputId("macos-display-1".to_owned());
    let native = |sid: &str| {
        Some(WorkspaceRef::Native {
            output: output.clone(),
            workspace: tiler_core::ids::NativeWorkspaceId::parse(sid).expect("valid"),
        })
    };
    let row = MemberAttempt {
        operation_id: "op-send-1".to_owned(),
        window: WindowId("1001_7".to_owned()),
        target_output: output.clone(),
        target_workspace: "space-12".to_owned(),
        disposition: MemberDisposition::RefusedBeforeCall,
        pre: None,
        post: native("space-11"),
        attempt_ms: 0,
    };
    session.adopt_send_terminal_row(row.clone());
    let retained = RetainedCore::default();
    let build = |session: &mut WorldSession, seq: u64| {
        build_dispatch_report(
            session,
            &retained,
            &DispatchContext::Synthetic,
            &[],
            seq,
            seq,
            None,
            None,
            None,
            &format!("req-{seq}"),
        )
        .expect("synthetic report builds")
    };
    // Rejected/replayed carriers never consume the held row: the next
    // build carries the exact carrier row again (drain-once would lose it).
    let first = build(&mut session, 1);
    assert_eq!(first.member_attempts, vec![row.clone()]);
    assert_eq!(
        session.take_carried_send_ops(),
        vec!["op-send-1".to_owned()]
    );
    let second = build(&mut session, 2);
    assert_eq!(second.member_attempts, vec![row.clone()]);
    // Exact release only; afterwards nothing re-carries.
    let differing = MemberAttempt {
        disposition: MemberDisposition::AlreadyAtTarget,
        ..row.clone()
    };
    assert!(!session.release_send_terminal(&differing));
    assert!(session.release_send_terminal(&row));
    let third = build(&mut session, 3);
    assert!(
        third.member_attempts.is_empty(),
        "released carrier never re-carries"
    );
    assert!(session.take_carried_send_ops().is_empty());
}

fn retained_with_known_domain(pid: u32, wid: u32) -> (RetainedCore, DomainKey) {
    let key = domain_key();
    let mut retained = retained_with_window(pid, wid, &key);
    retained.known_domains.insert(
        key.clone(),
        tiler_core::session::OutputDomain {
            id: key.output.clone(),
            workspace: key.workspace.clone(),
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            gap: PHASE1_GAP,
            adjacent: BTreeMap::new(),
        },
    );
    (retained, key)
}

fn hidden_app_snapshot(wid: u32) -> ScopedBackendSnapshot {
    use crate::classifier::ExcludeReason;
    use crate::runtime_types::ExcludedOmission;
    ScopedBackendSnapshot {
        windows: Vec::new(),
        focused_wid: None,
        focus_cg_owned: false,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta: Vec::new(),
        excluded: 1,
        excluded_reasons: vec![ExcludedOmission {
            wid,
            reason: ExcludeReason::HiddenApp,
        }],
        cg_complete: true,
        cg_owner_wids: vec![wid],
        cg_alive: Vec::new(),
        revision: 3,
    }
}

/// Option B production path: a HiddenApp exclusion mints a retained
/// minimized record under last-known homing (reversible adapter mapping).
/// Historical A omitted here and kept no homing, which lost the
/// hide-then-terminate close; B retains enough home to close explicitly.
/// The true cause stays in diagnostics via
/// `ExcludeReason::log_token` (`classifier-omitted-hidden-app`), never in
/// the minimized fact itself.
#[test]
fn hidden_app_exclusion_mints_minimized_record_for_explicit_close() {
    use crate::classifier::ExcludeReason;
    use crate::runtime_core::note_scoped_members;
    let (mut retained, key) = retained_with_known_domain(1001, 7);
    // B diagnostic cause stays distinct: the HiddenApp snapshot that mints
    // the minimized fact logs `classifier-omitted-hidden-app`, never the
    // genuine-minimized token.
    assert_eq!(
        hidden_app_snapshot(7).excluded_reasons[0]
            .reason
            .log_token(),
        "classifier-omitted-hidden-app"
    );
    assert_ne!(
        ExcludeReason::HiddenApp.log_token(),
        ExcludeReason::Minimized.log_token()
    );
    // Production order: refresh BEFORE the mapping prune, so last-known
    // homing still names the hidden window's home.
    refresh_minimized(&mut retained, 1001, &hidden_app_snapshot(7));
    note_scoped_members(&mut retained, 1001, &BTreeMap::new());
    let entries = minimized_entries(&retained);
    assert_eq!(entries.len(), 1, "HiddenApp mints one minimized record");
    assert_eq!(entries[0].window.0, "1001_7");
    assert_eq!(entries[0].output, key.output);
    assert_eq!(entries[0].workspace, key.workspace);
    // Live again drops the record (never double-rides membership):
    // simulate unhide by returning the window as a live member.
    let mut members: BTreeMap<DomainKey, Vec<ObservedWindow>> = BTreeMap::new();
    members.insert(
        key.clone(),
        vec![ObservedWindow {
            wid: 7,
            x: 0,
            y: 0,
            w: 100,
            h: 100,
            floating: false,
            fullscreen: false,
            hints: tiler_core::size_hints::WindowSizeHints::none(),
        }],
    );
    let unhide = ScopedBackendSnapshot {
        windows: members[&key].clone(),
        focused_wid: None,
        focus_cg_owned: false,
        focus_evidence: None,
        sys_focus: None,
        global_focus: None,
        meta: Vec::new(),
        excluded: 0,
        excluded_reasons: Vec::new(),
        cg_complete: true,
        cg_owner_wids: vec![7],
        cg_alive: Vec::new(),
        revision: 4,
    };
    refresh_minimized(&mut retained, 1001, &unhide);
    assert!(
        minimized_entries(&retained).is_empty(),
        "unhide drops the minimized record"
    );
}

/// Option B fix for the proven A gap: after a hide, PID terminate emits
/// an explicit close for the hidden window through its minimized-entry
/// homing (same plumbing as the genuine minimized path). Historical A
/// produced no close here (no homing, no record); B closes exactly once
/// and never resurrects.
#[test]
fn hidden_then_terminate_produces_explicit_close() {
    let (mut retained, _key) = retained_with_known_domain(1001, 7);
    refresh_minimized(&mut retained, 1001, &hidden_app_snapshot(7));
    {
        use crate::runtime_core::note_scoped_members;
        note_scoped_members(&mut retained, 1001, &BTreeMap::new());
    }
    let flat: Vec<WindowId> = retained
        .minimized
        .values()
        .map(|entry| entry.window.clone())
        .collect();
    assert!(
        flat.contains(&WindowId("1001_7".to_owned())),
        "hidden terminate closes explicitly"
    );
}

/// Repeat-hide retention: after the first hide plus mapping prune, a
/// second and third same-lifetime HiddenApp snapshot (no unhide) must
/// preserve the previously proven home, not drop the fact. Terminate
/// then still closes explicitly. Unknown never-homed windows still mint
/// nothing (no fabricated home). The genuine Minimized path shares this
/// same preserve arm via `is_minimized_source`.
#[test]
fn hidden_repeat_snapshots_after_prune_retain_fact_and_close() {
    use crate::runtime_core::note_scoped_members;
    let (mut retained, key) = retained_with_known_domain(1001, 7);
    // First hide mints under last-known homing, then the prune drops live
    // homing (production order: refresh before prune).
    refresh_minimized(&mut retained, 1001, &hidden_app_snapshot(7));
    note_scoped_members(&mut retained, 1001, &BTreeMap::new());
    assert_eq!(minimized_entries(&retained).len(), 1);
    // Second and third same-lifetime hidden snapshots arrive with no
    // live homing left: the fact must survive both.
    refresh_minimized(&mut retained, 1001, &hidden_app_snapshot(7));
    assert_eq!(
        minimized_entries(&retained).len(),
        1,
        "second hidden snapshot preserves the proven home"
    );
    refresh_minimized(&mut retained, 1001, &hidden_app_snapshot(7));
    let entries = minimized_entries(&retained);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].window.0, "1001_7");
    assert_eq!(entries[0].output, key.output);
    assert_eq!(entries[0].workspace, key.workspace);
    let flat: Vec<WindowId> = retained
        .minimized
        .values()
        .map(|entry| entry.window.clone())
        .collect();
    assert!(
        flat.contains(&WindowId("1001_7".to_owned())),
        "repeat-hide terminate closes explicitly"
    );
    // Unknown never-homed window: repeated HiddenApp exclusions with no
    // prior homing and no retained entry still mint nothing.
    let mut fresh = RetainedCore {
        known_domains: retained.known_domains.clone(),
        ..RetainedCore::default()
    };
    refresh_minimized(&mut fresh, 2002, &hidden_app_snapshot(9));
    refresh_minimized(&mut fresh, 2002, &hidden_app_snapshot(9));
    assert!(
        minimized_entries(&fresh).is_empty(),
        "never-homed hidden windows fabricate no home"
    );
}

/// Host-owned native-attempt namespace (option B follow-up): staged view and
/// member attempts keep their logical target correlation but never
/// translate drain-observed native Space ids to logical pre/post receipts.
/// Native pre/post/baseline ride in the native namespace (`WorkspaceRef::Native`);
/// the logical observation fields stay out of the translation. Unknown
/// operations still drop.
#[test]
fn staged_native_attempts_report_absence_not_translated_logical() {
    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;
    use std::sync::Arc;
    use tiler_core::directional::{OutputId, WindowId};
    use tiler_core::session::DomainKey;
    use tiler_core::world_engine::WorldOutcome;
    use tiler_core::world_report::FrameSetter;
    let mut session = WorldSession::new_with_tokens_and_detached_view(
        Some((
            "macos-staged-native-absence".to_owned(),
            "phase-1-staged-native-absence".to_owned(),
        )),
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
        false,
    );
    let incarnation = session.incarnation().to_owned();
    let generation = session.sequencer().bound_generation();
    let output = OutputId("macos-display-1".to_owned());
    let native_a = crate::topology::workspace_key(11);
    let native_b = crate::topology::workspace_key(12);
    // Two native Spaces on one output so a view transfer and a window
    // transfer can retain; the staging path must still not translate
    // native ids to logical pre/post.
    let ctx = crate::runtime::NativeContext {
        revision: 1,
        domains: vec![
            crate::runtime_types::NativeDomain {
                cg_id: 1,
                uuid: None,
                output: output.clone(),
                workspace: tiler_core::directional::WorkspaceId(native_a.clone()),
                space: 11,
                current: true,
                readable: true,
                bounds: Rect {
                    x: 0,
                    y: 0,
                    w: 1440,
                    h: 900,
                },
                visible: Rect {
                    x: 0,
                    y: 25,
                    w: 1440,
                    h: 875,
                },
            },
            crate::runtime_types::NativeDomain {
                cg_id: 1,
                uuid: None,
                output: output.clone(),
                workspace: tiler_core::directional::WorkspaceId(native_b.clone()),
                space: 12,
                current: false,
                readable: true,
                bounds: Rect {
                    x: 0,
                    y: 0,
                    w: 1440,
                    h: 900,
                },
                visible: Rect {
                    x: 0,
                    y: 25,
                    w: 1440,
                    h: 875,
                },
            },
        ],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    };
    let members: BTreeMap<DomainKey, Vec<(u32, ObservedWindow)>> = BTreeMap::from([(
        DomainKey {
            output: output.clone(),
            workspace: tiler_core::directional::WorkspaceId(native_a.clone()),
        },
        vec![(
            1001,
            ObservedWindow {
                wid: 7,
                x: 0,
                y: 0,
                w: 100,
                h: 100,
                floating: false,
                fullscreen: false,
                hints: tiler_core::size_hints::WindowSizeHints::none(),
            },
        )],
    )]);
    let memory = crate::runtime_core::LifetimeMemory::empty();
    let closed: Vec<WindowId> = Vec::new();
    let unreadable: BTreeMap<DomainKey, tiler_core::world_report::HoldReason> = BTreeMap::new();
    // Explicit synthetic ordinary captures for `1001_7`: AXWindow /
    // AXStandardWindow, non-modal, resizable, base layer, regular app,
    // host-visible. Same vocabulary as the workspace_send/managed lanes;
    // without this the builder defaults to null native admission facts and
    // the Send carrier never admits.
    let raw: BTreeMap<String, crate::runtime_types::WindowRawFacts> = BTreeMap::from([(
        "1001_7".to_owned(),
        crate::runtime_types::WindowRawFacts {
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            modal: Some(false),
            resizable: Some(true),
            layer: Some(0),
            app_id: Some("com.example.app".to_owned()),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
            host_hidden: Some(false),
            fullscreen: None,
        },
    )]);
    let owned_first = "req-1".to_owned();
    let mut input = crate::world_builder::ReportInput::new(
        &incarnation,
        &generation,
        &ctx,
        1,
        1,
        &owned_first,
        &members,
        &memory,
        &closed,
        &unreadable,
        &[],
        "1001_7",
        false,
    );
    input.raw = &raw;
    let first = crate::world_builder::build_report(&mut input);
    let adopted = match tiler_protocol::world_admission::handle_report_checked(
        session.engine_mut(),
        &first,
        &[],
    )
    .outcome
    {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("adopt report must accept, got {other:?}"),
    };
    assert!(
        adopted.windows.iter().any(|w| w.lifetime.0 == "1001_7"
            && w.frame_authority == tiler_core::world_report::ScopeAuthority::Controlled),
        "1001_7 admitted Controlled before send"
    );
    let logical_for = |native: &str| {
        adopted
            .workspaces
            .iter()
            .find(|w| w.output == output && w.native_binding.as_deref() == Some(native))
            .map(|w| w.id.clone())
            .expect("adopted binding")
    };
    let logical_a = logical_for(&native_a);
    let logical_b = logical_for(&native_b);
    assert_ne!(logical_a, logical_b, "adoption binds distinct logical ids");
    // View transfer via the v4 direct selection to the hidden logical
    // view retains operation `op-2`; staging native Space reads ride the
    // native keys.
    let owned_second = "req-2".to_owned();
    let mut second = crate::world_builder::ReportInput::new(
        &incarnation,
        &generation,
        &ctx,
        2,
        2,
        &owned_second,
        &members,
        &memory,
        &closed,
        &unreadable,
        &[],
        "1001_7",
        false,
    );
    second.raw = &raw;
    second.command_seq = Some(2);
    second.command = Some(tiler_core::world_report::WorldCommand::SelectWorkspace {
        output: output.clone(),
        workspace: WorkspaceId(logical_b.clone()),
    });
    let second_report = crate::world_builder::build_report(&mut second);
    match tiler_protocol::world_admission::handle_report_checked(
        session.engine_mut(),
        &second_report,
        &[],
    )
    .outcome
    {
        WorldOutcome::Accepted(_) => {}
        other => panic!("direct selection must accept, got {other:?}"),
    }
    use crate::runtime_types::SelectPhysical::Desktop;
    // Capability-false: `detached_fullscreen_view` is off on the bound
    // session, so detached physical reads must never become View rows or a
    // postMember. Desktop reads stay. This stage is latest-wins for the
    // exact `(op, output)` pair; the Desktop stage below replaces it.
    assert!(
        !session.detached_fullscreen_view(),
        "the bound capability keeps detached fullscreen views off"
    );
    use crate::runtime_types::SelectPhysical::Detached;
    session.stage_view_attempt(
        "op-2",
        Some(&output),
        FrameSetter::Accepted,
        Some(Detached(41)),
        Some(Detached(42)),
        Some(Detached(41)),
        Some(WindowId("1001_7".to_owned())),
    );
    let withheld = session
        .pending_views
        .get(&("op-2".to_owned(), output.clone()))
        .expect("the correlated view row is staged");
    assert_eq!(withheld.pre, None, "detached pre withheld");
    assert_eq!(withheld.post, None, "detached post withheld");
    assert_eq!(withheld.baseline, None, "detached baseline withheld");
    assert_eq!(withheld.post_member, None, "detached postMember withheld");
    session.stage_view_attempt(
        "op-2",
        Some(&output),
        FrameSetter::Accepted,
        Some(Desktop(11)),
        Some(Desktop(12)),
        Some(Desktop(11)),
        None,
    );
    // The same operation on another output must not overwrite this row.
    let foreign = OutputId("macos-display-other".to_owned());
    session.stage_view_attempt(
        "op-2",
        Some(&foreign),
        FrameSetter::Refused,
        None,
        None,
        None,
        None,
    );
    assert_eq!(session.pending_views.len(), 1);
    // Window transfer via Send to the hidden logical workspace retains
    // operation `op-3`; its native pre/post ride the native keys too.
    let owned_third = "req-3".to_owned();
    let mut third = crate::world_builder::ReportInput::new(
        &incarnation,
        &generation,
        &ctx,
        3,
        3,
        &owned_third,
        &members,
        &memory,
        &closed,
        &unreadable,
        &[],
        "1001_7",
        false,
    );
    third.raw = &raw;
    third.command_seq = Some(3);
    third.command = Some(tiler_core::world_report::WorldCommand::Send {
        window: tiler_core::directional::WindowSubject::Window(WindowId("1001_7".to_owned())),
        target_output: output.clone(),
        target_workspace: WorkspaceId(logical_b.clone()),
        follow: false,
    });
    let third_report = crate::world_builder::build_report(&mut third);
    match tiler_protocol::world_admission::handle_report_checked(
        session.engine_mut(),
        &third_report,
        &[],
    )
    .outcome
    {
        WorldOutcome::Accepted(_) => {}
        other => panic!("send must accept, got {other:?}"),
    };
    assert!(
        session
            .engine_mut()
            .retained_transfers()
            .into_iter()
            .any(|t| t.operation_id == "op-3"
                && matches!(
                    t.kind,
                    tiler_core::world_report::TransferKind::Window(ref w)
                    if w.0 == "1001_7"
                )),
        "op-3 window transfer retained before staging"
    );
    session.stage_member_attempt("op-3", FrameSetter::Accepted, Some(11), Some(12));
    // Stage with unknown operation drops (existing fence, unchanged).
    session.stage_view_attempt(
        "op-404",
        Some(&output),
        FrameSetter::Accepted,
        Some(Desktop(11)),
        Some(Desktop(12)),
        Some(Desktop(11)),
        None,
    );
    session.stage_member_attempt("op-404", FrameSetter::Accepted, None, Some(12));
    let retained = RetainedCore::default();
    let report = crate::world_runtime::build_dispatch_report(
        &mut session,
        &retained,
        &crate::world_runtime::DispatchContext::native(Arc::new(ctx.clone())),
        &[],
        4,
        4,
        None,
        None,
        None,
        "req-4",
    )
    .expect("report builds");
    let view = report
        .view_attempts
        .iter()
        .find(|a| a.operation_id == "op-2")
        .expect("view row");
    // v4 carries the native Space reads in the native namespace (never a
    // logical translation): pre/post/baseline ride as Native refs.
    let native_pre = tiler_core::world_report::WorkspaceRef::Native {
        output: output.clone(),
        workspace: tiler_core::ids::NativeWorkspaceId::parse(&native_a)
            .expect("valid native workspace"),
    };
    let native_post = tiler_core::world_report::WorkspaceRef::Native {
        output: output.clone(),
        workspace: tiler_core::ids::NativeWorkspaceId::parse(&native_b)
            .expect("valid native workspace"),
    };
    let view_pre = Desktop(11).to_view(&output);
    let view_post = Desktop(12).to_view(&output);
    assert_eq!(view.pre, Some(view_pre.clone()), "view pre rides native");
    assert_eq!(view.post, Some(view_post), "view post rides native");
    assert_eq!(view.baseline, Some(view_pre), "view baseline rides native");
    assert_eq!(view.target_output, output);
    assert_eq!(
        view.target_workspace, logical_b,
        "logical target correlation kept"
    );
    let member = report
        .member_attempts
        .iter()
        .find(|a| a.operation_id == "op-3")
        .expect("member row");
    assert_eq!(member.pre, Some(native_pre), "member pre rides native");
    assert_eq!(member.post, Some(native_post), "member post rides native");
    assert_eq!(
        member.target_workspace, logical_b,
        "logical target correlation kept"
    );
    assert!(
        report
            .view_attempts
            .iter()
            .all(|a| a.operation_id != "op-404")
            && report
                .member_attempts
                .iter()
                .all(|a| a.operation_id != "op-404"),
        "unknown operations drop"
    );

    // Durable carrier phase: a called send whose follow pin names the
    // retained op-2 view flight must adopt member + follow atomically
    // from the single slot snapshot — across a full inbox (no job ever
    // carries either row) and across rejected reports. Release the
    // staged held rows first so presence below proves the carrier path.
    assert!(session.release_view_receipt(view));
    assert!(session.held_send_attempt("op-3").is_none());
    let carrier = |follow_operation: &str| crate::select_actuator::SendTerminalRow::Member {
        setter: FrameSetter::Accepted,
        pre_sid: Some(11),
        post_sid: Some(12),
        follow: Some(crate::select_actuator::SendFollowPin {
            operation_id: follow_operation.to_owned(),
            target_output: Some(output.clone()),
            pre: Some(Desktop(11)),
            post: Some(Desktop(12)),
            baseline: Some(Desktop(11)),
        }),
    };
    // Follow construction miss (unknown operation): NEITHER row adopts.
    assert!(!session.adopt_send_carrier("op-3", &carrier("op-404")));
    assert!(session.held_send_attempt("op-3").is_none());
    // Exact pin: both rows adopt together.
    assert!(session.adopt_send_carrier("op-3", &carrier("op-2")));
    assert!(session.held_send_attempt("op-3").is_some());
    let build_native = |session: &mut WorldSession, seq: u64| {
        crate::world_runtime::build_dispatch_report(
            session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::new(ctx.clone())),
            &[],
            seq,
            seq,
            None,
            None,
            None,
            &format!("req-{seq}"),
        )
        .expect("report builds")
    };
    let carrier_report = build_native(&mut session, 5);
    assert!(
        carrier_report
            .member_attempts
            .iter()
            .any(|a| a.operation_id == "op-3"),
        "called carrier member row rides"
    );
    let follow_row = carrier_report
        .view_attempts
        .iter()
        .find(|a| a.operation_id == "op-2")
        .expect("follow row rides atomically with the carrier member");
    assert_eq!(follow_row.pre, Some(Desktop(11).to_view(&output)));
    assert_eq!(follow_row.post, Some(Desktop(12).to_view(&output)));
    // No ack between builds (rejected carrier): BOTH rows re-carry.
    let rejected_again = build_native(&mut session, 6);
    assert!(
        rejected_again
            .member_attempts
            .iter()
            .any(|a| a.operation_id == "op-3")
            && rejected_again
                .view_attempts
                .iter()
                .any(|a| a.operation_id == "op-2"),
        "member + follow survive the rejected report together"
    );
}

#[test]
fn staged_appended_sid_never_claims_causal_created_identity() {
    use std::sync::Arc;

    use tiler_core::directional::OutputId;
    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;

    // M5: an observed appended order alone is not causal proof of what the
    // create leg made. The production v4 attempt keeps `created` null even
    // when the legacy drain exposes an appended candidate SID.
    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let output = OutputId("macos-display-1".to_owned());
    session.stage_native_creation(
        "op-9",
        "logical-9",
        output.clone(),
        FrameSetter::Accepted,
        &[11, 12],
        &[11, 12, 13],
        Some(13),
        7,
    );
    let retained = RetainedCore::default();
    let report = crate::world_runtime::build_dispatch_report(
        &mut session,
        &retained,
        &crate::world_runtime::DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert_eq!(
        report.creation_attempts.len(),
        1,
        "staged creation attempt rides the report"
    );
    let row = &report.creation_attempts[0];
    assert_eq!(row.operation_id, "op-9");
    assert_eq!(row.logical_workspace, "logical-9");
    assert_eq!(row.target_output, output);
    assert_eq!(row.setter, FrameSetter::Accepted);
    assert_eq!(
        row.order_before,
        vec![
            crate::topology::workspace_key(11),
            crate::topology::workspace_key(12)
        ],
        "genuine pre-order preserved"
    );
    assert_eq!(
        row.order_after,
        vec![
            crate::topology::workspace_key(11),
            crate::topology::workspace_key(12),
            crate::topology::workspace_key(13)
        ],
        "genuine post-order preserved"
    );
    assert!(
        row.created_native.is_none(),
        "appended observed SID never claims causal created identity"
    );
    assert_eq!(row.attempt_ms, 7, "attempt identity preserved");

    // Codec seam: the production receipt rule maps `None` to explicit null
    // (never absent), and the null round-trips back to `None`.
    use tiler_protocol::world_protocol::{CreationReceiptWire, decode_report_v4, encode_report_v4};
    let decoded = crate::world_dispatch::decoded_report_for_encode(&report);
    let wire = encode_report_v4(&decoded).expect("report encodes");
    let back = decode_report_v4(&wire).expect("report decodes");
    assert_eq!(
        back.creation_receipts,
        vec![CreationReceiptWire::Null],
        "absent causal proof rides explicit null"
    );
    assert!(
        back.report.creation_attempts[0].created_native.is_none(),
        "null decodes to no causal identity"
    );
}

#[test]
fn deferred_creation_receipt_requires_causal_publication() {
    use std::sync::Arc;

    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_runtime::build_dispatch_report;
    use crate::world_sequencer::ObservationClock;

    let output = OutputId("macos-display-1".to_owned());
    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let retained = RetainedCore::default();
    let build = |session: &mut WorldSession, dispatch: &DispatchContext| {
        build_dispatch_report(
            session,
            &retained,
            dispatch,
            &[],
            1,
            1,
            None,
            None,
            None,
            "req-1",
        )
    };
    fn attempt_ids(report: &tiler_core::world_report::WorldReportV4) -> Vec<&str> {
        report
            .creation_attempts
            .iter()
            .map(|attempt| attempt.operation_id.as_str())
            .collect()
    }

    // The delayed tile receipt completed from the revision-1 publication
    // that already carried [11, 12, 13]; its completed read took stamp 100.
    let after_image = creation_receipt_ctx(1, &[11, 12, 13]);
    let supplier = NativePublication::begun_at(50);
    let delayed_witness = CreationWitness {
        acquired: 100,
        supplied: Some(supplier),
    };
    // Captured pre-create revision 1 context, begun before the completed
    // read: an older publication must not carry the receipt, even if it is
    // delivered later.
    let older = creation_receipt_ctx(1, &[11, 12]);
    let (older_dispatch, _) = creation_receipt_published(&older, 90);
    assert!(
        !session.queue_creation_receipt(
            &older_dispatch,
            delayed_witness,
            "op-delayed",
            "logical-delayed",
            output.clone(),
            FrameSetter::Accepted,
            &[11, 12],
            &[11, 12, 13],
            Some(13),
            7,
        ),
        "an older captured publication must not wake"
    );
    let report = build(&mut session, &older_dispatch).expect("older context reports");
    assert!(
        report.creation_attempts.is_empty(),
        "an older publication must not drain the receipt"
    );

    // The exact publication that supplied the after-image is eligible even
    // though its begun stamp predates the completed read.
    let supplier_dispatch = creation_receipt_dispatch(&after_image, supplier);
    let report = build(&mut session, &supplier_dispatch).expect("supplier context reports");
    assert_eq!(
        attempt_ids(&report),
        vec!["op-delayed"],
        "the exact supplier publication drains the delayed receipt"
    );

    // A publication delivered late but begun before the completed read is
    // not causal order and must not carry the receipt.
    let late = creation_receipt_ctx(1, &[11, 12, 13]);
    let (late_dispatch, _) = creation_receipt_published(&late, 99);
    assert!(
        !session.queue_creation_receipt(
            &late_dispatch,
            delayed_witness,
            "op-late",
            "logical-late",
            output.clone(),
            FrameSetter::Accepted,
            &[11, 12],
            &[11, 12, 13],
            Some(13),
            9,
        ),
        "a late-delivered older publication must not wake"
    );
    let report = build(&mut session, &late_dispatch).expect("late context reports");
    assert!(
        report.creation_attempts.is_empty(),
        "delivery time is not causal proof"
    );

    // Failed create legs latch ambiguity on delivery whatever the report
    // order, so they stage directly and wake instead of waiting for a
    // causal publication. An unchanged Accepted leg has no created result
    // to prove and stages directly too.
    for (op, setter, before, after) in [
        ("op-fail", FrameSetter::Threw, &[11u64][..], &[11, 99][..]),
        (
            "op-unchanged",
            FrameSetter::Accepted,
            &[11, 12][..],
            &[11, 12][..],
        ),
    ] {
        assert!(
            session.queue_creation_receipt(
                &older_dispatch,
                delayed_witness,
                op,
                "logical-direct",
                output.clone(),
                setter,
                before,
                after,
                None,
                10,
            ),
            "a direct-staged receipt wakes immediately"
        );
    }
    let report = build(&mut session, &older_dispatch).expect("direct context reports");
    assert_eq!(
        attempt_ids(&report),
        vec!["op-fail", "op-unchanged"],
        "direct receipts drain regardless of publication age"
    );
}

#[test]
fn newer_conflicting_publication_delivers_deferred_creation_receipt() {
    // Deterministic shape of the reviewed failure: the create leg proved
    // [11, 12, 13], the covering publication was never built into a report,
    // and a newer topology read back [11, 13]. The receipt must still be
    // delivered so core owns the unchanged `AmbiguousCreation` latch.
    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;

    let output = OutputId("macos-display-1".to_owned());
    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let retained = RetainedCore::default();
    let supplier = NativePublication::begun_at(50);
    let witness = CreationWitness {
        acquired: 100,
        supplied: Some(supplier),
    };
    let pre_create = creation_receipt_ctx(1, &[11, 12]);
    let (pre_create_dispatch, _) = creation_receipt_published(&pre_create, 90);
    assert!(
        !session.queue_creation_receipt(
            &pre_create_dispatch,
            witness,
            "op-conflict",
            "logical-conflict",
            output,
            FrameSetter::Accepted,
            &[11, 12],
            &[11, 12, 13],
            Some(13),
            8,
        ),
        "the pre-create capture does not wake"
    );
    // No report runs under the exact after-image publication. A newer
    // conflicting topology begins after the completed read; content
    // disagreement never blocks delivery, it only changes core's verdict.
    let conflicting = creation_receipt_ctx(2, &[11, 13]);
    let (newer_dispatch, _) = creation_receipt_published(&conflicting, 200);
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &newer_dispatch,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-conflict",
    )
    .expect("newer conflicting context reports");
    assert_eq!(
        report
            .creation_attempts
            .iter()
            .map(|attempt| attempt.operation_id.as_str())
            .collect::<Vec<_>>(),
        vec!["op-conflict"],
        "a newer conflicting publication must deliver the receipt"
    );
    assert!(
        !session.has_deferred_creations(),
        "the receipt is delivered, never stranded"
    );
}

#[test]
fn immediate_creation_receipt_requires_publication_begun_after_proof() {
    use std::sync::Arc;

    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_runtime::build_dispatch_report;
    use crate::world_sequencer::ObservationClock;

    let output = OutputId("macos-display-1".to_owned());
    let mut session = WorldSession::new(
        true,
        FocusRoute::Slps,
        Arc::new(ObservationClock::new()),
        &[],
    );
    let retained = RetainedCore::default();
    fn attempt_ids(report: &tiler_core::world_report::WorldReportV4) -> Vec<&str> {
        report
            .creation_attempts
            .iter()
            .map(|attempt| attempt.operation_id.as_str())
            .collect()
    }
    // The immediate drain completed its after-image read at stamp 100
    // after a topology publication begun at 90 (already containing the
    // append) was captured. Its exact supplier is unknown, so that older
    // publication is not proof.
    let after_image = creation_receipt_ctx(1, &[11, 12]);
    let before = creation_receipt_ctx(1, &[11]);
    let witness = CreationWitness {
        acquired: 100,
        supplied: None,
    };
    let (older, _) = creation_receipt_published(&before, 90);
    assert!(
        !session.queue_creation_receipt(
            &older,
            witness,
            "op-immediate",
            "logical-immediate",
            output,
            FrameSetter::Accepted,
            &[11],
            &[11, 12],
            Some(12),
            7,
        ),
        "a capture begun before the proof must not wake"
    );
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &older,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-old",
    )
    .expect("older report builds");
    assert!(
        report.creation_attempts.is_empty(),
        "the pre-proof publication does not drain the immediate receipt"
    );
    // A later same-content read advances the publication identity without
    // rebuilding the context; begun 110 is causally after the proof, so
    // the build promotes and dispatches under the unchanged topology.
    let (refreshed, _) = creation_receipt_published(&after_image, 110);
    assert!(
        session.has_eligible_deferred_creations(&refreshed),
        "a publication begun after the proof is eligible under identical content"
    );
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &refreshed,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-new",
    )
    .expect("refreshed report builds");
    assert_eq!(
        attempt_ids(&report),
        vec!["op-immediate"],
        "the causal refresh drains the immediate receipt"
    );
    assert!(
        !session.has_deferred_creations(),
        "no receipt remains stranded after the causal publication"
    );
}

/// Restart fencing: two `WorldSession` constructions in one process (the
/// production restart shape: one engine thread dies, a new one starts under
/// the same PID) must mint distinct adapter/generation pairs through the
/// real handshake route, and the new session must refuse the old session's
/// reply, report, and settings. Otherwise queued replies or settings from
/// the dead session could actuate under the new one.
#[test]
fn restart_sessions_mint_distinct_tokens_and_fence_old_traffic() {
    use std::sync::Arc;

    use tiler_core::world_engine::WorldOutcome;
    use tiler_core::world_report::{WORLD_CONTRACT_VERSION, WorldPresentationV4, WorldReplyV4};

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::{ObservationClock, ReplyVerdict};

    fn test_session() -> WorldSession {
        WorldSession::new(
            false,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[],
        )
    }

    fn stale_reply(
        incarnation: &str,
        generation: &str,
        request_id: &str,
        observation_seq: u64,
    ) -> WorldReplyV4 {
        WorldReplyV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: incarnation.to_owned(),
            core_generation: generation.to_owned(),
            request_id: request_id.to_owned(),
            based_on_observation_seq: observation_seq,
            state_revision: 1,
            ready: true,
            command_consumed: false,
            scopes: Vec::new(),
            workspaces: Vec::new(),
            outputs: Vec::new(),
            windows: Vec::new(),
            transfers: Vec::new(),
            focus_request: None,
            drag_preview: None,
            gesture_settled: None,
            operation_settled: Vec::new(),
            native_creations: Vec::new(),
            warp_request: None,
            presentation: WorldPresentationV4 {
                foreground: String::new(),
                rev: 0,
                suspended_output: None,
                border: tiler_core::world_report::BorderPresentationV4 {
                    visible: false,
                    reason: None,
                    subject: None,
                    outsets: None,
                    width: None,
                    radius: None,
                    witness: None,
                },
                underlay: tiler_core::world_presentation::PresentationUnderlay::Hidden {
                    base_revision: None,
                    reason: tiler_core::world_presentation::GroupHideReason::NoGroup,
                },
                pager: Vec::new(),
            },
            intent_desired: Vec::new(),
            switch_settled: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    let mut old = test_session();
    let mut new = test_session();

    // Distinct identity pair across the restart.
    assert_ne!(
        old.incarnation(),
        new.incarnation(),
        "restart mints a fresh adapter incarnation"
    );
    let old_generation = old.sequencer().bound_generation();
    let new_generation = new.sequencer().bound_generation();
    assert_ne!(
        old_generation, new_generation,
        "restart mints a fresh core generation"
    );
    let old_incarnation = old.incarnation().to_owned();
    let new_incarnation = new.incarnation().to_owned();

    // The old session's reply (old tokens, new flight id) refuses on the
    // new sequencer instead of actuating.
    let ticket = new
        .sequencer()
        .try_begin_request(None)
        .expect("flight opens");
    match new.sequencer().accept_reply(&stale_reply(
        &old_incarnation,
        &old_generation,
        &ticket.request_id,
        ticket.observation_seq,
    )) {
        ReplyVerdict::Refused { .. } => {}
        ReplyVerdict::Applied(_) => panic!("old-session reply must not apply after restart"),
    }
    // Either half of the pair fences alone: the new incarnation with the
    // old generation still refuses.
    match new.sequencer().accept_reply(&stale_reply(
        &new_incarnation,
        &old_generation,
        &ticket.request_id,
        ticket.observation_seq,
    )) {
        ReplyVerdict::Refused { reason } => assert_eq!(reason, "generation-mismatch"),
        ReplyVerdict::Applied(_) => panic!("old generation must not apply under a new incarnation"),
    }
    // The new session still converges on its own tokens.
    new.sequencer().clear_flight();
    let fresh = new
        .sequencer()
        .try_begin_request(None)
        .expect("fresh flight opens");
    match new.sequencer().accept_reply(&stale_reply(
        &new_incarnation,
        &new_generation,
        &fresh.request_id,
        fresh.observation_seq,
    )) {
        ReplyVerdict::Applied(applied) => assert_eq!(applied.request_id, fresh.request_id),
        ReplyVerdict::Refused { reason } => panic!("own tokens must apply: {reason}"),
    }

    // The old session's report (built through the real dispatch route, so
    // the shape is production-valid) is admitted by its own engine but
    // rejected by the new engine.
    let old_report = build_dispatch_report(
        &mut old,
        &RetainedCore::default(),
        &DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert!(
        matches!(
            tiler_protocol::world_admission::handle_report_checked(
                old.engine_mut(),
                &old_report,
                &[]
            )
            .outcome,
            WorldOutcome::Accepted(_)
                | WorldOutcome::Duplicate(_)
                | WorldOutcome::CommandConsumed(_)
        ),
        "old report is well-formed for its own engine"
    );
    assert!(
        matches!(
            tiler_protocol::world_admission::handle_report_checked(
                new.engine_mut(),
                &old_report,
                &[]
            )
            .outcome,
            WorldOutcome::Rejected { .. }
        ),
        "old report must not be admitted after restart"
    );

    // The old session's settings envelope never reaches new settings
    // state, while the new session's own revision routes.
    assert!(
        crate::world_connection::apply_settings_revision(
            new.engine_mut(),
            &old_incarnation,
            &old_generation,
            2,
            &[],
        )
        .is_none(),
        "old settings envelope must not route after restart"
    );
    assert!(
        crate::world_connection::apply_settings_revision(
            new.engine_mut(),
            &new_incarnation,
            &new_generation,
            2,
            &[],
        )
        .is_some(),
        "own settings revision still routes"
    );
}

/// Same-PID restart with PID reuse: the identity pair must come solely from
/// the fresh CSPRNG nonce, never from the PID (PID reuse across process
/// restarts could otherwise reproduce the pair). Two sessions built over
/// distinct caller-supplied nonces — the deterministic stand-in for two
/// successive fresh-nonce mints under one reused PID — bind distinct pairs through the real
/// handshake route and fence each other's traffic.
#[test]
fn reused_pid_shape_with_distinct_nonces_fences_old_traffic() {
    use std::sync::Arc;

    use tiler_core::world_engine::WorldOutcome;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;

    fn fixed_session(nonce: &str) -> WorldSession {
        WorldSession::new_with_tokens(
            Some((format!("macos-{nonce}"), format!("phase-1-{nonce}"))),
            false,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[],
        )
    }

    let mut old = fixed_session("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let mut new = fixed_session("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert!(old.connection_bound(), "fixed tokens bind");
    assert!(new.connection_bound(), "fixed tokens bind");
    assert_ne!(
        old.incarnation(),
        new.incarnation(),
        "distinct nonces mint distinct incarnations under one reused PID"
    );
    let old_generation = old.sequencer().bound_generation();
    let new_generation = new.sequencer().bound_generation();
    assert_ne!(
        old_generation, new_generation,
        "distinct nonces mint distinct generations under one reused PID"
    );

    // The old session's report (production-valid shape) is admitted by its
    // own engine but rejected by the new engine.
    let old_report = build_dispatch_report(
        &mut old,
        &RetainedCore::default(),
        &DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert!(
        matches!(
            tiler_protocol::world_admission::handle_report_checked(
                old.engine_mut(),
                &old_report,
                &[]
            )
            .outcome,
            WorldOutcome::Accepted(_)
                | WorldOutcome::Duplicate(_)
                | WorldOutcome::CommandConsumed(_)
        ),
        "old report is well-formed for its own engine"
    );
    assert!(
        matches!(
            tiler_protocol::world_admission::handle_report_checked(
                new.engine_mut(),
                &old_report,
                &[]
            )
            .outcome,
            WorldOutcome::Rejected { .. }
        ),
        "old report must not be admitted after restart under a reused PID"
    );

    // The old session's settings envelope never reaches new settings state.
    let old_incarnation = old.incarnation().to_owned();
    assert!(
        crate::world_connection::apply_settings_revision(
            new.engine_mut(),
            &old_incarnation,
            &old_generation,
            2,
            &[],
        )
        .is_none(),
        "old settings envelope must not route after restart under a reused PID"
    );
}

/// CSPRNG failure stays fail-closed: the `None` token source builds an
/// unbound session (no handshake, no bind) whose own engine rejects even
/// directly built reports and whose settings route never opens. The
/// dispatch route additionally refuses via `connection_bound` before any
/// report builds (see `dispatch_report`'s `refused-no-connection` gate).
#[test]
fn entropy_failure_session_stays_unbound_and_admits_nothing() {
    use std::sync::Arc;

    use tiler_core::world_engine::WorldOutcome;

    use crate::focus_route::FocusRoute;
    use crate::runtime_core::RetainedCore;
    use crate::world_sequencer::ObservationClock;

    fn unbound_session() -> WorldSession {
        WorldSession::new_with_tokens(
            None,
            false,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[],
        )
    }

    let mut session = unbound_session();
    assert!(!session.connection_bound(), "entropy failure never binds");
    assert!(
        session.initial_settings_reply().is_none(),
        "entropy failure carries no settings"
    );
    // A second entropy-failure session is equally unbound: sentinels never
    // bind, so sharing them claims no lifetime.
    let other = unbound_session();
    assert!(!other.connection_bound(), "entropy failure never binds");

    // No settings envelope routes on the unbound engine.
    let incarnation = session.incarnation().to_owned();
    let generation = session.sequencer().bound_generation();
    assert!(
        crate::world_connection::apply_settings_revision(
            session.engine_mut(),
            &incarnation,
            &generation,
            2,
            &[],
        )
        .is_none(),
        "unbound settings envelope must not route"
    );

    // Even a directly built report is rejected owner-side: the unbound
    // engine minted no connection owner, so nothing admits or actuates.
    let report = build_dispatch_report(
        &mut session,
        &RetainedCore::default(),
        &DispatchContext::Synthetic,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("synthetic report builds");
    assert!(
        matches!(
            tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[]
            )
            .outcome,
            WorldOutcome::Rejected { .. }
        ),
        "unbound session must reject even its own report"
    );
}

/// One current native domain matching [`domain_key`]'s output/workspace, so
/// a retained homed member is emitted as a window row.
fn cursor_ctx() -> NativeContext {
    NativeContext {
        revision: 3,
        domains: vec![NativeDomain {
            cg_id: 1,
            uuid: None,
            output: OutputId("macos-display-1".to_owned()),
            workspace: WorkspaceId("space-11".to_owned()),
            space: 11,
            current: true,
            readable: true,
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            visible: Rect {
                x: 0,
                y: 25,
                w: 1440,
                h: 875,
            },
        }],
        skipped: Vec::new(),
        detached_spaces: std::collections::BTreeMap::new(),
    }
}

fn cursor_session() -> WorldSession {
    let mut session = WorldSession::new(
        true,
        crate::focus_route::FocusRoute::Slps,
        std::sync::Arc::new(crate::world_sequencer::ObservationClock::new()),
        &[],
    );
    // Deterministic off-mode cursor: never read the real pointer.
    // Tests that need a point install their own reader afterwards.
    session.set_off_point_reader(absent_off_point);
    session
}

#[test]
fn cursor_hit_attributes_only_live_homed_members() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    assert_eq!(
        attribute_cursor_hit(&retained, Some((1001, 1))),
        Some(WindowId("1001_1".to_owned())),
        "exactly homed live member attributes"
    );
    // Chrome/desk or unreadable hit: the hit test honestly returns nothing.
    assert_eq!(attribute_cursor_hit(&retained, None), None);
    // Foreign app: no live retained generation under that pid.
    assert_eq!(attribute_cursor_hit(&retained, Some((4242, 1))), None);
    // Unhomed window of a known app.
    assert_eq!(attribute_cursor_hit(&retained, Some((1001, 2))), None);
    // Stale homing without a live app row never attributes (a relaunch
    // clears retained rows, so an old (pid, wid) cannot resurrect).
    let mut stale = RetainedCore::default();
    stale.window_domains.insert(window_id(1001, 1), domain);
    assert_eq!(attribute_cursor_hit(&stale, Some((1001, 1))), None);
}

#[test]
fn stored_cursor_sample_persists_across_reports_without_claiming_focus() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    let hit = WindowId("1001_1".to_owned());
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    assert!(session.note_cursor_sample(CursorSample {
        seq: 7,
        point: (40, 50),
        hit: Some(hit.clone()),
    }));
    // A repeated/older observer sequence never replaces the sample.
    assert!(!session.note_cursor_sample(CursorSample {
        seq: 7,
        point: (0, 0),
        hit: None,
    }));
    assert_eq!(
        session.cursor_sample(),
        Some(&CursorSample {
            seq: 7,
            point: (40, 50),
            hit: Some(hit.clone()),
        })
    );

    let dispatch = DispatchContext::native(std::sync::Arc::new(cursor_ctx()));
    // Two successive reports both carry the same sample: it is never
    // consumed by a build (a resting pointer keeps its hover memory).
    for request in 1..=2 {
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &dispatch,
            &[],
            request,
            request,
            None,
            None,
            None,
            &format!("req-{request}"),
        )
        .expect("native context reports");
        assert_eq!(report.cursor, Some((40, 50)));
        assert_eq!(report.cursor_hit, Some(hit.clone()));
        // Hover is observation, never a focus claim.
        assert_eq!(report.focused_global, "");
        assert!(!report.foreground_known);
        assert_eq!(report.focus_changes, None);
    }
}

#[test]
fn cursor_hit_withheld_when_the_window_is_not_emitted() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    // Attribution happened at sample time for a window that is no longer
    // part of the report's emitted rows (e.g. closed since): the report
    // withholds the point and hit, but the sample survives on the session.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 3,
        point: (5, 6),
        hit: Some(WindowId("1001_2".to_owned())),
    }));
    let dispatch = DispatchContext::native(std::sync::Arc::new(cursor_ctx()));
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &dispatch,
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .expect("native context reports");
    assert_eq!(report.cursor, None);
    assert_eq!(report.cursor_hit, None);
    assert!(
        session.cursor_sample().is_some(),
        "sample is never consumed"
    );
}

fn fake_off_point() -> Option<(i32, i32)> {
    Some((900, 10))
}

fn absent_off_point() -> Option<(i32, i32)> {
    None
}

#[test]
fn focus_follows_off_builds_carry_point_without_hit() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    let mut session = cursor_session();
    assert!(!session.engine_mut().focus_follows_cursor());
    // Off: one cheap read rides point-only on this already-running
    // report; no hit is ever attributed.
    session.set_off_point_reader(fake_off_point);
    let report = next_report(&mut session, &retained, 1);
    assert_eq!(report.cursor, Some((900, 10)));
    assert_eq!(report.cursor_hit, None);
    assert!(session.cursor_off_point_sent());
    // An absent read preserves the absent cursor, never a guess.
    session.set_off_point_reader(absent_off_point);
    let report = next_report(&mut session, &retained, 2);
    assert_eq!(report.cursor, None);
    assert_eq!(report.cursor_hit, None);
    // The report point also rides during a drag, separately from
    // the gesture ingress cursor.
    session.set_off_point_reader(fake_off_point);
    let gesture = tiler_core::gesture::GestureIngress {
        id: 7,
        window: WindowId("1001_1".to_owned()),
        kind: tiler_core::gesture::GestureKind::Move,
        cursor: Some((150, 50)),
        start_cursor: Some((150, 50)),
        phase: tiler_core::gesture::GesturePhase::Started,
        esc: false,
        modal_move: true,
        start_frame: Rect {
            x: 0,
            y: 25,
            w: 1440,
            h: 875,
        },
    };
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::native(std::sync::Arc::new(cursor_ctx())),
        &[],
        3,
        3,
        None,
        None,
        Some(gesture),
        "req-drag",
    )
    .expect("native context reports");
    assert_eq!(report.cursor, Some((900, 10)));
    assert_eq!(report.gesture.unwrap().cursor, Some((150, 50)));
    assert_eq!(report.cursor_hit, None);
}

#[test]
fn focus_follows_enable_arms_null_gap_only_after_an_off_mode_point() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    let mut session = cursor_session();
    session.set_off_point_reader(fake_off_point);
    session.sync_focus_follows_edge(false);
    let off = next_report(&mut session, &retained, 1);
    assert_eq!(accepted_reply(&mut session, &off).focus_request, None);
    assert!(session.cursor_off_point_sent());
    set_focus_follows(&mut session, 2, true);
    session.sync_focus_follows_edge(true);
    assert!(session.cursor_gap_pending(), "enable arms the null gap");
    // The null rides until core accepts a report at a newer revision.
    let null = next_report(&mut session, &retained, 2);
    assert_eq!(null.cursor, None);
    assert_eq!(null.cursor_hit, None);
    accepted_reply(&mut session, &null);
    assert!(
        !session.cursor_gap_pending(),
        "accepted null spends the gap"
    );
    // The next picking report only seeds: the same-window hit mints
    // no focus, exactly like the core missing-sample reappearance.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (901, 10),
        hit: Some(WindowId("1001_1".to_owned())),
    }));
    let seed = next_report(&mut session, &retained, 3);
    assert_eq!(seed.cursor, Some((901, 10)));
    let reply = accepted_reply(&mut session, &seed);
    assert!(
        reply.focus_request.is_none(),
        "seed report must not focus: {reply:?}"
    );
}

#[test]
fn focus_follows_rapid_toggle_preserves_pending_null_until_accepted() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    let mut session = cursor_session();
    session.set_off_point_reader(fake_off_point);
    session.sync_focus_follows_edge(false);
    let off = next_report(&mut session, &retained, 1);
    accepted_reply(&mut session, &off);
    assert!(session.cursor_off_point_sent());
    // First enable arms the null; disabling before any report carries
    // it must not lose the history. The 2/3/4 below are settings
    // request revisions (test IDs), not core `state_revision`, which
    // advances only on accepted reports - none lands between toggles.
    set_focus_follows(&mut session, 2, true);
    session.sync_focus_follows_edge(true);
    assert!(session.cursor_gap_pending(), "first enable arms the null");
    assert!(session.cursor_enable_gap_armed());
    set_focus_follows(&mut session, 3, false);
    session.sync_focus_follows_edge(false);
    assert!(
        session.cursor_off_point_sent(),
        "disable preserves the unaccepted off-point history"
    );
    assert!(!session.cursor_enable_gap_armed());
    // Re-enable re-arms the null at the new revision.
    set_focus_follows(&mut session, 4, true);
    session.sync_focus_follows_edge(true);
    assert!(
        session.cursor_gap_pending(),
        "rapid re-enable re-arms the pending null"
    );
    assert!(session.cursor_enable_gap_armed());
    let null = next_report(&mut session, &retained, 2);
    assert_eq!(null.cursor, None);
    accepted_reply(&mut session, &null);
    assert!(
        !session.cursor_gap_pending(),
        "accepted null spends the gap"
    );
    // The next publish (steady enabled) spends the history too, so a
    // later clear cannot resurrect a repeated null: the next picking
    // report carries its point directly and only seeds in core.
    session.sync_focus_follows_edge(true);
    assert!(!session.cursor_off_point_sent());
    assert!(!session.cursor_enable_gap_armed());
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (901, 10),
        hit: Some(WindowId("1001_1".to_owned())),
    }));
    let seed = next_report(&mut session, &retained, 3);
    assert_eq!(seed.cursor, Some((901, 10)), "no repeated null after spend");
    assert!(accepted_reply(&mut session, &seed).focus_request.is_none());
}

#[test]
fn focus_follows_enable_without_off_point_and_startup_on_arm_no_gap() {
    let domain = domain_key();
    let retained = retained_with_window(1001, 1, &domain);
    // Enable with no off-mode point ever sent: no null is owed.
    let mut session = cursor_session();
    session.set_off_point_reader(fake_off_point);
    session.sync_focus_follows_edge(false);
    set_focus_follows(&mut session, 2, true);
    session.sync_focus_follows_edge(true);
    assert!(!session.cursor_gap_pending());
    // Startup with FFC already on: the first edge only records the
    // state, and the first picking report seeds directly (unchanged).
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.sync_focus_follows_edge(true);
    assert!(!session.cursor_gap_pending());
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (40, 50),
        hit: Some(WindowId("1001_1".to_owned())),
    }));
    let report = next_report(&mut session, &retained, 1);
    assert_eq!(report.cursor, Some((40, 50)));
    assert_eq!(report.cursor_hit, Some(WindowId("1001_1".to_owned())));
}

fn startup_point() -> Option<(i32, i32)> {
    Some((10, 20))
}

/// The startup point rests on display 2 while the tiled windows live
/// on display 1: the implicit toggle flips display 2's empty shown
/// workspace, so display 1's windows stay tiled (and hover-eligible)
/// for the motion that follows.
fn display2_point() -> Option<(i32, i32)> {
    Some((1450, 20))
}

fn two_display_ctx() -> NativeContext {
    let mut ctx = cursor_ctx();
    ctx.domains.push(NativeDomain {
        cg_id: 2,
        uuid: None,
        output: OutputId("macos-display-2".to_owned()),
        workspace: WorkspaceId("space-12".to_owned()),
        space: 12,
        current: true,
        readable: true,
        bounds: Rect {
            x: 1440,
            y: 0,
            w: 1440,
            h: 900,
        },
        visible: Rect {
            x: 1440,
            y: 25,
            w: 1440,
            h: 875,
        },
    });
    ctx
}

fn next_report_in(
    session: &mut WorldSession,
    retained: &RetainedCore,
    ctx: &std::sync::Arc<NativeContext>,
    seq: u64,
    command: Option<tiler_core::world_report::WorldCommand>,
) -> tiler_core::world_report::WorldReportV4 {
    build_dispatch_report(
        session,
        retained,
        &DispatchContext::native(std::sync::Arc::clone(ctx)),
        &[],
        seq,
        seq,
        command.as_ref().map(|_| seq),
        command,
        None,
        &format!("req-ctx-{seq}"),
    )
    .expect("native context reports")
}

fn next_toggle_report(
    session: &mut WorldSession,
    retained: &RetainedCore,
    seq: u64,
) -> tiler_core::world_report::WorldReportV4 {
    build_dispatch_report(
        session,
        retained,
        &DispatchContext::native(std::sync::Arc::new(cursor_ctx())),
        &[],
        seq,
        seq,
        Some(seq),
        Some(tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling),
        None,
        &format!("req-toggle-{seq}"),
    )
    .expect("native context reports")
}

fn two_window_retained() -> RetainedCore {
    let frame = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    let mut retained = retained_with_tiled(1001, 1, frame);
    let other = retained_with_tiled(1002, 1, frame);
    retained.apps.extend(other.apps);
    retained.window_domains.extend(other.window_domains);
    retained.observed_focus = Some(WindowId("1001_1".to_owned()));
    retained
}

#[test]
fn startup_fallback_point_does_not_focus_on_same_window_motion_but_crossing_does() {
    use tiler_core::world_report::FocusRequestCause;

    let mut retained = two_window_retained();
    let third = retained_with_tiled(
        1003,
        1,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    retained.apps.extend(third.apps);
    retained.window_domains.extend(third.window_domains);
    let ctx = std::sync::Arc::new(two_display_ctx());
    let w1 = WindowId("1003_1".to_owned());
    let w2 = WindowId("1002_1".to_owned());
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.set_off_point_reader(display2_point);
    let toggle = Some(tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling);

    // The startup toggle carries the hitless point on display 2: it
    // settles the active output but must mint no focus effect, and
    // display 1's tiled windows stay hover-eligible.
    let report = next_report_in(&mut session, &retained, &ctx, 1, toggle.clone());
    assert_eq!(report.cursor, Some((1450, 20)));
    assert_eq!(report.cursor_hit, None);
    let reply = accepted_reply(&mut session, &report);
    assert!(reply.focus_request.is_none(), "toggle seeds, never focuses");

    // One pixel of motion inside the already-hovered window on
    // display 1: the hitless point must not poison core's preceding
    // pair into a bogus transition, so no focus steal.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (11, 20),
        hit: Some(w2.clone()),
    }));
    let motion = next_report_in(&mut session, &retained, &ctx, 2, None);
    let reply = accepted_reply(&mut session, &motion);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| request.cause == FocusRequestCause::FocusFollowsCursor),
        "same-window motion after the startup point must not focus: {:?}",
        reply.focus_request
    );

    // The stored sample now rides its seed report after the
    // separator: seeding only, still no focus.
    let seed = next_report_in(&mut session, &retained, &ctx, 3, None);
    assert_eq!(seed.cursor_hit.as_ref(), Some(&w2));
    let reply = accepted_reply(&mut session, &seed);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| request.cause == FocusRequestCause::FocusFollowsCursor),
        "seed report after the separator must not focus: {:?}",
        reply.focus_request
    );

    // A real crossing into another window still focuses.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 2,
        point: (50, 50),
        hit: Some(w1.clone()),
    }));
    let crossing = next_report_in(&mut session, &retained, &ctx, 4, None);
    assert_eq!(crossing.cursor_hit.as_ref(), Some(&w1));
    let reply = accepted_reply(&mut session, &crossing);
    assert!(
        reply.focus_request.as_ref().is_some_and(|request| {
            request.cause == FocusRequestCause::FocusFollowsCursor
                && request.target.window_id() == Some(&w1)
        }),
        "real crossing must focus the entered window: {:?}",
        reply.focus_request
    );
}

#[test]
fn startup_fallback_point_is_retried_after_core_rejects_the_toggle_report() {
    let retained = two_window_retained();
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.set_off_point_reader(startup_point);

    // Prime with an accepted report at a newer sequence, then offer
    // the toggle at a stale sequence so core rejects it without
    // adopting the point or settling an active output.
    let prime = next_report(&mut session, &retained, 5);
    accepted_reply(&mut session, &prime);
    let stale_toggle = next_toggle_report(&mut session, &retained, 1);
    assert_eq!(stale_toggle.cursor, Some((10, 20)));
    match tiler_protocol::world_admission::handle_report_checked(
        session.engine_mut(),
        &stale_toggle,
        &[],
    )
    .outcome
    {
        tiler_core::world_engine::WorldOutcome::Rejected { .. } => {}
        other => panic!("stale toggle must be rejected, got {other:?}"),
    }

    // The rejection must not burn the one startup read: the next
    // toggle reads the point again.
    let retry = next_toggle_report(&mut session, &retained, 6);
    assert_eq!(
        retry.cursor,
        Some((10, 20)),
        "rejected fallback point must be re-read on the next toggle"
    );
}

static SKIPPED_POINT_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(5000);

fn skipped_startup_point() -> Option<(i32, i32)> {
    Some((
        SKIPPED_POINT_X.load(std::sync::atomic::Ordering::SeqCst),
        20,
    ))
}

#[test]
fn startup_fallback_point_is_retried_when_it_lands_on_no_reported_screen() {
    let retained = two_window_retained();
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    SKIPPED_POINT_X.store(5000, std::sync::atomic::Ordering::SeqCst);
    session.set_off_point_reader(skipped_startup_point);

    // Accepted, but the point sits outside every reported screen
    // (e.g. a reconfiguring display): core settles no active output.
    let toggle = next_toggle_report(&mut session, &retained, 1);
    assert_eq!(toggle.cursor, Some((5000, 20)));
    accepted_reply(&mut session, &toggle);

    // Once the point lands on a reported screen, the next toggle
    // must re-read it rather than fail tiling-target-unknown forever.
    SKIPPED_POINT_X.store(10, std::sync::atomic::Ordering::SeqCst);
    let retry = next_toggle_report(&mut session, &retained, 2);
    assert_eq!(
        retry.cursor,
        Some((10, 20)),
        "unsettled fallback point must be re-read on the next toggle"
    );
    let reply = accepted_reply(&mut session, &retry);
    assert!(
        reply
            .workspaces
            .iter()
            .any(|row| row.tiling_mode == tiler_core::world_report::TilingMode::Floating),
        "retry toggle flips the workspace: {:?}",
        reply.workspaces
    );
}

fn orphan_startup_point() -> Option<(i32, i32)> {
    // Outside every reported screen in `two_display_ctx`.
    Some((5000, 20))
}

#[test]
fn adopted_unsettled_startup_point_still_needs_separator_before_first_real_hit() {
    use tiler_core::world_report::FocusRequestCause;

    // The fallback point lands on no reported screen (a skipped /
    // reconfiguring display): core adopts the report and seeds
    // `(Some(P0), None)` but settles no active output. When the
    // screen returns and the first real sample arrives inside an
    // unfocused tiled window, that seed must not mint a bogus
    // transition: a null separator rides before the real hit.
    let mut retained = two_window_retained();
    let third = retained_with_tiled(
        1003,
        1,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    retained.apps.extend(third.apps);
    retained.window_domains.extend(third.window_domains);
    let ctx = std::sync::Arc::new(two_display_ctx());
    let w2 = WindowId("1002_1".to_owned());
    let w3 = WindowId("1003_1".to_owned());
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.set_off_point_reader(orphan_startup_point);
    let toggle = Some(tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling);

    let report = next_report_in(&mut session, &retained, &ctx, 1, toggle);
    assert_eq!(report.cursor, Some((5000, 20)));
    assert_eq!(report.cursor_hit, None);
    let reply = accepted_reply(&mut session, &report);
    assert!(reply.focus_request.is_none(), "toggle seeds, never focuses");

    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (11, 20),
        hit: Some(w2.clone()),
    }));
    let motion = next_report_in(&mut session, &retained, &ctx, 2, None);
    assert_eq!(
        motion.cursor, None,
        "separator null rides before the first real hit"
    );
    assert_eq!(motion.cursor_hit, None);
    let reply = accepted_reply(&mut session, &motion);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| request.cause == FocusRequestCause::FocusFollowsCursor),
        "same-window first hit after the orphan point must not focus: {:?}",
        reply.focus_request
    );

    // The stored sample seeds next, still without focusing.
    let seed = next_report_in(&mut session, &retained, &ctx, 3, None);
    assert_eq!(seed.cursor_hit.as_ref(), Some(&w2));
    let reply = accepted_reply(&mut session, &seed);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| request.cause == FocusRequestCause::FocusFollowsCursor),
        "seed report must not focus: {:?}",
        reply.focus_request
    );

    // A real crossing still focuses.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 2,
        point: (50, 50),
        hit: Some(w3.clone()),
    }));
    let crossing = next_report_in(&mut session, &retained, &ctx, 4, None);
    assert_eq!(crossing.cursor_hit.as_ref(), Some(&w3));
    let reply = accepted_reply(&mut session, &crossing);
    assert!(
        reply.focus_request.as_ref().is_some_and(|request| {
            request.cause == FocusRequestCause::FocusFollowsCursor
                && request.target.window_id() == Some(&w3)
        }),
        "real crossing must focus the entered window: {:?}",
        reply.focus_request
    );
}

#[test]
fn rejected_second_fallback_does_not_clear_owed_separator_from_first() {
    use tiler_core::world_report::FocusRequestCause;

    // Chained edge, distinct from rejected-alone and skipped-alone:
    // the first fallback is adopted but settles nothing (point on
    // no reported screen), so a separator is owed; a second
    // explicit fallback is then built and rejected by core; the
    // first real sample arrives before any further build settles
    // the second fallback. The rejected second fallback must not
    // clear the first one's debt: the separator still rides before
    // the real hit.
    let mut retained = two_window_retained();
    let third = retained_with_tiled(
        1003,
        1,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    retained.apps.extend(third.apps);
    retained.window_domains.extend(third.window_domains);
    let ctx = std::sync::Arc::new(two_display_ctx());
    let w2 = WindowId("1002_1".to_owned());
    let w3 = WindowId("1003_1".to_owned());
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.set_off_point_reader(orphan_startup_point);
    let toggle = Some(tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling);

    // First fallback: adopted, unsettled.
    let first = next_report_in(&mut session, &retained, &ctx, 1, toggle.clone());
    assert_eq!(first.cursor, Some((5000, 20)));
    accepted_reply(&mut session, &first);

    // An accepted prime at a newer sequence: this build records the
    // first fallback's adoption into the owed separator (no sample
    // waiting, nothing settled), and arms the stale trick below.
    let prime = next_report_in(&mut session, &retained, &ctx, 10, None);
    assert_eq!(prime.cursor, None);
    accepted_reply(&mut session, &prime);

    // Second explicit fallback: re-read (debt outstanding, no
    // sample), then rejected as stale.
    let second = next_report_in(&mut session, &retained, &ctx, 1, toggle);
    assert_eq!(
        second.cursor,
        Some((5000, 20)),
        "second toggle re-reads while the separator is merely owed"
    );
    match tiler_protocol::world_admission::handle_report_checked(session.engine_mut(), &second, &[])
        .outcome
    {
        tiler_core::world_engine::WorldOutcome::Rejected { .. } => {}
        other => panic!("stale second toggle must be rejected, got {other:?}"),
    }

    // First real sample arrives before any build settles the second
    // fallback: the separator owed by the first adopted point must
    // still ride before this hit.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (11, 20),
        hit: Some(w2.clone()),
    }));
    let motion = next_report_in(&mut session, &retained, &ctx, 11, None);
    assert_eq!(
        motion.cursor, None,
        "separator null owed by the first adopted point rides before the real hit"
    );
    assert_eq!(motion.cursor_hit, None);
    accepted_reply(&mut session, &motion);

    // The stored sample seeds next, still without focusing.
    let seed = next_report_in(&mut session, &retained, &ctx, 12, None);
    assert_eq!(seed.cursor_hit.as_ref(), Some(&w2));
    let reply = accepted_reply(&mut session, &seed);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| request.cause == FocusRequestCause::FocusFollowsCursor),
        "seed report must not focus: {:?}",
        reply.focus_request
    );

    // A real crossing still focuses.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 2,
        point: (50, 50),
        hit: Some(w3.clone()),
    }));
    let crossing = next_report_in(&mut session, &retained, &ctx, 13, None);
    assert_eq!(crossing.cursor_hit.as_ref(), Some(&w3));
    let reply = accepted_reply(&mut session, &crossing);
    assert!(
        reply.focus_request.as_ref().is_some_and(|request| {
            request.cause == FocusRequestCause::FocusFollowsCursor
                && request.target.window_id() == Some(&w3)
        }),
        "real crossing must focus the entered window: {:?}",
        reply.focus_request
    );
}

#[test]
fn startup_fallback_point_rides_with_fullscreen_focus() {
    let mut retained = two_window_retained();
    retained
        .apps
        .get_mut(&1001)
        .unwrap()
        .roster
        .get_mut(&1)
        .unwrap()
        .fullscreen_meta = true;
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    session.set_off_point_reader(startup_point);

    let toggle = next_toggle_report(&mut session, &retained, 1);
    assert_eq!(
        toggle.cursor,
        Some((10, 20)),
        "explicit toggle reads the startup point even under fullscreen focus"
    );
}

fn set_focus_follows(session: &mut WorldSession, revision: u64, enabled: bool) {
    let reply = session
        .engine_mut()
        .apply_test_settings(
            revision,
            vec![(
                "focusFollowsCursor".to_owned(),
                tiler_core::connection::RawSettingValue::Bool(enabled),
            )],
        )
        .expect("bound settings reply");
    assert_eq!(
        reply.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
    assert_eq!(session.engine_mut().focus_follows_cursor(), enabled);
}

#[test]
fn cursor_no_owner_then_window_entry_focuses_through_core() {
    assert_cursor_gap_then_window_entry_focuses(None);
}

#[test]
fn cursor_foreign_owner_then_window_entry_focuses_through_core() {
    assert_cursor_gap_then_window_entry_focuses(Some((9000, 99)));
}

fn assert_cursor_gap_then_window_entry_focuses(owner: Option<(u32, u32)>) {
    use tiler_core::world_report::FocusRequestCause;

    let hit = WindowId("1001_1".to_owned());
    let mut retained = retained_with_tiled(
        1001,
        1,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let foreground = retained_with_tiled(
        1002,
        1,
        Rect {
            x: 100,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    retained.apps.extend(foreground.apps);
    retained.window_domains.extend(foreground.window_domains);
    retained.observed_focus = Some(WindowId("1002_1".to_owned()));
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    let report = next_report(&mut session, &retained, 1);
    accepted_reply(&mut session, &report);

    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (500, 500),
        hit: attribute_cursor_hit(&retained, owner),
    }));
    let gap = next_report(&mut session, &retained, 2);
    accepted_reply(&mut session, &gap);

    assert!(session.note_cursor_sample(CursorSample {
        seq: 2,
        point: (10, 20),
        hit: Some(hit.clone()),
    }));
    let entry = next_report(&mut session, &retained, 3);
    let reply = accepted_reply(&mut session, &entry);
    assert!(
        reply.focus_request.as_ref().is_some_and(|request| {
            request.cause == FocusRequestCause::FocusFollowsCursor
                && request.target.window_id() == Some(&hit)
        }),
        "window entry after a sampled gap must focus: {:?}",
        reply.focus_request
    );
}

#[test]
fn cursor_withheld_then_restored_hit_does_not_focus_on_one_pixel_of_motion() {
    assert_cursor_withheld_hit_does_not_focus(false);
}

#[test]
fn cursor_closed_hit_does_not_focus_exposed_window_on_one_pixel_of_motion() {
    assert_cursor_withheld_hit_does_not_focus(true);
}

fn assert_cursor_withheld_hit_does_not_focus(closed: bool) {
    use tiler_core::world_report::FocusRequestCause;

    let frame = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    let a = WindowId("1001_1".to_owned());
    let b = WindowId("1002_1".to_owned());
    let mut retained = retained_with_tiled(1001, 1, frame);
    for pid in [1002, 1003] {
        let other = retained_with_tiled(pid, 1, frame);
        retained.apps.extend(other.apps);
        retained.window_domains.extend(other.window_domains);
    }
    retained.observed_focus = Some(WindowId("1003_1".to_owned()));
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (10, 20),
        hit: Some(a.clone()),
    }));
    let first = next_report(&mut session, &retained, 1);
    accepted_reply(&mut session, &first);

    let app = retained.apps.remove(&1001).unwrap();
    if closed {
        session.pending_closes.insert(a.clone());
    }
    let withheld = next_report(&mut session, &retained, 2);
    assert!(withheld.cursor_hit.is_none());
    assert_eq!(withheld.closed.contains(&a), closed);
    accepted_reply(&mut session, &withheld);
    session.pending_closes.clear();

    if !closed {
        retained.apps.insert(1001, app);
    }
    let hit = if closed { b } else { a };
    assert!(session.note_cursor_sample(CursorSample {
        seq: 2,
        point: (11, 20),
        hit: Some(hit.clone()),
    }));
    let moved = next_report(&mut session, &retained, 3);
    assert_eq!(moved.cursor_hit.as_ref(), Some(&hit));
    let reply = accepted_reply(&mut session, &moved);
    assert!(
        !reply
            .focus_request
            .as_ref()
            .is_some_and(|request| { request.cause == FocusRequestCause::FocusFollowsCursor }),
        "one pixel of motion after a withheld hit must not focus (closed={closed}): {:?}",
        reply.focus_request
    );
}

#[test]
fn cursor_sample_is_not_reused_after_disabling_focus_follows() {
    let retained = retained_with_window(1001, 1, &domain_key());
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (10, 20),
        hit: Some(WindowId("1001_1".to_owned())),
    }));
    assert_eq!(
        next_report(&mut session, &retained, 1).cursor,
        Some((10, 20))
    );

    set_focus_follows(&mut session, 3, false);
    let report = next_report(&mut session, &retained, 2);
    assert_eq!((report.cursor, report.cursor_hit), (None, None));
    set_focus_follows(&mut session, 4, true);
    let resumed = next_report(&mut session, &retained, 3);
    assert_eq!((resumed.cursor, resumed.cursor_hit), (None, None));
}

#[test]
fn cursor_sample_is_not_reused_after_focused_fullscreen() {
    let (pid, wid) = (1001, 1);
    let hit = WindowId(window_id(pid, wid));
    let mut retained = retained_with_tiled(
        pid,
        wid,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let mut session = cursor_session();
    set_focus_follows(&mut session, 2, true);
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (10, 20),
        hit: Some(hit.clone()),
    }));
    assert_eq!(
        next_report(&mut session, &retained, 1).cursor,
        Some((10, 20))
    );

    retained.observed_focus = Some(hit);
    let roster = &mut retained.apps.get_mut(&pid).unwrap().roster;
    roster.get_mut(&wid).unwrap().fullscreen_meta = true;
    let paused = next_report(&mut session, &retained, 2);
    assert_eq!((paused.cursor, paused.cursor_hit), (None, None));

    retained.observed_focus = None;
    let resumed = next_report(&mut session, &retained, 3);
    assert_eq!((resumed.cursor, resumed.cursor_hit), (None, None));
}

fn accepted_reply(
    session: &mut WorldSession,
    report: &tiler_core::world_report::WorldReportV4,
) -> tiler_core::world_report::WorldReplyV4 {
    match tiler_protocol::world_admission::handle_report_checked(session.engine_mut(), report, &[])
        .outcome
    {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply, got {other:?}"),
    }
}

/// Builds the producer report exactly as the dispatch loop does, stamping
/// the real process clock (`monotonic_ms`) the way native context does.
fn next_report(
    session: &mut WorldSession,
    retained: &RetainedCore,
    seq: u64,
) -> tiler_core::world_report::WorldReportV4 {
    build_dispatch_report(
        session,
        retained,
        &DispatchContext::native(std::sync::Arc::new(cursor_ctx())),
        &[],
        seq,
        seq,
        None,
        None,
        None,
        &format!("req-{seq}"),
    )
    .expect("native context reports")
}

/// Records an observed frame as the worker's post-apply write did: both the
/// app-row projection and the raw roster fact.
fn observe_frame(retained: &mut RetainedCore, pid: u32, wid: u32, frame: Rect) {
    let app = retained.apps.get_mut(&pid).expect("retained app");
    let observed = app
        .windows
        .iter_mut()
        .find(|window| window.wid == wid)
        .expect("retained window");
    observed.x = frame.x;
    observed.y = frame.y;
    observed.w = frame.w;
    observed.h = frame.h;
    if let Some(entry) = app.roster.get_mut(&wid) {
        entry.observed = Some(ObservedWindow {
            wid,
            x: frame.x,
            y: frame.y,
            w: frame.w,
            h: frame.h,
            floating: false,
            fullscreen: false,
            hints: tiler_core::size_hints::WindowSizeHints::none(),
        });
    }
}

/// Applies one owner observation the way the scoped-observation job does:
/// the app's sequence advances and the observed frame lands, so a report
/// built after it pairs attempts with facts no older than the write.
fn apply_owner_observation(retained: &mut RetainedCore, pid: u32, wid: u32, frame: Rect) {
    observe_frame(retained, pid, wid, frame);
    retained.apps.get_mut(&pid).expect("retained app").seq_last += 1;
}

/// Adds a second tiled member to the same workspace so the tiled
/// allocation genuinely changes.
fn add_second_member(retained: &mut RetainedCore, pid: u32, wid: u32) {
    let frame = Rect {
        x: 400,
        y: 0,
        w: 100,
        h: 100,
    };
    let window = ObservedWindow {
        wid,
        x: frame.x,
        y: frame.y,
        w: frame.w,
        h: frame.h,
        floating: false,
        fullscreen: false,
        hints: tiler_core::size_hints::WindowSizeHints::none(),
    };
    retained
        .window_domains
        .insert(window_id(pid, wid), domain_key());
    let app = retained.apps.get_mut(&pid).expect("retained app");
    app.windows.push(window);
    app.roster.insert(
        wid,
        RosterEntry {
            observed: Some(window),
            spaces: vec![11],
            fullscreen_meta: false,
            detached_membership: None,
            minimized_meta: false,
            hidden_meta: false,
            excluded: None,
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            modal: Some(false),
            resizable: Some(true),
            layer: Some(0),
            app_id: Some("com.example.app".to_owned()),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        },
    );
}

/// One plain tiled window in retained truth: the app-row projection the
/// report reads membership from plus the raw neutral facts the core needs
/// to classify the row as ordinary tiled (no native inference, no policy
/// echoes).
fn retained_with_tiled(pid: u32, wid: u32, frame: Rect) -> RetainedCore {
    let window = ObservedWindow {
        wid,
        x: frame.x,
        y: frame.y,
        w: frame.w,
        h: frame.h,
        floating: false,
        fullscreen: false,
        hints: tiler_core::size_hints::WindowSizeHints::none(),
    };
    let mut retained = RetainedCore::default();
    retained
        .window_domains
        .insert(window_id(pid, wid), domain_key());
    retained.apps.insert(
        pid,
        RetainedApp {
            generation: 1,
            seq_last: 1,
            cmd_counter: 0,
            windows: vec![window],
            focused_wid: Some(wid),
            roster: BTreeMap::from([(
                wid,
                RosterEntry {
                    observed: Some(window),
                    spaces: vec![11],
                    fullscreen_meta: false,
                    detached_membership: None,
                    minimized_meta: false,
                    hidden_meta: false,
                    excluded: None,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(true),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                },
            )]),
            roster_incomplete: false,
            roster_cause: String::new(),
        },
    );
    retained
}

#[test]
fn presentation_suspends_for_unhomed_native_fullscreen_focus() {
    let (pid, wid) = (1001, 1);
    let mut retained = retained_with_tiled(
        pid,
        wid,
        Rect {
            x: 0,
            y: 0,
            w: 1440,
            h: 900,
        },
    );
    let focused = WindowId(window_id(pid, wid));
    retained.window_domains.remove(&focused.0);
    retained.observed_focus = Some(focused);
    retained.observed_focus_known = true;
    let app = retained.apps.get_mut(&pid).unwrap();
    app.windows.clear();
    let entry = app.roster.get_mut(&wid).unwrap();
    entry.spaces.clear();
    entry.fullscreen_meta = true;
    entry.observed.as_mut().unwrap().fullscreen = true;

    let mut session = cursor_session();
    let report = next_report(&mut session, &retained, 1);
    assert!(matches!(
        &report.presentation,
        tiler_core::world_report::PresentationRowV4::Valid(ingress)
            if ingress.foreground_fullscreen == Some(true)
    ));
    assert_eq!(
        accepted_reply(&mut session, &report)
            .presentation
            .suspended_output,
        Some(domain_key().output)
    );
}

#[test]
fn presentation_suspends_for_derived_borderless_focus() {
    // Raw AX fullscreen stays false; only the retained presentation meta
    // carries the derived borderless protection. The focused-fullscreen
    // projection must consume the meta leg, never the raw observed bit.
    let (pid, wid) = (1001, 1);
    let mut retained = retained_with_tiled(
        pid,
        wid,
        Rect {
            x: 0,
            y: 0,
            w: 1440,
            h: 900,
        },
    );
    let focused = WindowId(window_id(pid, wid));
    retained.observed_focus = Some(focused.clone());
    retained.observed_focus_known = true;
    let app = retained.apps.get_mut(&pid).unwrap();
    let entry = app.roster.get_mut(&wid).unwrap();
    assert_eq!(
        entry.spaces,
        vec![11],
        "a derived cover keeps its positive User membership"
    );
    entry.fullscreen_meta = true;
    entry.observed.as_mut().unwrap().fullscreen = false;
    assert!(
        !entry.observed.as_ref().unwrap().fullscreen,
        "raw AX fullscreen stays false (derived-only shape)"
    );

    let mut session = cursor_session();
    let report = next_report(&mut session, &retained, 1);
    assert!(
        report
            .windows
            .iter()
            .any(|window| window.window == focused && window.fullscreen == Some(true)),
        "the presentation projection carries the derived protection"
    );
    assert!(matches!(
        &report.presentation,
        tiler_core::world_report::PresentationRowV4::Valid(ingress)
            if ingress.foreground_fullscreen == Some(true)
    ));
    assert_eq!(
        accepted_reply(&mut session, &report)
            .presentation
            .suspended_output,
        Some(domain_key().output)
    );
}

#[test]
fn current_native_fullscreen_focus_reaches_core_without_a_user_domain() {
    use crate::runtime_native::{scoped_focus_candidate, update_observed_focus};
    use crate::runtime_types::{FocusEvidence, ScopedWindowMeta};
    use tiler_core::world_report::NativeWorkspaceFact;

    let (pid, wid, fullscreen_sid) = (1001, 1, 12);
    let mut ctx = cursor_ctx();
    ctx.domains[0].current = false;
    let mut retained = retained_with_tiled(pid, wid, ctx.domains[0].bounds);
    let focused = window_id(pid, wid);
    retained.window_domains.remove(&focused);
    let app = retained.apps.get_mut(&pid).unwrap();
    let mut window = app.windows.pop().unwrap();
    window.fullscreen = true;
    let entry = app.roster.get_mut(&wid).unwrap();
    entry.spaces.clear();
    entry.observed = Some(window);
    entry.fullscreen_meta = true;

    let mut snapshot = ScopedBackendSnapshot::from_unscoped(vec![window], Some(wid), ctx.revision);
    snapshot.focus_cg_owned = true;
    let evidence = FocusEvidence {
        frontmost_pid: Some(pid),
        frontmost_bundle: None,
        ax_focus: Some((pid, Some(wid))),
    };
    snapshot.focus_evidence = Some(evidence.clone());
    snapshot.meta.push(ScopedWindowMeta {
        wid,
        spaces: vec![fullscreen_sid],
        fullscreen: true,
        minimized: false,
        hidden: false,
        role: None,
        subrole: None,
        modal: None,
        resizable: None,
        layer: None,
        app_id: None,
        activation_policy: None,
    });
    let candidate = |snapshot: &ScopedBackendSnapshot| {
        scoped_focus_candidate(pid, snapshot, |_| false, |sid| sid == fullscreen_sid)
    };
    for (front, ax, cg, sid) in [
        (Some(pid + 1), evidence.ax_focus, true, fullscreen_sid),
        (Some(pid), Some((pid, Some(wid + 1))), true, fullscreen_sid),
        (Some(pid), evidence.ax_focus, false, fullscreen_sid),
        (Some(pid), evidence.ax_focus, true, fullscreen_sid + 1),
    ] {
        let mut unproven = snapshot.clone();
        let focus = unproven.focus_evidence.as_mut().unwrap();
        focus.frontmost_pid = front;
        focus.ax_focus = ax;
        unproven.focus_cg_owned = cg;
        unproven.meta[0].spaces[0] = sid;
        assert_eq!(candidate(&unproven), None);
    }
    let mut ordinary = snapshot.clone();
    ordinary.meta.clear();
    ordinary.windows[0].fullscreen = false;
    assert_eq!(
        scoped_focus_candidate(pid, &ordinary, |candidate| candidate == wid, |_| false),
        Some(wid)
    );
    let observed = candidate(&snapshot);
    assert_eq!(observed, Some(wid));
    update_observed_focus(&mut retained, pid, &snapshot, observed);
    let mut session = cursor_session();
    let report = build_dispatch_report(
        &mut session,
        &retained,
        &DispatchContext::native(std::sync::Arc::new(ctx)),
        &[],
        1,
        1,
        None,
        None,
        None,
        "req-1",
    )
    .unwrap();
    assert_eq!(report.focused_global, focused);
    assert!(report.foreground_known);
    assert!(report.windows.iter().any(|window| {
        window.window.0 == focused
            && window.fullscreen == Some(true)
            && window.native_workspace == NativeWorkspaceFact::Omitted
    }));
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        reply.presentation.suspended_output,
        Some(domain_key().output)
    );
    assert!(reply.focus_request.is_none());
}

fn desire_row<'a>(
    reply: &'a tiler_core::world_report::WorldReplyV4,
    window: &str,
) -> &'a tiler_core::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("desire row for {window}"))
}

#[test]
fn controlled_layout_write_stages_one_attempt_for_core_policy() {
    // A Controlled (tokenless) frame command is a real native call: without
    // a `FramePurpose::Layout` attempt the shared clamp memory and burst
    // budget are unreachable on macOS (core `settle_frames` only consumes
    // reported attempts), so a natively clamped app is rewritten once per
    // unrelated report for as long as the desire stands.
    let mut session = cursor_session();
    let mut retained = retained_with_tiled(
        1001,
        7,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let report = next_report(&mut session, &retained, 1);
    assert!(
        tiler_core::world_report_v4_checks::validate_report_v4_reason(&report).is_none(),
        "producer report validates"
    );
    assert!(report.frames.is_empty(), "no write has happened yet");
    let reply = accepted_reply(&mut session, &report);
    let row = desire_row(&reply, "1001_7");
    assert_eq!(
        row.frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled
    );
    let desired = row.effective_frame.expect("controlled frame");

    // The adapter wrote that frame exactly once; the app's own toolkit
    // clamped the requested height by one point, which the bounded
    // post-write readback proves.
    let clamped = Rect {
        h: desired.h - 1,
        ..desired
    };
    let cmd_id = 1;
    track_layout_write(&mut session, 1001, cmd_id, "1001_7", desired);
    let called_ms = crate::input_eligibility::now_ms();
    assert!(
        stage_write_feedback(
            &mut session,
            &retained,
            1001,
            1,
            cmd_id,
            &AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: Some((clamped.x, clamped.y, clamped.w, clamped.h)),
            },
            Some(called_ms),
        ),
        "a Controlled layout write must stage one attempt for core policy"
    );
    // The worker's post-apply observation lands after the AX result.
    observe_frame(&mut retained, 1001, 7, clamped);

    let report = next_report(&mut session, &retained, 2);
    assert!(
        tiler_core::world_report_v4_checks::validate_report_v4_reason(&report).is_none(),
        "a layout attempt with its readback still passes the real validator"
    );
    assert_eq!(report.frames.len(), 1, "one attempt row, one window");
    let attempt = &report.frames[0];
    assert_eq!(attempt.window.0, "1001_7");
    assert_eq!(attempt.target, desired, "attempt carries the desired frame");
    assert_eq!(
        attempt.readback,
        Some(clamped),
        "the accepted-but-clamped write carries real readback"
    );
    assert_eq!(
        attempt.disposition,
        tiler_core::world_report::FrameSetter::Accepted
    );
    assert_eq!(
        attempt.purpose,
        tiler_core::world_report::FramePurpose::Layout
    );
    assert_eq!(
        attempt.attempt_ms,
        Some(called_ms),
        "attempt_ms is the process clock, never the per-call duration"
    );

    // Core learns the one-point clamp: the identical (desired, observed)
    // pair is held, so an unrelated report no longer rewrites it.
    let reply = accepted_reply(&mut session, &report);
    let row = desire_row(&reply, "1001_7");
    assert_eq!(
        row.frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "a one-point native clamp is held instead of rewritten"
    );
    assert_eq!(row.effective_frame, Some(desired), "desire stays intact");

    // Unrelated reports (cursor heartbeat, then focus truth) hold the same
    // suppressed pair: no rewrite is authorized.
    assert!(session.note_cursor_sample(CursorSample {
        seq: 1,
        point: (5, 6),
        hit: Some(WindowId("1001_7".to_owned())),
    }));
    let report = next_report(&mut session, &retained, 3);
    assert!(report.frames.is_empty(), "no attempt staged for a hold");
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "a cursor heartbeat never re-authorizes the clamped write"
    );
    retained.observed_focus = Some(WindowId("1001_7".to_owned()));
    let report = next_report(&mut session, &retained, 4);
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "a focus-only report never re-authorizes the clamped write"
    );

    // A genuine observed change (the app moves) re-arms the retry: the
    // suppressed pair is gone, so the Controlled lane authorizes again.
    let moved = Rect {
        x: clamped.x + 17,
        ..clamped
    };
    observe_frame(&mut retained, 1001, 7, moved);
    let report = next_report(&mut session, &retained, 5);
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled,
        "a genuine observation change retries the write"
    );

    // A genuine desired change (a sibling joins the workspace) also
    // re-arms: the new target is a fresh pair, never the suppressed one.
    let report = next_report(&mut session, &retained, 6);
    let reply = accepted_reply(&mut session, &report);
    let before = desire_row(&reply, "1001_7")
        .effective_frame
        .expect("controlled frame");
    add_second_member(&mut retained, 1001, 8);
    let report = next_report(&mut session, &retained, 7);
    let reply = accepted_reply(&mut session, &report);
    let row = desire_row(&reply, "1001_7");
    assert_eq!(
        row.frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled,
        "a genuine desired change retries the write"
    );
    assert_ne!(
        row.effective_frame,
        Some(before),
        "a sibling changes the tiled allocation"
    );
}

/// One observed window row for worker-feedback pair tests.
fn feedback_window(wid: u32, frame: Rect) -> ObservedWindow {
    ObservedWindow {
        wid,
        x: frame.x,
        y: frame.y,
        w: frame.w,
        h: frame.h,
        floating: false,
        fullscreen: false,
        hints: tiler_core::size_hints::WindowSizeHints::none(),
    }
}

/// One scoped owner read for pid 1001 carrying `frame`.
fn feedback_read(seq: u64, frame: Rect) -> EngineJob {
    EngineJob::ScopedObservation {
        pid: 1001,
        generation: 1,
        seq,
        snapshot: ScopedBackendSnapshot {
            windows: vec![feedback_window(7, frame)],
            focused_wid: Some(7),
            focus_cg_owned: true,
            focus_evidence: None,
            sys_focus: None,
            global_focus: None,
            meta: Vec::new(),
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids: vec![7],
            cg_alive: Vec::new(),
            revision: 1,
        },
        trace_id: 0,
        intake_us: 0,
        enqueue_us: 0,
    }
}

/// One real applied frame completion whose readback is `readback`.
fn feedback_completion(cmd_id: u64, readback: Rect) -> EngineJob {
    EngineJob::AxResult {
        pid: 1001,
        generation: 1,
        cmd_id,
        wid: 7,
        lane: Some(false),
        completion: AxCompletion::Applied {
            elapsed_ms: 3,
            readback_xywh: Some((readback.x, readback.y, readback.w, readback.h)),
        },
        attempt_ms: Some(crate::input_eligibility::now_ms()),
    }
}

fn feedback_cursor(seq: u64, owner: Option<(u32, u32)>) -> EngineJob {
    EngineJob::CursorSample {
        seq,
        point: Some((5, 6)),
        owner,
    }
}

#[test]
fn pair_admission_keeps_the_clamp_ahead_of_interleaved_reports() {
    // The owning worker stages `EngineJob::AxResult` right after a native
    // write, while the post-batch read that proves the write landed is
    // published later. `Inbox::try_send_observation` appends the batch's
    // completions and that read atomically (results first, then the read,
    // one slot reserved for it), so no other queued job can be processed
    // between them. Without the pair an unrelated report landing in the gap
    // drains the attempt against the pre-write rect: the core discards the
    // clamp (`tiler-core/src/world_frames.rs`), advances the attempt
    // watermark, and rewrites the natively held window on every later
    // report.
    let mut session = cursor_session();
    let mut retained = retained_with_tiled(
        1001,
        7,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let report = next_report(&mut session, &retained, 1);
    let reply = accepted_reply(&mut session, &report);
    let desired = desire_row(&reply, "1001_7")
        .effective_frame
        .expect("controlled frame");
    // The app clamps the requested height by one point; its readback proves
    // it and the post-batch read observes that clamped frame.
    let clamped = Rect {
        h: desired.h - 1,
        ..desired
    };

    // Capacity pressure never reorders the pair: the free slot budget
    // reserves one slot for the read, so the newest attempt is admitted
    // immediately before its fresh read (a newer same-window row
    // supersedes the older one), while a saturated lane refuses the pair
    // intact for the worker's bounded retention.
    let tight = Inbox::new(2);
    let mut completions = vec![
        feedback_completion(8, clamped),
        feedback_completion(9, clamped),
    ];
    assert!(tight.try_send_observation(feedback_read(2, clamped), &mut completions));
    assert!(matches!(
        completions.as_slice(),
        [EngineJob::AxResult { cmd_id: 8, .. }]
    ));
    assert!(
        !tight.try_send_data(feedback_cursor(10, None)),
        "the admitted pair occupies the lane until it drains"
    );
    assert!(matches!(
        tight.recv(&std::sync::atomic::AtomicBool::new(false)),
        Some(EngineJob::AxResult { cmd_id: 9, .. })
    ));
    let saturated = Inbox::new(1);
    assert!(saturated.try_send_data(feedback_cursor(9, None)));
    let mut refused = vec![
        feedback_completion(8, clamped),
        feedback_completion(9, clamped),
    ];
    assert!(!saturated.try_send_observation(feedback_read(2, clamped), &mut refused));
    assert_eq!(refused.len(), 2, "a refused pair keeps its results");

    let inbox = Inbox::new(4);
    // An unrelated report is already queued before the pair.
    assert!(inbox.try_send_data(feedback_cursor(1, Some((1001, 7)))));
    // The batch's completion and the read that proves it are admitted
    // together: results first, then the read, adjacent under one lock.
    let cmd_id = 1;
    track_layout_write(&mut session, 1001, cmd_id, "1001_7", desired);
    let mut preceding = vec![feedback_completion(cmd_id, clamped)];
    assert!(inbox.try_send_observation(feedback_read(2, clamped), &mut preceding));
    assert!(preceding.is_empty(), "the pair admits its queued result");
    // A later unrelated report follows the pair.
    assert!(inbox.try_send_data(feedback_cursor(2, None)));

    // Engine drain in strict FIFO order, through the real builder and core.
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(matches!(
        inbox.recv(&stop),
        Some(EngineJob::CursorSample { seq: 1, .. })
    ));
    // The report queued before the pair cannot ride the attempt: its facts
    // predate the write, so the attempt has not staged at this point.
    let report = next_report(&mut session, &retained, 2);
    assert!(
        report.frames.is_empty(),
        "a report queued before the pair never sees the attempt"
    );
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled,
        "nothing was learned before the pair"
    );

    // The completion stages first, exactly as the `AxResult` arm does.
    let queued = inbox.recv(&stop).expect("result queued");
    let EngineJob::AxResult {
        cmd_id: queued_cmd,
        completion,
        attempt_ms,
        ..
    } = queued
    else {
        panic!("the pair queues its results first");
    };
    assert_eq!(queued_cmd, cmd_id);
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        queued_cmd,
        &completion,
        attempt_ms,
    ));

    // The read that proves the clamp is the very next job: the engine
    // applies it and its own report drains the attempt with fresh facts.
    let queued = inbox.recv(&stop).expect("read queued");
    let EngineJob::ScopedObservation {
        seq,
        snapshot: read,
        ..
    } = queued
    else {
        panic!("the read stays adjacent to its results");
    };
    assert_eq!(seq, 2, "the pair keeps the read next to its results");
    assert_eq!(read.windows.len(), 1);
    assert_eq!(
        (
            read.windows[0].x,
            read.windows[0].y,
            read.windows[0].w,
            read.windows[0].h
        ),
        (clamped.x, clamped.y, clamped.w, clamped.h),
        "the paired read carries the app's clamped frame"
    );
    apply_owner_observation(&mut retained, 1001, 7, clamped);
    let report = next_report(&mut session, &retained, 3);
    assert_eq!(
        report.frames.len(),
        1,
        "the staged attempt rides the report the paired read produces"
    );
    assert_eq!(report.frames[0].readback, Some(clamped));
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "the one-point clamp is held after the paired read"
    );

    // The unrelated report following the pair never rewrites the held pair.
    assert!(matches!(
        inbox.recv(&stop),
        Some(EngineJob::CursorSample { seq: 2, .. })
    ));
    let report = next_report(&mut session, &retained, 4);
    assert!(
        report.frames.is_empty(),
        "a held pair re-authorizes no write"
    );
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "the hold survives the following report"
    );

    // A genuine observed change retries the write.
    let moved = Rect {
        x: clamped.x + 17,
        ..clamped
    };
    apply_owner_observation(&mut retained, 1001, 7, moved);
    let report = next_report(&mut session, &retained, 5);
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled,
        "a genuine observation change retries the write"
    );
}

#[test]
fn depth_one_pair_delivers_feedback_against_post_write_facts() {
    // `engine_queue_depth` 1 is a supported floor. A completion and its
    // post-batch owner read are one data admission, so both fit the single
    // slot and the attempt drains against the app's clamped frame on the
    // read's own report; a pre-write report never sees it.
    let mut session = cursor_session();
    let mut retained = retained_with_tiled(
        1001,
        7,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let report = next_report(&mut session, &retained, 1);
    let reply = accepted_reply(&mut session, &report);
    let desired = desire_row(&reply, "1001_7")
        .effective_frame
        .expect("controlled frame");
    let clamped = Rect {
        h: desired.h - 1,
        ..desired
    };
    let cmd_id = 1;
    track_layout_write(&mut session, 1001, cmd_id, "1001_7", desired);

    let inbox = Inbox::new(1);
    let mut preceding = vec![feedback_completion(cmd_id, clamped)];
    // A pre-existing data job saturates the lane: the pair is refused
    // intact, so the attempt cannot be staged before its fresh read, and
    // the retry admits both once the lane drains.
    assert!(inbox.try_send_data(feedback_cursor(1, None)));
    assert!(!inbox.try_send_observation(feedback_read(2, clamped), &mut preceding));
    assert_eq!(preceding.len(), 1, "a refused pair keeps its attempt");
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(matches!(
        inbox.recv(&stop),
        Some(EngineJob::CursorSample { seq: 1, .. })
    ));
    assert!(inbox.try_send_observation(feedback_read(2, clamped), &mut preceding));
    assert!(
        preceding.is_empty(),
        "the depth-one slot carries the whole pair"
    );

    let queued = inbox.recv(&stop).expect("result queued");
    let EngineJob::AxResult {
        cmd_id: queued_cmd,
        completion,
        attempt_ms,
        ..
    } = queued
    else {
        panic!("the pair queues its result first");
    };
    assert_eq!(queued_cmd, cmd_id);
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        queued_cmd,
        &completion,
        attempt_ms,
    ));

    let queued = inbox.recv(&stop).expect("read queued");
    let EngineJob::ScopedObservation {
        seq,
        snapshot: read,
        ..
    } = queued
    else {
        panic!("the read stays adjacent at depth one");
    };
    assert_eq!(seq, 2);
    assert_eq!(
        (
            read.windows[0].x,
            read.windows[0].y,
            read.windows[0].w,
            read.windows[0].h
        ),
        (clamped.x, clamped.y, clamped.w, clamped.h),
        "the paired read carries the app's clamped frame"
    );
    apply_owner_observation(&mut retained, 1001, 7, clamped);

    let report = next_report(&mut session, &retained, 2);
    assert_eq!(
        report.frames.len(),
        1,
        "depth one still delivers the attempt to the core"
    );
    assert_eq!(
        report.frames[0].readback,
        Some(clamped),
        "the attempt drains against post-write facts"
    );
    assert_eq!(
        report.frames[0].disposition,
        tiler_core::world_report::FrameSetter::Accepted
    );
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "the clamp is learned from the depth-one pair"
    );
}

#[test]
fn burst_quiet_rearm_uses_the_report_clock() {
    // The burst budget shares the same process clock: two consumed
    // attempts on one unchanged desired target latch only until the core
    // can prove a >=500ms quiet gap in observed frame changes. Without a
    // real `monotonic_ms` (and a real `attempt_ms` on the same epoch) the
    // gate could never re-arm on macOS.
    let mut session = cursor_session();
    let site = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    let mut retained = retained_with_tiled(1001, 7, site);
    let report = next_report(&mut session, &retained, 1);
    let reply = accepted_reply(&mut session, &report);
    let desired = desire_row(&reply, "1001_7")
        .effective_frame
        .expect("controlled frame");
    // Position-only drift: the size already matches the desire, so an
    // exact-readback write clears the clamp lane and only the burst budget
    // counts (never a size clamp; core never pins position-only drift).
    let drifted = Rect {
        x: desired.x + 1,
        ..desired
    };
    observe_frame(&mut retained, 1001, 7, drifted);
    for cmd_id in 1..=2u64 {
        track_layout_write(&mut session, 1001, cmd_id, "1001_7", desired);
        assert!(
            stage_write_feedback(
                &mut session,
                &retained,
                1001,
                1,
                cmd_id,
                &AxCompletion::Applied {
                    elapsed_ms: 1,
                    readback_xywh: Some((desired.x, desired.y, desired.w, desired.h)),
                },
                Some(crate::input_eligibility::now_ms()),
            ),
            "each write stages its attempt"
        );
        let report = next_report(&mut session, &retained, 1 + cmd_id);
        assert!(tiler_core::world_report_v4_checks::validate_report_v4_reason(&report).is_none());
        let reply = accepted_reply(&mut session, &report);
        let authority = desire_row(&reply, "1001_7").frame_authority;
        if cmd_id == 1 {
            assert_eq!(
                authority,
                tiler_core::world_report::ScopeAuthority::Controlled,
                "one burst attempt still permits the retry"
            );
        } else {
            assert_eq!(
                authority,
                tiler_core::world_report::ScopeAuthority::Hold(
                    tiler_core::world_report::HoldReason::ConstraintClamp
                ),
                "two attempts inside one burst hold the unchanged target"
            );
        }
    }
    // A real quiet gap plus a genuine observed change re-arms the budget.
    std::thread::sleep(std::time::Duration::from_millis(520));
    let shifted = Rect {
        x: desired.x + 2,
        ..desired
    };
    observe_frame(&mut retained, 1001, 7, shifted);
    let report = next_report(&mut session, &retained, 9);
    assert!(report.monotonic_ms > 0, "the report carries the real clock");
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Controlled,
        "a proven quiet gap re-arms the burst budget"
    );
}

#[test]
fn refused_layout_write_backs_off_on_the_process_clock() {
    // A refused Controlled write rides the core's transient lane. It can
    // only suppress a retry when its `attempt_ms` shares the report clock
    // epoch: under the old per-call duration (a few ms) the backoff
    // comparison was always satisfied and macOS retried every report.
    let mut session = cursor_session();
    let retained = retained_with_tiled(
        1001,
        7,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let report = next_report(&mut session, &retained, 1);
    let reply = accepted_reply(&mut session, &report);
    let desired = desire_row(&reply, "1001_7")
        .effective_frame
        .expect("controlled frame");
    track_layout_write(&mut session, 1001, 1, "1001_7", desired);
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        1,
        &AxCompletion::Failed {
            reason: "AXError".to_owned()
        },
        Some(crate::input_eligibility::now_ms()),
    ));
    let report = next_report(&mut session, &retained, 2);
    let reply = accepted_reply(&mut session, &report);
    assert_eq!(
        desire_row(&reply, "1001_7").frame_authority,
        tiler_core::world_report::ScopeAuthority::Hold(
            tiler_core::world_report::HoldReason::ConstraintClamp
        ),
        "a refusal inside its backoff window is not retried"
    );
}

#[test]
fn layout_completion_never_displaces_a_staged_placement_row() {
    // One window owns one frame authority per report (the wire validator
    // refuses `duplicate-frame`): a placement row settles a token the
    // adapter already spent and always wins the collision, while the
    // displaced layout row is advisory feedback the core re-learns from the
    // next observation.
    let mut session = cursor_session();
    let site = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    let mut retained = retained_with_tiled(1001, 7, site);
    add_second_member(&mut retained, 1001, 8);
    let stamp = Some(crate::input_eligibility::now_ms());
    let placement_target = Rect {
        x: 10,
        y: 20,
        w: 300,
        h: 200,
    };
    track_write(
        &mut session,
        1001,
        1,
        "1001_7",
        placement_target,
        Some("op-3"),
    );
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        1,
        &AxCompletion::Applied {
            elapsed_ms: 2,
            readback_xywh: Some((10, 20, 299, 200)),
        },
        stamp,
    ));
    // An ordinary layout completion for the same window lands before the
    // next dispatch, plus one for the sibling window.
    track_layout_write(&mut session, 1001, 2, "1001_7", site);
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        2,
        &AxCompletion::Applied {
            elapsed_ms: 2,
            readback_xywh: Some((site.x, site.y, site.w, site.h)),
        },
        stamp,
    ));
    track_layout_write(&mut session, 1001, 3, "1001_8", site);
    assert!(stage_write_feedback(
        &mut session,
        &retained,
        1001,
        1,
        3,
        &AxCompletion::Applied {
            elapsed_ms: 2,
            readback_xywh: Some((site.x, site.y, site.w, site.h)),
        },
        stamp,
    ));
    let report = next_report(&mut session, &retained, 1);
    assert!(
        tiler_core::world_report_v4_checks::validate_report_v4_reason(&report).is_none(),
        "the collision merge passes the real validator"
    );
    assert_eq!(
        report.frames.len(),
        2,
        "one row per window: the placement row plus the free layout row"
    );
    let collided = report
        .frames
        .iter()
        .find(|row| row.window.0 == "1001_7")
        .expect("collided window row");
    assert_eq!(
        collided.purpose,
        tiler_core::world_report::FramePurpose::FloatPlacement {
            operation_id: "op-3".to_owned(),
            prewrite: None,
        },
        "placement evidence wins the same-window collision"
    );
    assert_eq!(collided.target, placement_target);
    assert_eq!(
        collided.readback,
        Some(Rect {
            x: 10,
            y: 20,
            w: 299,
            h: 200
        })
    );
    let free = report
        .frames
        .iter()
        .find(|row| row.window.0 == "1001_8")
        .expect("uncollided layout row");
    assert_eq!(
        free.purpose,
        tiler_core::world_report::FramePurpose::Layout,
        "layout rows ride when no placement owns the window"
    );
}

#[test]
fn pre_call_fence_stages_no_attempt_and_voids_the_correlation() {
    // A write fenced before any AX setter stages no attempt: it can never
    // spend core burst or transient budget. The correlation is consumed,
    // so a later completion for the same command cannot resurrect it.
    let mut session = cursor_session();
    let retained = retained_with_tiled(
        1001,
        7,
        Rect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        },
    );
    let target = Rect {
        x: 0,
        y: 0,
        w: 100,
        h: 100,
    };
    track_layout_write(&mut session, 1001, 1, "1001_7", target);
    assert!(
        !stage_write_feedback(
            &mut session,
            &retained,
            1001,
            1,
            1,
            &AxCompletion::FencedNoCall {
                reason: "topology revision moved".to_owned()
            },
            Some(crate::input_eligibility::now_ms()),
        ),
        "a pre-call fence stages nothing"
    );
    assert!(
        !stage_write_feedback(
            &mut session,
            &retained,
            1001,
            1,
            1,
            &AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: Some((target.x, target.y, target.w, target.h))
            },
            Some(crate::input_eligibility::now_ms()),
        ),
        "the pre-call fence consumed the correlation"
    );
    let report = next_report(&mut session, &retained, 1);
    assert!(tiler_core::world_report_v4_checks::validate_report_v4_reason(&report).is_none());
    assert!(
        report.frames.is_empty(),
        "no frame attempt rides for a write that never called AX"
    );
}
