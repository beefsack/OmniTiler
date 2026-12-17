#![forbid(unsafe_code)]
use super::super::{
    SendTarget, direction_name, drop_arrival_verified, log_json_at, note_focus_advance,
    workspace_log,
};
use super::{CommandResult, Direction, SnapOp, WorldCommandOutcome};
use super::{CutCtx, CutObs, FinishCtx, chord_settle, history_log_line};

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_entry(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    finish: FinishCtx,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
    later_select: bool,
    later_history: bool,
) {
    let log_path = ctx.state.log_path.clone();
    match finish {
        FinishCtx::Directional {
            tick,
            correlation,
            op,
            direction,
            edge,
            origin_token,
            from,
            continued,
            member_key,
        } => finish_directional(
            ctx,
            obs,
            &log_path,
            tick,
            &correlation,
            op,
            direction,
            edge,
            origin_token.as_deref(),
            from.as_deref(),
            continued,
            member_key.as_ref(),
            outcome,
            is_final,
        ),
        FinishCtx::NoFocus {
            tick,
            correlation,
            direction,
            edge,
        } => finish_no_focus(
            ctx,
            obs,
            &log_path,
            tick,
            &correlation,
            direction,
            edge,
            outcome,
            is_final,
        ),
        FinishCtx::Maximize {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "maximize-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Maximized,
                "maximize",
            );
        }
        FinishCtx::Fullscreen {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "fullscreen-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Fullscreen,
                "fullscreen",
            );
        }
        FinishCtx::Sticky {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "sticky-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Sticky,
                "sticky",
            );
        }
        FinishCtx::Float {
            tick,
            correlation,
            edge,
            origin_token,
            from,
            is_float,
        } => {
            finish_float(
                ctx,
                &log_path,
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                is_float,
                outcome,
            );
        }
        FinishCtx::Orientation {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            let outcome_str = match outcome {
                Some(reply) => {
                    let changed = obs.is_some_and(|obs| {
                        reply.reply.windows.iter().any(|row| {
                            row.allocation.is_some_and(|alloc| {
                                obs.observed
                                    .iter()
                                    .find(|w| w.token == row.lifetime.0)
                                    .is_none_or(|w| w.visible != alloc)
                            })
                        })
                    });
                    if changed {
                        "orientation-applied"
                    } else {
                        "orientation-noop"
                    }
                }
                None => "orientation-unverified",
            };
            let mut line =
                chord_settle("orientation-toggle", tick, &correlation, edge, outcome_str);
            line["origin"] = serde_json::Value::from(origin_token);
            line["window"] = serde_json::Value::from(from);
            log_json_at(&log_path, line);
        }
        FinishCtx::Resize {
            tick,
            correlation,
            edge,
            direction,
            mode,
            origin_token,
            from,
            press_index,
        } => {
            let outcome_str = if outcome.is_some() {
                "resize-applied"
            } else {
                "resize-unverified"
            };
            let mut line = chord_settle("resize", tick, &correlation, edge, outcome_str);
            line["mode"] = serde_json::Value::from(mode.as_str());
            line["direction"] = serde_json::Value::from(direction_name(direction));
            line["origin"] = serde_json::Value::from(origin_token);
            line["window"] = serde_json::Value::from(from);
            line["press_index"] = serde_json::Value::from(press_index);
            log_json_at(&log_path, line);
        }
        FinishCtx::Select {
            tick,
            op,
            index,
            edge,
            before,
        } => {
            if later_select && outcome.is_some() {
                log_json_at(
                    &log_path,
                    workspace_log(
                        ctx.state,
                        tick,
                        op.as_str(),
                        index,
                        edge.as_str(),
                        "superseded",
                    ),
                );
                return;
            }
            let line = match outcome {
                Some(applied) => {
                    ctx.state.tick += 1;
                    match super::history::resolved_select_view(ctx.state, &before, &applied.reply) {
                        Some((device, view)) => super::history::select_resolved_log(
                            "workspace",
                            tick,
                            &device,
                            &view,
                            op.as_str(),
                            index,
                            edge.as_str(),
                            "ok",
                        ),
                        None => {
                            workspace_log(ctx.state, tick, op.as_str(), index, edge.as_str(), "ok")
                        }
                    }
                }
                None => workspace_log(
                    ctx.state,
                    tick,
                    op.as_str(),
                    index,
                    edge.as_str(),
                    "unverified",
                ),
            };
            log_json_at(&log_path, line);
        }
        FinishCtx::SendNumbered { tick, index, edge } => {
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "ok"
            } else {
                "unverified"
            };
            log_json_at(
                &log_path,
                workspace_log(ctx.state, tick, "send", index, edge.as_str(), outcome_str),
            );
        }
        FinishCtx::SendRelative { tick, delta, edge } => {
            let target = SendTarget::Relative(delta);
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "ok"
            } else {
                "unverified"
            };
            log_json_at(
                &log_path,
                workspace_log(
                    ctx.state,
                    tick,
                    target.log_op(),
                    target.log_index(),
                    edge.as_str(),
                    outcome_str,
                ),
            );
        }
        FinishCtx::SendDirectional {
            tick,
            direction,
            edge,
            follow,
            origin_token,
        } => {
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "send-applied"
            } else {
                "send-unverified"
            };
            log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "workspace-output",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "follow": follow,
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
                    "origin": origin_token,
                }),
            );
        }
        FinishCtx::History {
            tick,
            op,
            edge,
            before,
        } => {
            if later_history && outcome.is_some() {
                log_json_at(
                    &log_path,
                    history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "superseded"),
                );
                return;
            }
            let line = match outcome {
                Some(applied) => {
                    ctx.state.tick += 1;
                    match super::history::resolved_select_view(ctx.state, &before, &applied.reply) {
                        Some((device, view)) => super::history::select_resolved_log(
                            "workspace-history",
                            tick,
                            &device,
                            &view,
                            op.as_str(),
                            0,
                            edge.as_str(),
                            "ok",
                        ),
                        None => history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "ok"),
                    }
                }
                None => history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "unverified"),
            };
            log_json_at(&log_path, line);
        }
        FinishCtx::Migrate {
            tick,
            direction,
            edge,
        } => {
            let outcome_str = if outcome
                .and_then(|reply| reply.result.as_ref())
                .is_some_and(|result| matches!(result, CommandResult::Migration { .. }))
            {
                "migrate-applied"
            } else {
                "migrate-unverified"
            };
            log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "workspace-migrate",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
                }),
            );
        }
    }
}

// Eleven inputs are the settled line's disjoint products; bundling would
// hide which finish facts each toggle family settles against.
#[allow(clippy::too_many_arguments)]
fn finish_toggle(
    _ctx: &mut CutCtx<'_>,
    log_path: &crate::owner_log::OwnerLog,
    event: &str,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin_token: &str,
    from: &str,
    outcome: Option<&WorldCommandOutcome>,
    property: tiler_core::world_report::StateProperty,
    toggle: &'static str,
) {
    let (outcome_str, target) =
        super::keyboard_overlays::state_toggle_labels(outcome, from, property, toggle);
    let mut line = chord_settle(event, tick, correlation, edge, outcome_str);
    line["target"] = serde_json::Value::from(target);
    line["origin"] = serde_json::Value::from(origin_token);
    line["window"] = serde_json::Value::from(from);
    if let Some(CommandResult::Rejected { kind }) =
        outcome.and_then(|outcome| outcome.result.as_ref())
    {
        line["cause"] = serde_json::Value::from(kind.as_str());
    }
    log_json_at(log_path, line);
}

// Nine inputs are the settled line's disjoint products; bundling would
// hide which finish facts the float settle reads.
#[allow(clippy::too_many_arguments)]
fn finish_float(
    ctx: &mut CutCtx<'_>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin_token: &str,
    from: &str,
    is_float: bool,
    outcome: Option<&WorldCommandOutcome>,
) {
    if let Some(outcome) = outcome
        && let Some(row) = outcome
            .reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == from)
        && row.floating
        && let Some(frame) = row.effective_frame.or(row.allocation)
    {
        ctx.state.float_rects.insert(from.to_owned(), frame);
    }
    let (outcome_str, target) = match outcome {
        None => (
            "float-unverified",
            if is_float { "unfloated" } else { "floated" },
        ),
        Some(outcome) => match outcome.result.as_ref() {
            Some(CommandResult::Float { no_space: true, .. }) => ("unfloat-no-space", "floated"),
            Some(CommandResult::Float { rect: Some(_), .. }) => ("float-applied", "floated"),
            Some(CommandResult::Float { rect: None, .. }) => ("unfloat-applied", "unfloated"),
            Some(CommandResult::Rejected { .. }) => ("rejected", "float"),
            _ => ("float-applied", "floated"),
        },
    };
    let mut line = chord_settle("float-toggle", tick, correlation, edge, outcome_str);
    line["origin"] = serde_json::Value::from(origin_token);
    line["window"] = serde_json::Value::from(from);
    line["target"] = serde_json::Value::from(target);
    if let Some(CommandResult::Rejected { kind }) =
        outcome.and_then(|outcome| outcome.result.as_ref())
    {
        line["cause"] = serde_json::Value::from(kind.as_str());
    }
    log_json_at(log_path, line);
}

// Nine inputs are the settled line's disjoint fields; bundling would hide
// which facts the snap settle line carries.
#[allow(clippy::too_many_arguments)]
fn directional_line(
    tick: u64,
    correlation: &str,
    op: SnapOp,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    outcome: &str,
    origin_token: Option<&str>,
    from: Option<&str>,
    continued: bool,
) -> serde_json::Value {
    let mut line = serde_json::json!({
        "event": "snap",
        "tick": tick,
        "correlation": correlation,
        "op": op.as_str(),
        "direction": direction_name(direction),
        "edge": edge.as_str(),
        "disposition": "consumed",
        "outcome": outcome,
    });
    if let Some(token) = origin_token {
        line["origin"] = serde_json::Value::from(token);
    }
    if let Some(window) = from {
        line["window"] = serde_json::Value::from(window);
        line["continued"] = serde_json::Value::from(continued);
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn finish_directional(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    op: SnapOp,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    origin_token: Option<&str>,
    from: Option<&str>,
    continued: bool,
    member_key: Option<&crate::native_guards::WindowKey>,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
) {
    let state = &mut *ctx.state;
    let line_for = |outcome_str: &str| {
        directional_line(
            tick,
            correlation,
            op,
            direction,
            edge,
            outcome_str,
            origin_token,
            from,
            continued,
        )
    };
    if let Some(CommandResult::Directional {
        outcome: dir_outcome,
        target,
        rect,
        cause,
    }) = outcome.and_then(|outcome| outcome.result.clone())
    {
        use tiler_core::world_directional::DirectionalOutcome as O;
        match op {
            SnapOp::Focus => match dir_outcome {
                O::FocusRefusedFloating
                | O::FocusRefusedWorkspaceFloating
                | O::FocusRefusedMaximize
                | O::FocusFloatRetained
                | O::FocusFloatRefusedStale => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if dir_outcome == O::FocusFloatRetained {
                        line["reason"] = serde_json::Value::from("no-target");
                    }
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
                O::FocusFloatApplied => {
                    let Some(target) = target else {
                        state.snap_advance = None;
                        log_json_at(log_path, line_for("focus-float-refused-stale"));
                        return;
                    };
                    if is_final {
                        let verified = obs.is_some_and(|obs| {
                            super::keyboard_directional::foreground_matches(
                                state,
                                &obs.observed,
                                &obs.retained,
                                &target.0,
                            )
                        });
                        if verified {
                            if let Some(obs) = obs {
                                note_focus_advance(state, &obs.observed, &obs.retained, &target.0);
                            }
                            log_json_at(log_path, line_for("focus-float-applied"));
                        } else {
                            state.snap_advance = None;
                            log_json_at(log_path, line_for("focus-unverified"));
                        }
                    } else {
                        log_json_at(log_path, line_for("focus-float-applied"));
                    }
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
            },
            SnapOp::Move => match dir_outcome {
                O::NeedClear => {
                    state.snap_advance = None;
                    let mut line = line_for("move-maximize-clear");
                    line["result"] = serde_json::Value::from("pending");
                    log_json_at(log_path, line);
                }
                O::MoveFloatApplied => {
                    if rect.is_none() {
                        state.snap_advance = None;
                        log_json_at(log_path, line_for("move-float-refused-invalid-geometry"));
                        return;
                    }
                    if is_final && let (Some(obs), Some(from_token)) = (obs, from) {
                        if super::keyboard_directional::foreground_matches(
                            state,
                            &obs.observed,
                            &obs.retained,
                            from_token,
                        ) {
                            note_focus_advance(state, &obs.observed, &obs.retained, from_token);
                        } else {
                            state.snap_advance = None;
                        }
                    }
                    let mut line = line_for("move-float-dispatched");
                    line["core_outcome"] = serde_json::Value::from("move-float-applied");
                    log_json_at(log_path, line);
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
            },
        }
        return;
    }
    // Tiled world outcome: the final entry verifies arrival and the
    // foreground exactly as the former sequential dispatcher; a
    // non-final entry settles from admission alone (its effect rides
    // the cut's final incorporated reply).
    match op {
        SnapOp::Focus => {
            let target = outcome.and_then(|outcome| {
                outcome
                    .reply
                    .focus_request
                    .as_ref()
                    .filter(|request| {
                        request.cause
                            == tiler_core::world_report::FocusRequestCause::ExplicitCommand
                    })
                    .map(|request| request.target.0.clone())
            });
            let Some(target) = target else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("unchanged"));
                return;
            };
            let outcome_str = if is_final {
                let verified = obs.is_some_and(|obs| {
                    super::keyboard_directional::foreground_matches(
                        state,
                        &obs.observed,
                        &obs.retained,
                        &target,
                    )
                });
                if verified {
                    if let Some(obs) = obs {
                        note_focus_advance(state, &obs.observed, &obs.retained, &target);
                    }
                    "focus-ok"
                } else {
                    state.snap_advance = None;
                    "focus-unverified"
                }
            } else {
                "focus-ok"
            };
            log_json_at(log_path, line_for(outcome_str));
        }
        SnapOp::Move => {
            let Some(reply) = outcome.map(|outcome| &outcome.reply) else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            };
            if !is_final {
                log_json_at(log_path, line_for("move-applied"));
                return;
            }
            let (Some(obs), Some(from_token), Some(key)) = (obs, from, member_key) else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            };
            let arrived = drop_arrival_verified(
                state, ctx.me, ctx.fulls, ctx.areas, reply, from_token, key.hwnd, None,
            );
            if !arrived {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            }
            if let Some(target_frame) = reply
                .windows
                .iter()
                .find(|w| w.lifetime.0 == from_token)
                .and_then(|row| row.effective_frame)
            {
                let changed = obs
                    .observed
                    .iter()
                    .find(|w| w.token == from_token)
                    .is_none_or(|w| w.visible != target_frame);
                if !changed {
                    state.snap_advance = None;
                    log_json_at(log_path, line_for("move-noop"));
                    return;
                }
            }
            if super::keyboard_directional::foreground_matches(
                state,
                &obs.observed,
                &obs.retained,
                from_token,
            ) {
                note_focus_advance(state, &obs.observed, &obs.retained, from_token);
            } else {
                state.snap_advance = None;
            }
            log_json_at(log_path, line_for("move-applied"));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_no_focus(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
) {
    let state = &mut *ctx.state;
    let line_for = |outcome_str: &str| {
        serde_json::json!({
            "event": "snap",
            "tick": tick,
            "correlation": correlation,
            "op": "focus",
            "direction": direction_name(direction),
            "edge": edge.as_str(),
            "disposition": "consumed",
            "outcome": outcome_str,
        })
    };
    if let Some(CommandResult::Directional {
        outcome: dir_outcome,
        cause,
        ..
    }) = outcome.and_then(|outcome| outcome.result.clone())
    {
        state.snap_advance = None;
        let mut line = line_for(dir_outcome.as_str());
        if let Some(cause) = cause {
            line["cause"] = serde_json::Value::from(cause);
        }
        log_json_at(log_path, line);
        return;
    }
    let target = outcome.and_then(|outcome| {
        outcome
            .reply
            .focus_request
            .as_ref()
            .filter(|request| {
                request.cause == tiler_core::world_report::FocusRequestCause::ExplicitCommand
            })
            .map(|request| request.target.0.clone())
    });
    let Some(target) = target else {
        state.snap_advance = None;
        log_json_at(log_path, line_for("unchanged"));
        return;
    };
    let outcome_str = if is_final {
        let verified = obs.is_some_and(|obs| {
            super::keyboard_directional::foreground_matches(
                state,
                &obs.observed,
                &obs.retained,
                &target,
            )
        });
        if verified {
            if let Some(obs) = obs {
                note_focus_advance(state, &obs.observed, &obs.retained, &target);
            }
            "focus-ok"
        } else {
            state.snap_advance = None;
            "focus-unverified"
        }
    } else {
        "focus-ok"
    };
    log_json_at(log_path, line_for(outcome_str));
}
