#![forbid(unsafe_code)]
use super::super::{
    SendTarget, direction_name, drop_arrival_verified, log_json_at, note_focus_advance,
    workspace_log,
};
use super::{CommandResult, Direction, SnapOp, WorldCommandOutcome};
use super::{CutCtx, CutObs, FinishCtx, chord_settle, history_log_line};

/// Typed per-entry refusal cause: an accepted slot carrying
/// `Rejected` refused without mutation, so no finish branch may
/// report applied/ok from slot presence alone.
fn rejected_kind(outcome: Option<&WorldCommandOutcome>) -> Option<&'static str> {
    match outcome.and_then(|outcome| outcome.result.as_ref()) {
        Some(CommandResult::Rejected { kind }) => Some(kind.as_str()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_entry(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    finish: FinishCtx,
    outcome: Option<&WorldCommandOutcome>,
    cmd_seq: Option<u64>,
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
            explicit,
            trailing,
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
            explicit,
            trailing,
            cmd_seq,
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
            cmd_seq,
            outcome,
            is_final,
        ),
        FinishCtx::Maximize {
            tick,
            correlation,
            edge,
            origin_token,
            from,
            explicit,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "maximize-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                from.as_deref(),
                explicit,
                cmd_seq,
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
            explicit,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "fullscreen-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                from.as_deref(),
                explicit,
                cmd_seq,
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
            explicit,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "sticky-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                from.as_deref(),
                explicit,
                cmd_seq,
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
            explicit,
            is_float,
        } => {
            finish_float(
                ctx,
                &log_path,
                tick,
                &correlation,
                edge,
                &origin_token,
                from.as_deref(),
                explicit,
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
            explicit,
        } => {
            let rejected = rejected_kind(outcome);
            let outcome_str = if rejected.is_some() {
                "orientation-refused"
            } else {
                match outcome {
                    // No typed orientation result or state witness
                    // exists: every slot shares the cut's final reply,
                    // so an allocation change against the pre-cut
                    // observation is attributable to orientation only
                    // for a sole-command (explicit singleton) cut. In a
                    // merged cut an earlier or later command may own
                    // the change, so the truthful label is unverified,
                    // never applied/noop guessed from the shared reply.
                    Some(reply) if explicit => {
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
                    _ => "orientation-unverified",
                }
            };
            let mut line =
                chord_settle("orientation-toggle", tick, &correlation, edge, outcome_str);
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            if !origin_token.is_empty() {
                line["origin"] = serde_json::Value::from(origin_token);
            }
            if explicit && let Some(from) = from.as_deref() {
                line["window"] = serde_json::Value::from(from);
            }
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
            explicit,
            press_index,
        } => {
            let rejected = rejected_kind(outcome);
            let outcome_str = if rejected.is_some() {
                "resize-refused"
            } else if outcome.is_some() {
                "resize-applied"
            } else {
                "resize-unverified"
            };
            let mut line = chord_settle("resize", tick, &correlation, edge, outcome_str);
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            line["mode"] = serde_json::Value::from(mode.as_str());
            line["direction"] = serde_json::Value::from(direction_name(direction));
            if !origin_token.is_empty() {
                line["origin"] = serde_json::Value::from(origin_token);
            }
            if explicit && let Some(from) = from.as_deref() {
                line["window"] = serde_json::Value::from(from);
            }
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
            let rejected = rejected_kind(outcome);
            if (later_select || later_history) && outcome.is_some() && rejected.is_none() {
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
                    if let Some(cause) = rejected {
                        let mut line = workspace_log(
                            ctx.state,
                            tick,
                            op.as_str(),
                            index,
                            edge.as_str(),
                            "rejected",
                        );
                        line["cause"] = serde_json::Value::from(cause);
                        line
                    } else {
                        match super::history::resolved_select_view(
                            ctx.state,
                            &before,
                            &applied.reply,
                        ) {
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
                            None => workspace_log(
                                ctx.state,
                                tick,
                                op.as_str(),
                                index,
                                edge.as_str(),
                                "ok",
                            ),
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
            let rejected = rejected_kind(outcome);
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                if rejected.is_some() { "rejected" } else { "ok" }
            } else {
                "unverified"
            };
            let mut line =
                workspace_log(ctx.state, tick, "send", index, edge.as_str(), outcome_str);
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            log_json_at(&log_path, line);
        }
        FinishCtx::SendRelative { tick, delta, edge } => {
            let target = SendTarget::Relative(delta);
            let rejected = rejected_kind(outcome);
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                if rejected.is_some() { "rejected" } else { "ok" }
            } else {
                "unverified"
            };
            let mut line = workspace_log(
                ctx.state,
                tick,
                target.log_op(),
                target.log_index(),
                edge.as_str(),
                outcome_str,
            );
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            log_json_at(&log_path, line);
        }
        FinishCtx::SendDirectional {
            tick,
            direction,
            edge,
            follow,
            origin_token,
        } => {
            let rejected = rejected_kind(outcome);
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                if rejected.is_some() {
                    "send-refused"
                } else {
                    "send-applied"
                }
            } else {
                "send-unverified"
            };
            let mut line = serde_json::json!({
                    "event": "workspace-output",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "follow": follow,
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
            });
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            if let Some(origin_token) = origin_token {
                line["origin"] = serde_json::Value::from(origin_token);
            }
            log_json_at(&log_path, line);
        }
        FinishCtx::History {
            tick,
            op,
            edge,
            before,
        } => {
            let rejected = rejected_kind(outcome);
            if (later_select || later_history) && outcome.is_some() && rejected.is_none() {
                log_json_at(
                    &log_path,
                    history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "superseded"),
                );
                return;
            }
            let line = match outcome {
                Some(applied) => {
                    ctx.state.tick += 1;
                    if let Some(cause) = rejected {
                        let mut line = history_log_line(
                            ctx.state,
                            tick,
                            op.as_str(),
                            edge.as_str(),
                            "rejected",
                        );
                        line["cause"] = serde_json::Value::from(cause);
                        line
                    } else {
                        match super::history::resolved_select_view(
                            ctx.state,
                            &before,
                            &applied.reply,
                        ) {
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
                            None => {
                                history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "ok")
                            }
                        }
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
            // The outcome vocabulary stays `migrate-unverified` for a
            // typed refusal (the CLI route in `migration.rs` settles
            // the same token, and both routes share one settle
            // vocabulary); the typed core refusal cause is carried in
            // `cause` so the refusal is never a bare guess.
            let rejected = rejected_kind(outcome);
            let outcome_str = if outcome
                .and_then(|reply| reply.result.as_ref())
                .is_some_and(|result| matches!(result, CommandResult::Migration { .. }))
            {
                "migrate-applied"
            } else {
                "migrate-unverified"
            };
            let mut line = serde_json::json!({
                    "event": "workspace-migrate",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
            });
            if let Some(cause) = rejected {
                line["cause"] = serde_json::Value::from(cause);
            }
            log_json_at(&log_path, line);
        }
    }
}

// Twelve inputs are the settled line's disjoint products; bundling would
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
    from: Option<&str>,
    explicit: bool,
    cmd_seq: Option<u64>,
    outcome: Option<&WorldCommandOutcome>,
    property: tiler_core::world_report::StateProperty,
    toggle: &'static str,
) {
    // Executed window: the correlated result first, then the state
    // target this entry's sequence minted, then (explicit singletons
    // only) the named subject. No matching row means no invented
    // target: labels stay generic and `window` is omitted.
    let executed = match outcome.and_then(|outcome| outcome.result.as_ref()) {
        Some(CommandResult::Maximize { window, .. }) => Some(window.0.clone()),
        _ if explicit => from.map(str::to_owned),
        _ => outcome.and_then(|outcome| {
            outcome
                .reply
                .windows
                .iter()
                .find(|row| {
                    row.state.iter().any(|target| {
                        target.property == property
                            && cmd_seq.is_some()
                            && target.command_seq == cmd_seq
                    })
                })
                .map(|row| row.lifetime.0.clone())
        }),
    };
    let (outcome_str, target) = super::keyboard_overlays::state_toggle_labels(
        outcome,
        executed.as_deref().unwrap_or(""),
        property,
        toggle,
    );
    let mut line = chord_settle(event, tick, correlation, edge, outcome_str);
    line["target"] = serde_json::Value::from(target);
    if !origin_token.is_empty() {
        line["origin"] = serde_json::Value::from(origin_token);
    }
    if let Some(window) = executed {
        line["window"] = serde_json::Value::from(window);
    }
    if let Some(CommandResult::Rejected { kind }) =
        outcome.and_then(|outcome| outcome.result.as_ref())
    {
        line["cause"] = serde_json::Value::from(kind.as_str());
    }
    log_json_at(log_path, line);
}

// Ten inputs are the settled line's disjoint products; bundling would
// hide which finish facts the float settle reads.
#[allow(clippy::too_many_arguments)]
fn finish_float(
    ctx: &mut CutCtx<'_>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin_token: &str,
    from: Option<&str>,
    explicit: bool,
    is_float: Option<bool>,
    outcome: Option<&WorldCommandOutcome>,
) {
    // Cache the executed window's frame under its own token: preceding
    // commands in the cut may have retargeted the float onto a window
    // other than the stamped one.
    let executed = match outcome.and_then(|outcome| outcome.result.as_ref()) {
        Some(CommandResult::Float { window, rect, .. }) => {
            if let Some(frame) = outcome
                .and_then(|outcome| {
                    outcome
                        .reply
                        .windows
                        .iter()
                        .find(|row| row.lifetime.0 == window.0)
                        .and_then(|row| row.effective_frame.or(row.allocation))
                })
                .or(*rect)
            {
                ctx.state.float_rects.insert(window.0.clone(), frame);
            }
            Some(window.0.clone())
        }
        _ => None,
    };
    let logged_window = executed.as_deref().or(if explicit { from } else { None });
    let (outcome_str, target) = match outcome {
        None => (
            "float-unverified",
            match is_float {
                Some(true) => "unfloated",
                Some(false) => "floated",
                None => "float",
            },
        ),
        Some(outcome) => match outcome.result.as_ref() {
            Some(CommandResult::Float { no_space: true, .. }) => ("unfloat-no-space", "floated"),
            Some(CommandResult::Float { rect: Some(_), .. }) => ("float-applied", "floated"),
            Some(CommandResult::Float { rect: None, .. }) => ("unfloat-applied", "unfloated"),
            Some(CommandResult::Rejected { .. }) => ("rejected", "float"),
            // A typed result that is not this entry's Float decision
            // never proves application; only the result-less executed
            // slot keeps the applied vocabulary.
            Some(_) => ("float-unverified", "floated"),
            None => ("float-applied", "floated"),
        },
    };
    let mut line = chord_settle("float-toggle", tick, correlation, edge, outcome_str);
    if !origin_token.is_empty() {
        line["origin"] = serde_json::Value::from(origin_token);
    }
    if let Some(window) = logged_window {
        line["window"] = serde_json::Value::from(window);
    }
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

/// Focus-request target correlated to this entry's own command
/// sequence: an explicit-command request minted by another entry (or a
/// retained automatic request) never names this entry's mover.
fn correlated_focus_target(
    outcome: Option<&WorldCommandOutcome>,
    cmd_seq: Option<u64>,
) -> Option<String> {
    outcome?
        .reply
        .focus_request
        .as_ref()
        .filter(|request| {
            request.cause == tiler_core::world_report::FocusRequestCause::ExplicitCommand
                && cmd_seq.is_some()
                && request.cmd_seq == cmd_seq
        })
        .and_then(|request| request.target.window_id().map(|window| window.0.clone()))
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
    explicit: bool,
    trailing: bool,
    cmd_seq: Option<u64>,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
) {
    let state = &mut *ctx.state;
    // Focus settles log the stamped subject only when it still names
    // the execution subject; trailing entries log no window there.
    // Move settles log the actual mover instead (below).
    let subject_window = if trailing { None } else { from };
    let line_for = |outcome_str: &str, window: Option<&str>| {
        directional_line(
            tick,
            correlation,
            op,
            direction,
            edge,
            outcome_str,
            origin_token,
            window,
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
                    let mut line = line_for(dir_outcome.as_str(), subject_window);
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
                        log_json_at(
                            log_path,
                            line_for("focus-float-refused-stale", subject_window),
                        );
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
                            log_json_at(log_path, line_for("focus-float-applied", subject_window));
                        } else {
                            state.snap_advance = None;
                            log_json_at(log_path, line_for("focus-unverified", subject_window));
                        }
                    } else {
                        log_json_at(log_path, line_for("focus-float-applied", subject_window));
                    }
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str(), subject_window);
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
            },
            SnapOp::Move => match dir_outcome {
                O::NeedClear => {
                    state.snap_advance = None;
                    let clear_window = target
                        .as_ref()
                        .map(|window| window.0.as_str())
                        .or(subject_window);
                    let mut line = line_for("move-maximize-clear", clear_window);
                    line["result"] = serde_json::Value::from("pending");
                    log_json_at(log_path, line);
                }
                O::MoveFloatApplied => {
                    // The result target is the window core actually
                    // moved; only an explicit singleton may fall back
                    // to the stamped subject.
                    let actual = target.as_ref().map(|window| window.0.clone()).or_else(|| {
                        if explicit {
                            from.map(str::to_owned)
                        } else {
                            None
                        }
                    });
                    if rect.is_none() {
                        state.snap_advance = None;
                        log_json_at(
                            log_path,
                            line_for("move-float-refused-invalid-geometry", actual.as_deref()),
                        );
                        return;
                    }
                    if is_final && let (Some(obs), Some(actual_token)) = (obs, actual.as_deref()) {
                        if super::keyboard_directional::foreground_matches(
                            state,
                            &obs.observed,
                            &obs.retained,
                            actual_token,
                        ) {
                            note_focus_advance(state, &obs.observed, &obs.retained, actual_token);
                        } else {
                            state.snap_advance = None;
                        }
                    } else if is_final {
                        state.snap_advance = None;
                    }
                    let mut line = line_for("move-float-dispatched", actual.as_deref());
                    line["core_outcome"] = serde_json::Value::from("move-float-applied");
                    log_json_at(log_path, line);
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str(), subject_window);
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
            let rejected = rejected_kind(outcome);
            let target = if rejected.is_some() {
                None
            } else {
                correlated_focus_target(outcome, cmd_seq)
            };
            let Some(target) = target else {
                // Non-final admitted focus: every slot shares the
                // cut's final reply, whose focus request correlates
                // only to the final entry, so a missing correlated
                // target is not "unchanged" and must not clear the
                // advance. Settling focus-ok claims admission only -
                // the final entry performs native verification.
                if rejected.is_none() && !is_final && outcome.is_some() {
                    log_json_at(log_path, line_for("focus-ok", subject_window));
                    return;
                }
                state.snap_advance = None;
                let mut line = line_for("unchanged", subject_window);
                if let Some(cause) = rejected {
                    line["cause"] = serde_json::Value::from(cause);
                }
                log_json_at(log_path, line);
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
            log_json_at(log_path, line_for(outcome_str, subject_window));
        }
        SnapOp::Move => {
            // Actual mover: this entry's sequence-correlated focus
            // request names the window core moved; only an explicit
            // singleton may fall back to the stamped subject. The
            // settle row's `window` is the mover, `origin` stays the
            // stamped chord origin.
            // A refused entry never verifies arrival against a
            // fallback subject: pre-existing frame drift is not this
            // command's move.
            let rejected = rejected_kind(outcome);
            let actual = if rejected.is_some() {
                None
            } else {
                correlated_focus_target(outcome, cmd_seq).or_else(|| {
                    if explicit {
                        from.map(str::to_owned)
                    } else {
                        None
                    }
                })
            };
            let Some(reply) = outcome.map(|outcome| &outcome.reply) else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified", actual.as_deref()));
                return;
            };
            if let Some(cause) = rejected {
                state.snap_advance = None;
                let mut line = line_for("move-unverified", subject_window);
                line["cause"] = serde_json::Value::from(cause);
                log_json_at(log_path, line);
                return;
            }
            if !is_final {
                log_json_at(
                    log_path,
                    line_for("move-applied", actual.as_deref().or(subject_window)),
                );
                return;
            }
            let Some(obs) = obs else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified", actual.as_deref()));
                return;
            };
            let Some(actual_token) = actual.as_deref() else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified", None));
                return;
            };
            let mover_hwnd = state
                .member_tokens
                .iter()
                .find(|(_, token)| token.as_str() == actual_token)
                .map(|(key, _)| key.hwnd)
                .or_else(|| {
                    if explicit && from == Some(actual_token) {
                        member_key.map(|key| key.hwnd)
                    } else {
                        None
                    }
                });
            let Some(mover_hwnd) = mover_hwnd else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified", Some(actual_token)));
                return;
            };
            let arrived = drop_arrival_verified(
                state,
                ctx.me,
                ctx.fulls,
                ctx.areas,
                reply,
                actual_token,
                mover_hwnd,
                None,
            );
            if !arrived {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified", Some(actual_token)));
                return;
            }
            if let Some(target_frame) = reply
                .windows
                .iter()
                .find(|w| w.lifetime.0 == actual_token)
                .and_then(|row| row.effective_frame)
            {
                let changed = obs
                    .observed
                    .iter()
                    .find(|w| w.token == actual_token)
                    .is_none_or(|w| w.visible != target_frame);
                if !changed {
                    state.snap_advance = None;
                    log_json_at(log_path, line_for("move-noop", Some(actual_token)));
                    return;
                }
            }
            if super::keyboard_directional::foreground_matches(
                state,
                &obs.observed,
                &obs.retained,
                actual_token,
            ) {
                note_focus_advance(state, &obs.observed, &obs.retained, actual_token);
            } else {
                state.snap_advance = None;
            }
            log_json_at(log_path, line_for("move-applied", Some(actual_token)));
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
    cmd_seq: Option<u64>,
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
    let rejected = rejected_kind(outcome);
    let target = if rejected.is_some() {
        None
    } else {
        correlated_focus_target(outcome, cmd_seq)
    };
    let Some(target) = target else {
        // Non-final admitted focus: see `finish_directional` - the
        // shared final reply cannot correlate this entry's target, so
        // settle focus-ok on admission and keep the advance; native
        // verification belongs to the final entry only.
        if rejected.is_none() && !is_final && outcome.is_some() {
            log_json_at(log_path, line_for("focus-ok"));
            return;
        }
        state.snap_advance = None;
        let mut line = line_for("unchanged");
        if let Some(cause) = rejected {
            line["cause"] = serde_json::Value::from(cause);
        }
        log_json_at(log_path, line);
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
