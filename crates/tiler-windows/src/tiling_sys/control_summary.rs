#![forbid(unsafe_code)]
//! On-demand sanitized world summary for the S1 control plane
//! (`GetSanitizedWorldSummary` v1).
//!
//! Builds ONLY on demand from the borrowed last applied reply
//! (`WorldOwner::last_reply`) plus facts already cached on `TileLoop` by
//! the ordinary tick. No new capture work, no shell reads, no additional
//! probes, no titles, raw HWNDs, lifetimes, paths, or device ids are ever
//! read or emitted here: unproven observed facts stay `null`, never guessed.
//! The full value is always returned; any byte cap is the caller's pipe
//! concern, never a silent truncation here.
//!
//! Wire shape mirrors the Linux broker v1 writer
//! (`tiler-broker/world_broker/diagnostics.rs`) field-for-field, in the
//! same serde field order, so `tiler-settings` closed-world validation
//! (`diagnostics/world.rs`) accepts it unchanged. One deliberate
//! divergence: the broker derives `workspace_mode` from its engine
//! capability (`host_owned`); Windows workspaces are always virtualised
//! (this adapter owns no native desktops), so the mode is always
//! `"virtualised"` here. No shared broker change is required.

use std::collections::HashMap;

use serde::Serialize;
use tiler_core::world_report::{HoldReason, WindowDesire, WorldReplyV4};

use super::TileLoop;

/// Schema version of the sanitized world summary (v1).
const SCHEMA_VERSION: u64 = 1;

#[derive(Serialize)]
struct WorldSummaryV1 {
    schema_version: u64,
    outputs: Vec<SummaryOutput>,
    windows: Vec<SummaryWindow>,
}

#[derive(Serialize)]
struct SummaryOutput {
    opaque_id: String,
    workspace_count: usize,
    workspace_mode: WorkspaceMode,
    active_workspace_index: Option<usize>,
    workspaces: Vec<SummaryWorkspace>,
}

// Closed validator token set, mirroring the broker/settings types.
// Windows owns no native desktops, so only `Virtualised` is ever
// constructed; the closed set is re-checked against the settings
// projection at import time rather than carried as a dead variant.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
enum WorkspaceMode {
    Virtualised,
}

#[derive(Serialize)]
struct SummaryWorkspace {
    index: usize,
    tiled: usize,
    floating: usize,
    fullscreen: usize,
    sticky: usize,
    held: usize,
}

#[derive(Serialize)]
struct SummaryWindow {
    opaque_id: String,
    output: Option<String>,
    workspace_index: Option<usize>,
    app_class_or_hash: Option<String>,
    state: SummaryWindowState,
    rect: Option<[i32; 4]>,
    hold_or_refusal_reason: Option<&'static str>,
}

#[derive(Serialize)]
struct SummaryWindowState {
    tiled: bool,
    floating: bool,
    minimized: Option<bool>,
    maximized: Option<bool>,
    fullscreen: Option<bool>,
    sticky: Option<bool>,
}

/// Build the sanitized v1 world summary string on demand.
///
/// Before any ready reply has been applied this returns the empty v1
/// shape (`outputs: []`, `windows: []`), matching the broker's
/// pre-ready endpoint. Otherwise it projects the borrowed
/// `WorldOwner::last_reply()` into the closed v1 shape: outputs keep
/// reply order, workspaces sort by their reply `order` per output, and
/// opaque ids are the exact indexed forms `out-{i}` / `w-{i}` the
/// settings validator requires. Observed per-window facts come only
/// from caches the tick already maintains (`overlay_now`, `diag_class`,
/// `minimized_omitted`, `member_tokens`); anything unproven is `null`.
#[must_use]
pub(super) fn world_summary(state: &TileLoop) -> String {
    let summary = state
        .world
        .last_reply()
        .filter(|reply| reply.ready)
        .map_or_else(
            || WorldSummaryV1 {
                schema_version: SCHEMA_VERSION,
                outputs: Vec::new(),
                windows: Vec::new(),
            },
            |reply| build_summary(state, reply),
        );
    serde_json::to_string(&summary).expect("summary DTOs contain only JSON-native values")
}

fn build_summary(state: &TileLoop, reply: &WorldReplyV4) -> WorldSummaryV1 {
    let minimized_keys: std::collections::HashSet<&str> = state
        .minimized_omitted
        .iter()
        .filter_map(|key| state.member_tokens.get(key).map(String::as_str))
        .collect();

    let output_index: HashMap<&str, usize> = reply
        .outputs
        .iter()
        .enumerate()
        .map(|(index, output)| (output.output.0.as_str(), index))
        .collect();

    // Group workspaces per owning output, sorted by reply order. A
    // workspace naming an unknown output has no indexed home and is
    // dropped (its windows then report null output/workspace_index),
    // never invented into a fabricated output row.
    let mut workspaces_by_output: Vec<Vec<&tiler_core::world_report::WorkspaceDesire>> =
        (0..reply.outputs.len()).map(|_| Vec::new()).collect();
    for workspace in &reply.workspaces {
        if let Some(&index) = output_index.get(workspace.output.0.as_str()) {
            workspaces_by_output[index].push(workspace);
        }
    }
    for rows in &mut workspaces_by_output {
        rows.sort_by_key(|workspace| workspace.order);
    }

    let workspace_pos: HashMap<(&str, &str), (usize, usize)> = workspaces_by_output
        .iter()
        .enumerate()
        .flat_map(|(output_pos, rows)| {
            rows.iter().enumerate().map(move |(index, workspace)| {
                (
                    (workspace.output.0.as_str(), workspace.id.as_str()),
                    (output_pos, index),
                )
            })
        })
        .collect();

    let mut outputs: Vec<SummaryOutput> = workspaces_by_output
        .iter()
        .enumerate()
        .map(|(output_pos, rows)| {
            let active_workspace_index = reply.outputs[output_pos]
                .logical_view
                .as_deref()
                .and_then(|view| rows.iter().position(|workspace| workspace.id == view));
            SummaryOutput {
                opaque_id: format!("out-{output_pos}"),
                workspace_count: rows.len(),
                // Windows owns no native desktops: always virtualised.
                // (Broker diverges by deriving this from its engine
                // capability; same closed token set.)
                workspace_mode: WorkspaceMode::Virtualised,
                active_workspace_index,
                workspaces: rows
                    .iter()
                    .enumerate()
                    .map(|(index, _)| SummaryWorkspace {
                        index,
                        tiled: 0,
                        floating: 0,
                        fullscreen: 0,
                        sticky: 0,
                        held: 0,
                    })
                    .collect(),
            }
        })
        .collect();

    let mut windows: Vec<SummaryWindow> = Vec::with_capacity(reply.windows.len());
    for (index, window) in reply.windows.iter().enumerate() {
        let output = window.output.0.as_str();
        let home = workspace_pos
            .get(&(output, window.workspace.as_str()))
            .copied();
        let row = summary_window(
            state,
            window,
            index,
            output_index.get(output).copied(),
            home.map(|(_, index)| index),
            &minimized_keys,
        );
        if let Some((output_pos, workspace_pos)) = home {
            let counts = &mut outputs[output_pos].workspaces[workspace_pos];
            if row.state.tiled {
                counts.tiled = counts.tiled.saturating_add(1);
            }
            if window.floating {
                counts.floating = counts.floating.saturating_add(1);
            }
            if row.state.fullscreen == Some(true) {
                counts.fullscreen = counts.fullscreen.saturating_add(1);
            }
            if row.hold_or_refusal_reason.is_some() {
                counts.held = counts.held.saturating_add(1);
            }
        }
        windows.push(row);
    }

    WorldSummaryV1 {
        schema_version: SCHEMA_VERSION,
        outputs,
        windows,
    }
}

fn summary_window(
    state: &TileLoop,
    window: &WindowDesire,
    index: usize,
    output: Option<usize>,
    workspace_index: Option<usize>,
    minimized_keys: &std::collections::HashSet<&str>,
) -> SummaryWindow {
    let lifetime = window.lifetime.0.as_str();
    let hold_or_refusal_reason = window_hold_reason(window);

    // Cached observed facts only (refreshed by the ordinary tick;
    // absence means unknown, never a guess):
    // - `overlay_now` carries the last observed (maximized, fullscreen)
    //   pair per live token; a missing entry is unknown.
    // - `diag_class` carries the emission-fenced class per token, with
    //   an empty string marking an identity break (unknown). It is
    //   re-validated against the same strict grammar the broker and
    //   the settings validator enforce, so a hostile or title-like
    //   class drops to null instead of smuggling text through.
    // - `minimized_omitted` is keyed by member key; the token joins
    //   through `member_tokens`. A held-minimized reply row or an
    //   omission is positive proof; absence stays unknown.
    // Windows has no native sticky fact (capture publishes `None`);
    // core-side sticky composes through suppression which this
    // summary never invents, so sticky is always honestly null.
    let (maximized, fullscreen) = match state.overlay_now.get(lifetime) {
        Some(&(maximized, fullscreen)) => (Some(maximized), Some(fullscreen)),
        None => (None, None),
    };
    let minimized = if hold_or_refusal_reason == Some(HoldReason::Minimized.as_str())
        || minimized_keys.contains(lifetime)
    {
        Some(true)
    } else {
        None
    };
    let app_class_or_hash = state
        .diag_class
        .get(lifetime)
        .filter(|class| allowlisted_app_text(class))
        .cloned();

    // Positive tiled evidence, mirroring the broker: an explicit typed
    // allocation, not float-classified, no hold, and not a known
    // fullscreen/sticky/minimized row. (`sticky` is always unknown on
    // Windows, so it never blocks; unknown maximized never blocks
    // either, exactly as on the broker.)
    let tiled = window.allocation.is_some()
        && !window.floating
        && hold_or_refusal_reason.is_none()
        && minimized != Some(true)
        && fullscreen != Some(true);

    SummaryWindow {
        opaque_id: format!("w-{index}"),
        output: output.map(|index| format!("out-{index}")),
        workspace_index,
        app_class_or_hash,
        state: SummaryWindowState {
            tiled,
            floating: window.floating,
            minimized,
            maximized,
            fullscreen,
            sticky: None,
        },
        rect: window
            .effective_frame
            .map(|rect| [rect.x, rect.y, rect.w, rect.h]),
        hold_or_refusal_reason,
    }
}

/// Typed hold/refusal reason from the accepted row's authorities.
/// Priority matches the broker writer: membership hold, frame hold,
/// then the first held state target. Only closed `HoldReason` tokens
/// are ever emitted, so the settings validator's token check passes
/// by construction.
fn window_hold_reason(window: &WindowDesire) -> Option<&'static str> {
    window
        .membership_authority
        .hold_reason()
        .or_else(|| window.frame_authority.hold_reason())
        .or_else(|| {
            window
                .state
                .iter()
                .find_map(|target| target.authority.hold_reason())
        })
        .map(HoldReason::as_str)
}

/// Strict app-class grammar, identical to the broker writer and the
/// settings validator: bounded ASCII alphanumeric plus `.`, `_`, `-`,
/// starting and ending alphanumeric, never a `..` fragment. Anything
/// else (titles, paths, empty identity-break marks) drops to null.
fn allowlisted_app_text(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !value.contains("..")
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[cfg(test)]
#[path = "control_summary_tests.rs"]
mod tests;
