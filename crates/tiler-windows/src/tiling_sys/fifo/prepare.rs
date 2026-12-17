#![forbid(unsafe_code)]
use super::super::scope_sends;
use super::super::{
    ChordTarget, CoreCommand, FrameInsets, ObservedWindow, Rect, SendTarget, direction_name,
    drop_member_state, engine_is_float, hosted_gate_allows, orientation_overlay_refusal,
    overlay_refusal_for, resolve_chord_target, revalidate_target, same_axis_move_for, scope_allows,
    workspace_log, workspace_mode_tiled,
};
use super::{CutCtx, CutObs, FinishCtx, Prepared, chord_settle};
use super::{QueuedSnapEvent, SnapOp, SnapOrigin, WorkspaceHistoryOp, WorkspaceOp};
use tiler_core::world_report::WorldCommand;

/// Implicit-subject selection for one prepared entry. Discriminator:
/// merged same-stamp cuts ride `CurrentFocus`, which the core resolves
/// against the preceding admitted command's logical effects (rapid
/// input on one raw window, e.g. Right, Right) - but only because the
/// cut head was fresh-verified in `run_cut` (stamp matches live
/// foreground, or an owned continuation revalidated it), so an
/// externally changed foreground refuses the cut instead of silently
/// retargeting. Singleton and drained cuts name their verified window
/// explicitly, continuation included.
fn subject(merged: bool, token: &str) -> tiler_core::directional::WindowSubject {
    if merged {
        tiler_core::directional::WindowSubject::CurrentFocus
    } else {
        tiler_core::directional::WindowSubject::Window(tiler_core::directional::WindowId(
            token.to_owned(),
        ))
    }
}

/// Prepare one dispatchable entry against the shared observation.
/// Mirrors each former per-family dispatcher's gates and command
/// construction; only observation, submission, and finishing moved
/// (shared / batched / per-entry here). Trailing merged entries ride
/// `CurrentFocus` straight after the cut fence in `run_cut` (head
/// verification, plus the raw-head later-origin provenance fence):
/// preceding commands in the cut may already have moved the
/// execution-time subject, so no stamped-window provenance beyond that
/// fence, member-tag read, lifetime drop, or scope/hosted/home/area
/// eligibility check may veto them - core enforces policy on the
/// window it actually resolves. Head (non-trailing) entries keep every
/// former dispatcher's gates on their stamped window.
pub(super) fn prepare_entry(
    ctx: &mut CutCtx<'_>,
    event: &QueuedSnapEvent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    match event {
        QueuedSnapEvent::Intent(intent) => prepare_directional(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::Maximize(intent) => prepare_maximize(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::Fullscreen(intent) => {
            prepare_fullscreen(ctx, intent, obs, merged, trailing)
        }
        QueuedSnapEvent::Float(intent) => prepare_float(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::Orientation(intent) => {
            prepare_orientation(ctx, intent, obs, merged, trailing)
        }
        QueuedSnapEvent::Sticky(intent) => prepare_sticky(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::Resize(intent) => prepare_resize(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::Workspace(intent) => prepare_workspace(ctx, intent, obs, merged, trailing),
        QueuedSnapEvent::WorkspaceHistory(intent) => prepare_history(ctx, intent, obs),
        QueuedSnapEvent::WorkspaceSend(intent) => {
            prepare_send_relative(ctx, intent, obs, merged, trailing)
        }
        QueuedSnapEvent::WorkspaceOutput(intent) => {
            prepare_send_directional(ctx, intent, obs, merged, trailing)
        }
        QueuedSnapEvent::WorkspaceMigrate(intent) => prepare_migrate(ctx, intent, obs),
        QueuedSnapEvent::Mask(_)
        | QueuedSnapEvent::Launch(_)
        | QueuedSnapEvent::WorkspaceTiling(_) => Prepared::TraceOnly,
    }
}

fn snap_settle(
    tick: u64,
    correlation: &str,
    intent: &crate::snapkey::QueuedIntent,
    outcome: &str,
) -> serde_json::Value {
    serde_json::json!({
        "event": "snap",
        "tick": tick,
        "correlation": correlation,
        "op": intent.op.as_str(),
        "direction": direction_name(intent.direction),
        "edge": intent.edge.as_str(),
        "disposition": "consumed",
        "outcome": outcome,
    })
}

fn prepare_directional(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    // Trailing merged entries go straight to CurrentFocus after the cut
    // fence: the stamped origin (present or not) is log provenance
    // only, never a pre-cut eligibility veto on the stamped window.
    if trailing && obs.is_some() {
        let command = match intent.op {
            SnapOp::Focus => WorldCommand::FocusDirectional {
                window: tiler_core::world_report::FocusDirectionalSubject::CurrentFocus,
                direction: intent.direction,
            },
            SnapOp::Move => WorldCommand::MoveDirectional {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
                direction: intent.direction,
                same_axis: same_axis_move_for(state.settings_live.as_ref()),
            },
        };
        return Prepared::Command {
            command,
            ctx: Box::new(FinishCtx::Directional {
                tick,
                correlation,
                op: intent.op,
                direction: intent.direction,
                edge: intent.edge,
                origin_token: intent.origin.as_ref().map(|o| o.token.clone()),
                from: None,
                continued: false,
                member_key: None,
                explicit: false,
                trailing: true,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        if matches!(intent.op, SnapOp::Focus) {
            if obs.is_none() {
                return Prepared::Deferred(snap_settle(
                    tick,
                    &correlation,
                    intent,
                    "observation-failed",
                ));
            }
            return Prepared::Command {
                command: WorldCommand::FocusDirectional {
                    window: tiler_core::world_report::FocusDirectionalSubject::NoFocus,
                    direction: intent.direction,
                },
                ctx: Box::new(FinishCtx::NoFocus {
                    tick,
                    correlation,
                    direction: intent.direction,
                    edge: intent.edge,
                }),
            };
        }
        state.snap_advance = None;
        return Prepared::Deferred(snap_settle(tick, &correlation, intent, "origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = snap_settle(tick, &correlation, intent, "observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let (guard, continued) = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { continued, guard } => (guard, continued),
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = snap_settle(tick, &correlation, intent, reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let settled = |outcome: &'static str| {
        let mut line = snap_settle(tick, &correlation, intent, outcome);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        return Prepared::Deferred(settled("origin-vanished"));
    }
    let from = guard.token.clone();
    let Some(home) = state.member_home(&member_key) else {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    };
    if !ctx.areas.iter().any(|a| a.device == home.output) {
        return Prepared::Deferred(settled("unknown-output"));
    }
    if !state.member_tokens.values().any(|token| token == &from) {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    }
    let command = match intent.op {
        SnapOp::Focus => WorldCommand::FocusDirectional {
            window: if merged {
                tiler_core::world_report::FocusDirectionalSubject::CurrentFocus
            } else {
                tiler_core::world_report::FocusDirectionalSubject::Window(
                    tiler_core::directional::WindowId(from.clone()),
                )
            },
            direction: intent.direction,
        },
        SnapOp::Move => WorldCommand::MoveDirectional {
            window: subject(merged, &from),
            direction: intent.direction,
            same_axis: same_axis_move_for(state.settings_live.as_ref()),
        },
    };
    Prepared::Command {
        command,
        ctx: Box::new(FinishCtx::Directional {
            tick,
            correlation,
            op: intent.op,
            direction: intent.direction,
            edge: intent.edge,
            origin_token: Some(origin.token.clone()),
            from: Some(from),
            continued,
            member_key: Some(member_key),
            explicit: !merged,
            trailing,
        }),
    }
}

fn prepare_maximize(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedMaximizeIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let settle =
        |outcome: &str| chord_settle("maximize-toggle", tick, &correlation, intent.edge, outcome);
    if trailing && obs.is_some() {
        return Prepared::Command {
            command: WorldCommand::ToggleMaximize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            },
            ctx: Box::new(FinishCtx::Maximize {
                tick,
                correlation,
                edge: intent.edge,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = settle("observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let guard = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { guard, .. } => guard,
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = settle(reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        let mut line = settle("foreground-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let from = guard.token.clone();
    let live_tag = crate::product_hide::sys::read_member_tag(member_key.hwnd);
    let lifetime_ok = state.member_tags.get(&member_key).is_some_and(|stored| {
        crate::native_guards::visible_lifetime_ok(stored, live_tag.as_deref())
    });
    if !lifetime_ok {
        drop_member_state(state, &member_key);
        let mut line = settle("identity-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let Some(stored) = state.member_identity.get(&member_key).cloned() else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !scope_allows(&state.scope, &stored.exe_path)
        || !hosted_gate_allows(
            &stored.exe_path,
            member_key.hwnd,
            stored.pid,
            &state.scope_hosts,
        )
    {
        let mut line = settle("scope-excluded");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line["window"] = serde_json::Value::from(from);
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::ToggleMaximize {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Maximize {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
        }),
    }
}

fn prepare_fullscreen(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedFullscreenIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        chord_settle(
            "fullscreen-toggle",
            tick,
            &correlation,
            intent.edge,
            outcome,
        )
    };
    if trailing && obs.is_some() {
        return Prepared::Command {
            command: WorldCommand::ToggleFullscreen {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            },
            ctx: Box::new(FinishCtx::Fullscreen {
                tick,
                correlation,
                edge: intent.edge,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = settle("observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let guard = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { guard, .. } => guard,
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = settle(reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        let mut line = settle("foreground-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let from = guard.token.clone();
    // Fresh pre-effect revalidation, exactly as the former fullscreen
    // dispatcher: the expected row is the shared observation's eligible
    // row when present, else the retained overlay row.
    let owned_expected: Option<ObservedWindow>;
    let expected = if let Some(found) = obs.observed.iter().find(|w| w.hwnd == member_key.hwnd) {
        found
    } else {
        let Some(row) = obs.retained.iter().find(|r| r.key == member_key) else {
            state.snap_advance = None;
            let mut line = settle("deferred");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        };
        let Some(stored) = state.member_identity.get(&row.key).cloned() else {
            state.snap_advance = None;
            let mut line = settle("unmanaged");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        };
        owned_expected = Some(ObservedWindow {
            hwnd: row.key.hwnd,
            token: row.token.clone(),
            outer: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            visible: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            insets: FrameInsets::default(),
            identity: crate::tiling::ObservedTarget {
                hwnd: row.key.hwnd,
                pid: row.key.pid,
                process_creation: row.key.creation.clone(),
                exe_path: stored.exe_path,
                user_sid: stored.user_sid,
                session_id: stored.session_id,
            },
            facts: row.facts.unwrap_or(crate::tiling::WindowFacts {
                visible: true,
                minimized: false,
                maximized: true,
                cloaked: false,
                elevated: false,
                shell_kind: crate::tiling::ShellKind::Clear,
                tool_window: false,
                owned: false,
                captionless_fullscreen: false,
                no_activate: false,
                topmost: false,
                dialog: false,
            }),
            member_tag: None,
        });
        owned_expected.as_ref().expect("retained expected built")
    };
    let member_tag = state.member_tags.get(&member_key).map(String::as_str);
    if let Err(reason) = revalidate_target(
        expected,
        ctx.me,
        ctx.fulls,
        &mut state.tokens,
        &state.scope,
        member_tag,
        &state.scope_hosts,
        true,
    ) {
        if reason == "identity-changed" {
            drop_member_state(state, &member_key);
        }
        let mut line = settle(reason);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::ToggleFullscreen {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Fullscreen {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
        }),
    }
}

/// Resolve a chord-target origin for the float/orientation/sticky/resize
/// family, settling rejects in that family's existing shape.
fn resolve_family(
    ctx: &mut CutCtx<'_>,
    event_name: &'static str,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin: &SnapOrigin,
    obs: Option<&CutObs>,
) -> std::result::Result<ChordTarget, Prepared> {
    if obs.is_none() {
        let mut line = chord_settle(event_name, tick, correlation, edge, "observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Err(Prepared::Deferred(line));
    }
    let settle = |outcome: &'static str| chord_settle(event_name, tick, correlation, edge, outcome);
    // Reuse the cut's captured foreground/fresh origins: entries in one
    // cut prepare against one observation, so per-entry live re-reads
    // would only re-derive the same values. The lifetime tag proof
    // inside stays a fresh per-entry read.
    match resolve_chord_target(
        ctx.state,
        ctx.areas,
        origin,
        obs.map(|obs| obs.foreground_hwnd),
        obs.map(|obs| obs.fresh.as_slice()),
    ) {
        Ok(target) => Ok(target),
        Err(reject) => {
            let mut line = settle(reject.outcome);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            if let Some(window) = &reject.window {
                line["window"] = serde_json::Value::from(window.clone());
            }
            Err(Prepared::Deferred(line))
        }
    }
}

fn prepare_float(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedFloatIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    if trailing && obs.is_some() {
        return Prepared::Command {
            command: WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
                float_rect: None,
            }),
            ctx: Box::new(FinishCtx::Float {
                tick,
                correlation,
                edge: intent.edge,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
                is_float: None,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(chord_settle(
            "float-toggle",
            tick,
            &correlation,
            intent.edge,
            "origin-vanished",
        ));
    };
    let target = match resolve_family(
        ctx,
        "float-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let is_float = engine_is_float(state, &loc.output, &loc.workspace, &from);
    // Merged cuts submit no explicit rect: core resolves the
    // execution-time subject's own frame, which preceding commands in
    // the cut may have changed from the stamped window.
    let float_rect = if merged {
        None
    } else if is_float {
        let obs = obs.expect("resolved family implies observation");
        obs.observed
            .iter()
            .find(|w| w.hwnd == member_key.hwnd)
            .map(|w| w.visible)
            .or_else(|| {
                obs.retained
                    .iter()
                    .find(|r| r.key == member_key)
                    .and_then(|row| row.rect)
            })
    } else {
        None
    };
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: subject(merged, &from),
            float_rect,
        }),
        ctx: Box::new(FinishCtx::Float {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
            is_float: if trailing { None } else { Some(is_float) },
        }),
    }
}

fn prepare_orientation(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedOrientationIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        chord_settle(
            "orientation-toggle",
            tick,
            &correlation,
            intent.edge,
            outcome,
        )
    };
    if trailing && obs.is_some() {
        return Prepared::Command {
            command: WorldCommand::Operation(CoreCommand::ToggleOrientation {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
            ctx: Box::new(FinishCtx::Orientation {
                tick,
                correlation,
                edge: intent.edge,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let target = match resolve_family(
        ctx,
        "orientation-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let obs = obs.expect("resolved family implies observation");
    // Head entries enforce the stamped window's mutable policy
    // (workspace mode, sticky, floating, overlays) before dispatch, as
    // the former dispatcher did. Trailing entries never reach here:
    // they ride CurrentFocus straight after the cut fence above.
    let refused = |outcome: &'static str| {
        let mut line = settle(outcome);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line["window"] = serde_json::Value::from(from.clone());
        Prepared::Deferred(line)
    };
    if !workspace_mode_tiled(state, &loc.output, &loc.workspace) {
        state.snap_advance = None;
        return refused("workspace-floating");
    }
    if state.sticky_of(&member_key) {
        return refused("orientation-refused-sticky");
    }
    if engine_is_float(state, &loc.output, &loc.workspace, &from) {
        return refused("orientation-refused-floating");
    }
    if let Some(refusal) = orientation_overlay_refusal(&obs.observed, &obs.retained, &member_key) {
        return refused(refusal);
    }
    if !state.member_tokens.values().any(|token| token == &from) {
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    if !ctx.areas.iter().any(|a| a.device == loc.output) {
        let mut line = settle("unknown-output");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::ToggleOrientation {
            window: subject(merged, &from),
        }),
        ctx: Box::new(FinishCtx::Orientation {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
        }),
    }
}

fn prepare_sticky(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedStickyIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    if trailing && obs.is_some() {
        return Prepared::Command {
            command: WorldCommand::ToggleSticky {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            },
            ctx: Box::new(FinishCtx::Sticky {
                tick,
                correlation,
                edge: intent.edge,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(chord_settle(
            "sticky-toggle",
            tick,
            &correlation,
            intent.edge,
            "origin-vanished",
        ));
    };
    let target = match resolve_family(
        ctx,
        "sticky-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let from = target.from;
    Prepared::Command {
        command: WorldCommand::ToggleSticky {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Sticky {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
        }),
    }
}

fn prepare_resize(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedResizeIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        let mut line = chord_settle("resize", tick, &correlation, intent.edge, outcome);
        line["mode"] = serde_json::Value::from(intent.mode.as_str());
        line["direction"] = serde_json::Value::from(direction_name(intent.direction));
        line
    };
    // KDE `!enabled` parity, ahead of the origin gates, as before.
    if !ctx.state.keyboard.takeover {
        return Prepared::Deferred(settle("resize-refused-disabled"));
    }
    let resize_mode = match intent.mode {
        crate::snapkey::ResizeMode::Inwards => tiler_core::directional::ResizeSelector::Inwards,
        crate::snapkey::ResizeMode::Outwards => tiler_core::directional::ResizeSelector::Outwards,
    };
    // Trailing merged resize counts from press 0 and never advances or
    // retains the repeat keyed on the stamped window: preceding
    // commands may have changed both subject and state, and core
    // enforces the same rules at execution time.
    if trailing && obs.is_some() {
        ctx.state.resize_repeat = None;
        return Prepared::Command {
            command: WorldCommand::Operation(CoreCommand::Resize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
                direction: intent.direction,
                mode: resize_mode,
                press_index: 0,
            }),
            ctx: Box::new(FinishCtx::Resize {
                tick,
                correlation,
                edge: intent.edge,
                direction: intent.direction,
                mode: intent.mode,
                origin_token: intent
                    .origin
                    .as_ref()
                    .map(|o| o.token.clone())
                    .unwrap_or_default(),
                from: None,
                explicit: false,
                press_index: 0,
            }),
        };
    }
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let target = match resolve_family(ctx, "resize", tick, &correlation, intent.edge, &origin, obs)
    {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let obs = obs.expect("resolved family implies observation");
    let press_index = {
        let refused = |outcome: &'static str| {
            let mut line = settle(outcome);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            line["window"] = serde_json::Value::from(from.clone());
            Prepared::Deferred(line)
        };
        if state.sticky_of(&member_key) {
            return refused("resize-refused-sticky");
        }
        if engine_is_float(state, &loc.output, &loc.workspace, &from) {
            return refused("resize-refused-floating");
        }
        if !workspace_mode_tiled(state, &loc.output, &loc.workspace) {
            return refused("resize-refused-workspace-floating");
        }
        if let Some(row) = obs.retained.iter().find(|r| r.key == member_key)
            && let Some(cause) = overlay_refusal_for(row)
        {
            return refused(if cause == "fullscreen" {
                "resize-refused-fullscreen"
            } else {
                "resize-refused-maximize"
            });
        }
        if !ctx.areas.iter().any(|a| a.device == loc.output) {
            let mut line = settle("unknown-output");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
        let busy = state
            .world
            .engine()
            .retained_transfers()
            .iter()
            .any(|target| match &target.kind {
                tiler_core::world_report::TransferKind::Window(window) => window.0 == from,
                _ => false,
            });
        if busy {
            return refused("resize-refused-busy");
        }
        if !state.member_tokens.values().any(|token| token == &from) {
            let mut line = settle("unmanaged");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
        let (press_index, repeat) = crate::tiling::resize_repeat_next(
            state.resize_repeat.clone(),
            &from,
            direction_name(intent.direction),
            intent.mode.as_str(),
        );
        state.resize_repeat = Some(repeat);
        press_index
    };
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::Resize {
            window: subject(merged, &from),
            direction: intent.direction,
            mode: resize_mode,
            press_index,
        }),
        ctx: Box::new(FinishCtx::Resize {
            tick,
            correlation,
            edge: intent.edge,
            direction: intent.direction,
            mode: intent.mode,
            origin_token: origin.token.clone(),
            from: Some(from),
            explicit: !merged,
            press_index,
        }),
    }
}

/// Resolve a send's stamped origin to the exact guard identity an
/// explicit subject must carry: owned continuation included, with the
/// member key rechecked against the guard's full lifetime triple.
/// `Err` settles the family's existing `unmanaged` refusal.
fn resolve_send_token(
    ctx: &mut CutCtx<'_>,
    origin: &SnapOrigin,
    obs: &CutObs,
) -> Result<String, ()> {
    let state = &mut *ctx.state;
    let guard = match crate::snapkey::resolve_origin(
        origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { guard, .. } => guard,
        crate::snapkey::OriginVerdict::Reject(_) => {
            state.snap_advance = None;
            return Err(());
        }
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        return Err(());
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        return Err(());
    }
    Ok(guard.token)
}

fn prepare_workspace(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace",
            "op": intent.op.as_str(),
            "index": intent.index,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    match intent.op {
        WorkspaceOp::Select => {
            let command = if intent.index == 0 {
                WorldCommand::SelectTrailing { output: None }
            } else {
                WorldCommand::SelectNumbered {
                    output: None,
                    index: intent.index,
                }
            };
            Prepared::Command {
                command,
                ctx: Box::new(FinishCtx::Select {
                    tick,
                    op: intent.op,
                    index: intent.index,
                    edge: intent.edge,
                    before: ctx.state.world.core_projections().2,
                }),
            }
        }
        WorkspaceOp::Send => {
            let unmanaged = |state: &super::super::TileLoop| {
                Prepared::Deferred(workspace_log(
                    state,
                    tick,
                    intent.op.as_str(),
                    intent.index,
                    intent.edge.as_str(),
                    "unmanaged",
                ))
            };
            if trailing {
                return match obs {
                    Some(_) => Prepared::Command {
                        command: WorldCommand::SendNumbered {
                            window: tiler_core::directional::WindowSubject::CurrentFocus,
                            source: tiler_core::world_report::SendSource::HomeThenAction,
                            index: intent.index,
                            follow: intent.follow,
                        },
                        ctx: Box::new(FinishCtx::SendNumbered {
                            tick,
                            index: intent.index,
                            edge: intent.edge,
                        }),
                    },
                    None => unmanaged(ctx.state),
                };
            }
            let (Some(obs), Some(origin)) = (obs, intent.origin.clone()) else {
                return unmanaged(ctx.state);
            };
            match resolve_send_token(ctx, &origin, obs) {
                Ok(token) => Prepared::Command {
                    command: WorldCommand::SendNumbered {
                        window: subject(merged, &token),
                        source: tiler_core::world_report::SendSource::HomeThenAction,
                        index: intent.index,
                        follow: intent.follow,
                    },
                    ctx: Box::new(FinishCtx::SendNumbered {
                        tick,
                        index: intent.index,
                        edge: intent.edge,
                    }),
                },
                Err(()) => unmanaged(ctx.state),
            }
        }
    }
}

fn prepare_history(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceHistoryIntent,
    _obs: Option<&CutObs>,
) -> Prepared {
    let tick = ctx.state.tick;
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace-history",
            "op": intent.op.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    let command = match intent.op {
        WorkspaceHistoryOp::Previous => WorldCommand::SelectPrevious { output: None },
        WorkspaceHistoryOp::Prev => WorldCommand::SelectRelative {
            output: None,
            delta: -1,
        },
        WorkspaceHistoryOp::Next => WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        },
    };
    Prepared::Command {
        command,
        ctx: Box::new(FinishCtx::History {
            tick,
            op: intent.op,
            edge: intent.edge,
            before: ctx.state.world.core_projections().2,
        }),
    }
}

fn prepare_send_relative(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceSendIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    let target = SendTarget::Relative(intent.delta);
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace-send",
            "delta": intent.delta,
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    let unmanaged = |state: &super::super::TileLoop| {
        Prepared::Deferred(workspace_log(
            state,
            tick,
            target.log_op(),
            target.log_index(),
            intent.edge.as_str(),
            "unmanaged",
        ))
    };
    if trailing {
        return match obs {
            Some(_) => Prepared::Command {
                command: WorldCommand::SendRelative {
                    window: tiler_core::directional::WindowSubject::CurrentFocus,
                    source: tiler_core::world_report::SendSource::HomeThenAction,
                    delta: intent.delta,
                    follow: intent.follow,
                },
                ctx: Box::new(FinishCtx::SendRelative {
                    tick,
                    delta: intent.delta,
                    edge: intent.edge,
                }),
            },
            None => unmanaged(ctx.state),
        };
    }
    let (Some(obs), Some(origin)) = (obs, intent.origin.clone()) else {
        return unmanaged(ctx.state);
    };
    match resolve_send_token(ctx, &origin, obs) {
        Ok(token) => Prepared::Command {
            command: WorldCommand::SendRelative {
                window: subject(merged, &token),
                source: tiler_core::world_report::SendSource::HomeThenAction,
                delta: intent.delta,
                follow: intent.follow,
            },
            ctx: Box::new(FinishCtx::SendRelative {
                tick,
                delta: intent.delta,
                edge: intent.edge,
            }),
        },
        Err(()) => unmanaged(ctx.state),
    }
}

fn prepare_send_directional(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceOutputIntent,
    obs: Option<&CutObs>,
    merged: bool,
    trailing: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    let unmanaged = || {
        Prepared::Deferred(serde_json::json!({
            "event": "workspace-output",
            "tick": tick,
            "direction": direction_name(intent.direction),
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unmanaged",
        }))
    };
    if trailing {
        return match obs {
            Some(_) => Prepared::Command {
                command: WorldCommand::SendDirectional {
                    window: tiler_core::directional::WindowSubject::CurrentFocus,
                    direction: intent.direction,
                    follow: intent.follow,
                },
                ctx: Box::new(FinishCtx::SendDirectional {
                    tick,
                    direction: intent.direction,
                    edge: intent.edge,
                    follow: intent.follow,
                    origin_token: intent.origin.as_ref().map(|o| o.token.clone()),
                }),
            },
            None => unmanaged(),
        };
    }
    let (Some(obs), Some(origin)) = (obs, intent.origin.clone()) else {
        return unmanaged();
    };
    match resolve_send_token(ctx, &origin, obs) {
        Ok(token) => Prepared::Command {
            command: WorldCommand::SendDirectional {
                window: subject(merged, &token),
                direction: intent.direction,
                follow: intent.follow,
            },
            ctx: Box::new(FinishCtx::SendDirectional {
                tick,
                direction: intent.direction,
                edge: intent.edge,
                follow: intent.follow,
                origin_token: Some(origin.token.clone()),
            }),
        },
        Err(()) => unmanaged(),
    }
}

fn prepare_migrate(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceMigrateIntent,
    _obs: Option<&CutObs>,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let refused = |outcome: &str| {
        Prepared::Deferred(serde_json::json!({
            "event": "workspace-migrate",
            "tick": tick,
            "direction": direction_name(intent.direction),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": outcome,
        }))
    };
    if let Some(outcome) = scope_sends::migration_scope_refusal(ctx.state) {
        return refused(outcome);
    }
    Prepared::Command {
        command: WorldCommand::MigrateDirectional {
            direction: intent.direction,
        },
        ctx: Box::new(FinishCtx::Migrate {
            tick,
            direction: intent.direction,
            edge: intent.edge,
        }),
    }
}
