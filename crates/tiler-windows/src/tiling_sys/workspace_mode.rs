#![forbid(unsafe_code)]
use super::*;

/// Session workspace-mode gate: tiled workspaces run every Engine/geometry
/// path; floating workspaces leave frames untouched and stop all tiled
/// geometry, group-underlay, and drop-preview operations for that domain
/// while the independent active border still marks focus. Intentional
/// per-window float/sticky and native maximize/fullscreen overlays keep
/// their own semantics on either mode.
#[must_use]
pub(super) fn workspace_mode_tiled(state: &TileLoop, output: &str, workspace: &str) -> bool {
    state.is_tiled_view(output, workspace)
}

/// Fresh `WS_EX_TOPMOST` read on one HWND (official Win32 topmost band).
/// `None` when the extended style is unreadable (closed or denied window):
/// callers must never treat an unreadable band as "not topmost".
pub(super) fn read_topmost_now(hwnd_u64: u64) -> Option<bool> {
    crate::ffi::window_exstyle_checked(hwnd_u64).map(|exstyle| exstyle & WS_EX_TOPMOST != 0)
}

/// Set one window's topmost band without moving, sizing, or activating it.
/// Returns whether the setter accepted; the caller re-reads for proof.
pub(super) fn set_topmost_band(hwnd_u64: u64, top: bool) -> bool {
    if !crate::ffi::is_window(hwnd_u64) {
        return false;
    }
    crate::ffi::set_topmost(hwnd_u64, top)
}

/// Cancel stale drag and queued-action effects for one workspace after a
/// mode toggle: in-flight gesture and preview bindings anchored to its
/// members can never settle into geometry writes afterwards. Queued
/// keyboard intents re-resolve the live mode at dispatch and refuse there.
pub(super) fn cancel_workspace_effects(state: &mut TileLoop, output: &str, workspace: &str) {
    let members = state.workspace_members(output, workspace);
    let hwnds: HashSet<u64> = members.iter().map(|k| k.hwnd).collect();
    let mut cancelled = 0u32;
    let mut drop_entries = |before: usize, after: usize| {
        cancelled += (before - after) as u32;
    };
    let before = state.gesture_before.len();
    state.gesture_before.retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_before.len());
    let before = state.gesture_end_cursor.len();
    state
        .gesture_end_cursor
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_end_cursor.len());
    let before = state.gesture_start_key.len();
    state
        .gesture_start_key
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_start_key.len());
    let before = state.gesture_start_tag.len();
    state
        .gesture_start_tag
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_start_tag.len());
    let before = state.gesture_preview_start.len();
    state
        .gesture_preview_start
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_preview_start.len());
    let before = state.gesture_esc_seq.len();
    state
        .gesture_esc_seq
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_esc_seq.len());
    let before = state.gesture_end_seq.len();
    state
        .gesture_end_seq
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_end_seq.len());
    let before = state.move_kind.len();
    state.move_kind.retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.move_kind.len());
    let before = state.gesture_start_cursor.len();
    state
        .gesture_start_cursor
        .retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.gesture_start_cursor.len());
    let before = state.preview_bound.len();
    state.preview_bound.retain(|hwnd, _| !hwnds.contains(hwnd));
    drop_entries(before, state.preview_bound.len());
    let before = state.active.len();
    state.active.retain(|hwnd| !hwnds.contains(hwnd));
    drop_entries(before, state.active.len());
    let before = state.preview_dead.len();
    state.preview_dead.retain(|hwnd| !hwnds.contains(hwnd));
    drop_entries(before, state.preview_dead.len());
    let before = state.esc_latched.len();
    state.esc_latched.retain(|hwnd| !hwnds.contains(hwnd));
    drop_entries(before, state.esc_latched.len());
    if let Some(advance) = state.snap_advance.clone()
        && hwnds.contains(&advance.hwnd)
    {
        state.snap_advance = None;
        cancelled += 1;
    }
    // The cancelled holds no longer prove a scoped managed START: retire
    // transient drag demand on this same turn.
    state.cursor_wake.set_drag(0, Instant::now());
    hide_preview(state, "workspace-mode");
    log_json_at(
        &state.log_path,
        serde_json::json!({
            "event": "workspace-mode",
            "op": "effects-cancelled",
            "output": state.output_token(output),
            "workspace": state.workspace_token(output, workspace),
            "cancelled": cancelled,
        }),
    );
}

/// Toggle the tiling mode of one explicitly named workspace (tray edge).
/// The planner-owned mode flips through one neutral
/// [`WorldCommand::ToggleWorkspaceTiling`](tiler_core::world_report::WorldCommand::ToggleWorkspaceTiling)
/// dispatch resolved against the retained mode at execution time: no
/// cached-mode preselection rides the command, so racing toggles compose.
/// Disabling releases the retained session with no frame writes,
/// re-enabling re-adopts through the fresh route. Per-window float/sticky
/// and native maximize/fullscreen overlays are never touched. Stale gesture
/// effects for the workspace cancel; the toggle reports the honest world
/// outcome (never queued, never retried: a lost command resubmits on the
/// next pick).
pub(super) fn toggle_workspace_tiling(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    output: &str,
) {
    state.ensure_device(output);
    let Some(current) = state.active_view(output) else {
        return;
    };
    let Some(wire) = state.wire_of(output) else {
        return;
    };
    let command = tiler_core::world_report::WorldCommand::ToggleWorkspaceTiling {
        output: tiler_core::directional::OutputId(wire.clone()),
        workspace: tiler_core::directional::WorkspaceId(current.clone()),
    };
    run_workspace_tiling_toggle(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        command,
        Some((wire, current)),
    );
}

/// Toggle the tiling mode of the core-active workspace (Super+Y edge).
/// Neither output nor workspace is named: the keyboard routing seam
/// (`crate::snapkey::workspace_tiling_command`) builds the neutral
/// command and core resolves its retained active output - the
/// cursor-crossing latch or a confirmed keyboard-focus-move candidate,
/// falling back to the report's fresh cursor output - plus the
/// workspace that output is showing. Raw foreground never selects the
/// active output on its own, so unmanaged or absent focus does not
/// retarget the toggle, and the adapter cache is never consulted; with
/// no resolvable active output or shown workspace core refuses and
/// nothing flips.
pub(super) fn toggle_active_workspace_tiling(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
) {
    run_workspace_tiling_toggle(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        crate::snapkey::workspace_tiling_command(),
        None,
    );
}

/// Shared toggle tail: fresh observation, one world command, then the
/// post-execution lanes for the flipped scope(s). The correlated
/// outcome gates everything: a refused or unverified toggle cleans up
/// nothing and retiles nothing. On an applied toggle the flipped
/// scope is the exact one core resolved - the named scope on the
/// explicit edge, the engine's retained active output and its shown
/// workspace on the implicit edge - plus its live shared-mode peers;
/// unrelated rows the same command carried or relocated never enter.
#[allow(clippy::too_many_arguments)]
fn run_workspace_tiling_toggle(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    command: tiler_core::world_report::WorldCommand,
    explicit_scope: Option<(String, String)>,
) {
    state.tick += 1;
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let Some(mut observed) = state.observe(me, fulls, &mut skipped, &mut retained) else {
        log_json_at(
            &state.log_path,
            serde_json::json!({
                "event": "workspace-mode",
                "op": "toggle",
                "outcome": "observation-failed",
            }),
        );
        return;
    };
    publish_managed(state, me, &observed, &retained);
    ensure_workspace_assignments(state, me, &mut observed, &retained, areas);
    let foreground = crate::ffi::foreground_window();
    let reply = super::world_tick::run_world_command(
        state,
        me,
        store,
        dir,
        &observed,
        &retained,
        areas,
        foreground,
        fulls,
        command,
        super::observation::sample_cursor(),
    );
    let disposition = toggle_disposition(reply.as_ref());
    let outcome = match disposition {
        ToggleDisposition::Applied => "applied",
        ToggleDisposition::Refused => "refused",
        ToggleDisposition::Unverified => "unverified",
    };
    let changed = if let (ToggleDisposition::Applied, Some(outcome)) = (disposition, reply) {
        let engine = state.world.engine();
        let shared =
            engine.settings().workspace_mode == tiler_core::workspace_scope::WorkspaceMode::Shared;
        // Windows owns its views in core: `logical_view` reads the same
        // retained view the toggle used, and no intervening command ran.
        let resolved = explicit_scope.or_else(|| {
            let wire = engine.settled_active_output()?;
            let workspace = engine.logical_view(&wire.0)?;
            Some((wire.0.clone(), workspace))
        });
        resolved.map_or_else(Vec::new, |scope| {
            resolved_toggle_scopes(&outcome.reply, &scope, shared, &|wire| {
                state.device_of(wire)
            })
        })
    } else {
        Vec::new()
    };
    for (output, workspace) in &changed {
        cancel_workspace_effects(state, output, workspace);
    }
    // Post-execution modes (the world owner already applied the toggle
    // above): retile converges on current observed geometry only when
    // a changed workspace is tiled now.
    let any_tiled_after = changed
        .iter()
        .any(|(output, workspace)| state.is_tiled_view(output, workspace));
    if changed.is_empty() {
        log_json_at(
            &state.log_path,
            serde_json::json!({
                "event": "workspace-mode",
                "op": "toggle",
                "outcome": outcome,
            }),
        );
    } else {
        for (output, workspace) in &changed {
            log_json_at(
                &state.log_path,
                serde_json::json!({
                    "event": "workspace-mode",
                    "op": "toggle",
                    "output": state.output_token(output),
                    "workspace": state.workspace_token(output, workspace),
                    "tiled": state.is_tiled_view(output, workspace),
                    "outcome": outcome,
                }),
            );
        }
    }
    if any_tiled_after {
        // Retile converges on current observed geometry through the next
        // observation tick below.
        super::reconcile::reconcile_tick(state, me, store, dir, fulls, areas);
        refresh_active_border(state, me, fulls);
    }
}

/// Correlated disposition of one toggle command. A toggle that
/// executes carries no [`tiler_core::world_report::CommandResult`]
/// payload (its success tail is result-less), so `Applied` requires
/// the outcome's explicit `executed` flag (an `Executed(_)`
/// disposition under an accepted delivery) with no typed result;
/// only a typed `Rejected` refuses. Anything else - a `NotRun`
/// pre-ready bootstrap, a cached duplicate replay, a consumed
/// duplicate, any other typed result, or no outcome at all - stays
/// unverified and must not drive cleanup or a retile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToggleDisposition {
    Applied,
    Refused,
    Unverified,
}

fn toggle_disposition(
    outcome: Option<&super::world_tick::WorldCommandOutcome>,
) -> ToggleDisposition {
    let Some(outcome) = outcome else {
        return ToggleDisposition::Unverified;
    };
    match outcome.result.as_ref() {
        Some(tiler_core::world_report::CommandResult::Rejected { .. }) => {
            ToggleDisposition::Refused
        }
        Some(_) => ToggleDisposition::Unverified,
        None if outcome.executed => ToggleDisposition::Applied,
        None => ToggleDisposition::Unverified,
    }
}

/// Live scopes an applied toggle flipped, starting from the exact
/// resolved (wire output, workspace): that row when it still
/// exists, widened in shared mode to every live row carrying the
/// same workspace id (core flips each such key). Unrelated rows
/// the same command carried, relocated, or minted never enter,
/// and rows with no device mapping yet are dropped.
fn resolved_toggle_scopes(
    reply: &tiler_core::world_report::WorldReplyV4,
    resolved: &(String, String),
    shared: bool,
    device_of: &dyn Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    if !reply
        .workspaces
        .iter()
        .any(|row| row.existence && row.output.0 == resolved.0 && row.id == resolved.1)
    {
        return Vec::new();
    }
    reply
        .workspaces
        .iter()
        .filter(|row| {
            row.existence
                && ((row.output.0 == resolved.0 && row.id == resolved.1)
                    || (shared && row.id == resolved.1))
        })
        .filter_map(|row| device_of(&row.output.0).map(|device| (device, row.id.clone())))
        .collect()
}

#[cfg(test)]
mod toggle_scope_tests {
    use super::{ToggleDisposition, resolved_toggle_scopes, toggle_disposition};
    use tiler_core::directional::OutputId;
    use tiler_core::world_report::{
        AuthorityScope, BorderHideReasonV4, BorderPresentationV4, CommandRejectKind, CommandResult,
        TilingMode, WORLD_CONTRACT_VERSION, WorkspaceDesire, WorldPresentationV4, WorldReplyV4,
    };

    fn row(output: &str, id: &str, mode: TilingMode, existence: bool) -> WorkspaceDesire {
        WorkspaceDesire {
            id: id.to_owned(),
            output: OutputId(output.to_owned()),
            native_binding: None,
            scope: AuthorityScope::Output(OutputId(output.to_owned())),
            order: 0,
            tiling_mode: mode,
            existence,
            hold: None,
            trailing: false,
        }
    }

    fn reply(workspaces: Vec<WorkspaceDesire>) -> WorldReplyV4 {
        WorldReplyV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: "adapter-1".to_owned(),
            core_generation: "gen-1".to_owned(),
            request_id: "req-1".to_owned(),
            based_on_observation_seq: 1,
            state_revision: 1,
            ready: true,
            command_consumed: false,
            scopes: Vec::new(),
            workspaces,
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
                border: BorderPresentationV4 {
                    visible: false,
                    reason: Some(BorderHideReasonV4::NoTarget),
                    subject: None,
                    outsets: None,
                    width: None,
                    radius: None,
                    witness: None,
                },
                underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
                pager: Vec::new(),
            },
            intent_desired: Vec::new(),
            switch_settled: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn device_of(wire: &str) -> Option<String> {
        match wire {
            "o1" => Some("DEV1".to_owned()),
            "o2" => Some("DEV2".to_owned()),
            _ => None,
        }
    }

    fn resolved(wire: &str, workspace: &str) -> (String, String) {
        (wire.to_owned(), workspace.to_owned())
    }

    #[test]
    fn refused_toggle_is_disposition_refused_and_pruned_row_not_live() {
        // A refused toggle never reaches scope resolution; and a
        // pruned row (`existence == false`) is not a live scope even
        // for the resolved key.
        let outcome = super::super::world_tick::WorldCommandOutcome {
            reply: reply(vec![
                row("o1", "ws-1", TilingMode::Tiled, true),
                row("o1", "ws-2", TilingMode::Tiled, false),
            ]),
            result: Some(CommandResult::Rejected {
                kind: CommandRejectKind::TilingTargetUnknown,
            }),
            executed: false,
        };
        assert_eq!(
            toggle_disposition(Some(&outcome)),
            ToggleDisposition::Refused
        );
        assert!(
            resolved_toggle_scopes(&outcome.reply, &resolved("o1", "ws-2"), false, &device_of)
                .is_empty(),
            "pruned ws-2 must not count as toggled"
        );
    }

    #[test]
    fn applied_toggle_ignores_carried_floating_row() {
        // The hotspot case: ws-c was carried/relocated onto o2 during
        // the same command, live and floating, but it is not the
        // resolved scope, so it must not cancel effects or retile.
        let reply = reply(vec![
            row("o1", "ws-1", TilingMode::Floating, true),
            row("o2", "ws-c", TilingMode::Floating, true),
        ]);
        assert_eq!(
            resolved_toggle_scopes(&reply, &resolved("o1", "ws-1"), false, &device_of),
            vec![("DEV1".to_owned(), "ws-1".to_owned())]
        );
    }

    #[test]
    fn applied_toggle_sees_newly_connected_output_workspace() {
        // o2 minted during the command and resolved as active: its
        // row counts without any pre-command entry.
        let outcome = super::super::world_tick::WorldCommandOutcome {
            reply: reply(vec![
                row("o1", "ws-1", TilingMode::Tiled, true),
                row("o2", "ws-9", TilingMode::Floating, true),
            ]),
            result: None,
            executed: true,
        };
        assert_eq!(
            toggle_disposition(Some(&outcome)),
            ToggleDisposition::Applied
        );
        assert_eq!(
            resolved_toggle_scopes(&outcome.reply, &resolved("o2", "ws-9"), false, &device_of),
            vec![("DEV2".to_owned(), "ws-9".to_owned())]
        );
    }

    #[test]
    fn shared_mode_includes_live_same_id_peers_only() {
        // Shared: core flips every key carrying the workspace id, so
        // live same-id peers are scopes too. Per-output: a same-id
        // row on another output is not core's target and stays out.
        let reply = reply(vec![
            row("o1", "ws-1", TilingMode::Floating, true),
            row("o2", "ws-1", TilingMode::Floating, true),
        ]);
        assert_eq!(
            resolved_toggle_scopes(&reply, &resolved("o1", "ws-1"), true, &device_of),
            vec![
                ("DEV1".to_owned(), "ws-1".to_owned()),
                ("DEV2".to_owned(), "ws-1".to_owned()),
            ]
        );
        assert_eq!(
            resolved_toggle_scopes(&reply, &resolved("o1", "ws-1"), false, &device_of),
            vec![("DEV1".to_owned(), "ws-1".to_owned())]
        );
    }

    #[test]
    fn not_run_pre_ready_toggle_is_unverified_not_applied() {
        // Bootstrap intent-only: core never executed the toggle
        // (`NotRun`, `ready == false`, result-less). It must not
        // classify as applied.
        let mut not_ready = reply(vec![row("o1", "ws-1", TilingMode::Floating, true)]);
        not_ready.ready = false;
        let outcome = super::super::world_tick::WorldCommandOutcome {
            reply: not_ready,
            result: None,
            executed: false,
        };
        assert_eq!(
            toggle_disposition(Some(&outcome)),
            ToggleDisposition::Unverified
        );
    }

    #[test]
    fn cached_duplicate_toggle_is_unverified_not_applied() {
        // A cached duplicate replay (`NotRun` disposition under a
        // duplicate delivery) carries a ready, result-less reply but
        // never executed again, so it must not classify as applied.
        let outcome = super::super::world_tick::WorldCommandOutcome {
            reply: reply(vec![row("o1", "ws-1", TilingMode::Floating, true)]),
            result: None,
            executed: false,
        };
        assert_eq!(
            toggle_disposition(Some(&outcome)),
            ToggleDisposition::Unverified,
            "duplicate replay without execution must stay unverified"
        );
    }

    #[test]
    fn no_outcome_or_consumed_duplicate_is_unverified() {
        assert_eq!(toggle_disposition(None), ToggleDisposition::Unverified);
        let mut consumed = reply(vec![row("o1", "ws-1", TilingMode::Floating, true)]);
        consumed.command_consumed = true;
        let outcome = super::super::world_tick::WorldCommandOutcome {
            reply: consumed,
            result: None,
            executed: false,
        };
        assert_eq!(
            toggle_disposition(Some(&outcome)),
            ToggleDisposition::Unverified
        );
    }
}
