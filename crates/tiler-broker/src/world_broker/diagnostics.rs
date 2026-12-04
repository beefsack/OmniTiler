//! Read-only sanitized world summary assembled from a compact typed capture
//! retention.
//!
//! Capture acceptance retains only the minimum needed for a later control
//! read: opaque internal join keys, typed allocation/classification facts,
//! nullable observed state, and an already-sanitized app identity. Raw app
//! labels, titles, paths, native handles, output connector names, and
//! workspace ids are dropped at the capture boundary. Map construction,
//! workspace sorting/counting, alias generation, and JSON conversion all run
//! on the control read, never on the capture hot path.

use std::collections::HashMap;

use serde_json::json;

use tiler_core::world_report::{HoldReason, WindowDesire, WindowFact, WorldReplyV4};

/// Schema version of the sanitized world summary.
pub const WORLD_SUMMARY_SCHEMA_VERSION: u64 = 1;

/// Same compact serde encoding the summary endpoint returns before any
/// accepted ready world exists.
#[must_use]
pub fn empty_world_summary() -> String {
    json!({
        "schema_version": WORLD_SUMMARY_SCHEMA_VERSION,
        "outputs": [],
        "windows": [],
    })
    .to_string()
}

/// Compact capture-owned retention consumed by the control read. It carries
/// no raw labels: app identity is sanitized before insertion, and every
/// other string is an opaque internal join key that the summary never emits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DiagnosticsInput {
    outputs: Vec<SummaryOutputSeed>,
    workspaces: Vec<SummaryWorkspaceSeed>,
    windows: Vec<SummaryWindowSeed>,
    observed: Vec<ObservedWindowSeed>,
}

/// Accepted output identity plus the logical view shown there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryOutputSeed {
    output: String,
    logical_view: Option<String>,
}

/// Accepted workspace identity and stable output order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryWorkspaceSeed {
    id: String,
    output: String,
    order: usize,
}

/// Accepted window classification and geometry, without raw observed labels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryWindowSeed {
    lifetime: String,
    output: String,
    workspace: String,
    floating: bool,
    allocated: bool,
    rect: Option<[i32; 4]>,
    hold_or_refusal_reason: Option<&'static str>,
}

/// Observed state joined by opaque window id. The app identity was already
/// reduced to the strict class/app-ID grammar (or null) at capture time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedWindowSeed {
    window: String,
    app_class_or_hash: Option<String>,
    minimized: Option<bool>,
    maximized: Option<bool>,
    fullscreen: Option<bool>,
    sticky: Option<bool>,
}

impl DiagnosticsInput {
    /// Consume one accepted ready reply plus its observed windows. The reply
    /// vectors move by ownership; only the fields the summary exposes are
    /// retained. Observed rows are consumed so raw titles, paths, executable
    /// names, and invalid app labels drop immediately.
    pub(crate) fn new(reply: WorldReplyV4, observed: Vec<WindowFact>) -> Self {
        let outputs = reply
            .outputs
            .into_iter()
            .map(|output| SummaryOutputSeed {
                output: output.output.0,
                logical_view: output.logical_view,
            })
            .collect();
        let workspaces = reply
            .workspaces
            .into_iter()
            .map(|workspace| SummaryWorkspaceSeed {
                id: workspace.id,
                output: workspace.output.0,
                order: workspace.order,
            })
            .collect();
        let windows = reply
            .windows
            .into_iter()
            .map(|window| {
                let hold_or_refusal_reason = window_hold_reason(&window);
                SummaryWindowSeed {
                    lifetime: window.lifetime.0,
                    output: window.output.0,
                    workspace: window.workspace,
                    floating: window.floating,
                    allocated: window.allocation.is_some(),
                    rect: window
                        .effective_frame
                        .map(|rect| [rect.x, rect.y, rect.w, rect.h]),
                    hold_or_refusal_reason,
                }
            })
            .collect();
        let observed = observed
            .into_iter()
            .map(|fact| {
                let tiler_core::world_report::WindowFact {
                    window,
                    class,
                    app_id,
                    minimized,
                    maximized,
                    fullscreen,
                    sticky,
                    ..
                } = fact;
                ObservedWindowSeed {
                    window: window.0,
                    app_class_or_hash: owned_app_class(class, app_id),
                    minimized,
                    maximized,
                    fullscreen,
                    sticky,
                }
            })
            .collect();
        Self {
            outputs,
            workspaces,
            windows,
            observed,
        }
    }
}

/// Deferred control-read projection. Built only when the endpoint asks, from
/// the compact capture retention; never stored on the capture path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DiagnosticsSnapshot {
    outputs: Vec<SummaryOutput>,
    windows: Vec<SummaryWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryOutput {
    workspace_count: usize,
    mode: WorkspaceMode,
    active_workspace_index: Option<usize>,
    workspaces: Vec<SummaryWorkspace>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceMode {
    HostOwned,
    Virtualised,
}

impl WorkspaceMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::HostOwned => "host-owned",
            Self::Virtualised => "virtualised",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryWorkspace {
    index: usize,
    tiled: usize,
    floating: usize,
    fullscreen: usize,
    sticky: usize,
    held: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryWindow {
    output: Option<usize>,
    workspace_index: Option<usize>,
    app_class_or_hash: Option<String>,
    tiled: bool,
    floating: bool,
    minimized: Option<bool>,
    maximized: Option<bool>,
    fullscreen: Option<bool>,
    sticky: Option<bool>,
    rect: Option<[i32; 4]>,
    hold_or_refusal_reason: Option<&'static str>,
}

impl DiagnosticsSnapshot {
    /// Build the deferred snapshot. `host_owned` is the actual adapter
    /// capability for this generation, never inferred from whether a
    /// particular snapshot happens to carry native bindings.
    pub(crate) fn from_input(input: &DiagnosticsInput, host_owned: bool) -> Self {
        let output_index: HashMap<&str, usize> = input
            .outputs
            .iter()
            .enumerate()
            .map(|(index, output)| (output.output.as_str(), index))
            .collect();

        let mut rows_by_output: Vec<Vec<&SummaryWorkspaceSeed>> =
            (0..input.outputs.len()).map(|_| Vec::new()).collect();
        for workspace in &input.workspaces {
            if let Some(index) = output_index.get(workspace.output.as_str()).copied() {
                rows_by_output[index].push(workspace);
            }
        }
        for rows in &mut rows_by_output {
            rows.sort_by_key(|workspace| workspace.order);
        }

        let mode = if host_owned {
            WorkspaceMode::HostOwned
        } else {
            WorkspaceMode::Virtualised
        };
        let mut workspace_index: HashMap<(&str, &str), (usize, usize)> = HashMap::new();
        let mut outputs: Vec<SummaryOutput> = rows_by_output
            .iter()
            .map(|rows| SummaryOutput {
                workspace_count: rows.len(),
                mode,
                active_workspace_index: None,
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
            })
            .collect();
        for (output_pos, rows) in rows_by_output.iter().enumerate() {
            for (index, workspace) in rows.iter().enumerate() {
                workspace_index.insert(
                    (workspace.output.as_str(), workspace.id.as_str()),
                    (output_pos, index),
                );
            }
        }
        for (output_pos, output) in input.outputs.iter().enumerate() {
            outputs[output_pos].active_workspace_index =
                output.logical_view.as_deref().and_then(|view| {
                    rows_by_output[output_pos]
                        .iter()
                        .position(|workspace| workspace.id == view)
                });
        }

        let observed_by_window: HashMap<&str, &ObservedWindowSeed> = input
            .observed
            .iter()
            .map(|fact| (fact.window.as_str(), fact))
            .collect();
        let mut windows = Vec::with_capacity(input.windows.len());
        for window in &input.windows {
            let observed = observed_by_window.get(window.lifetime.as_str()).copied();
            let minimized = observed.and_then(|fact| fact.minimized);
            let maximized = observed.and_then(|fact| fact.maximized);
            let fullscreen = observed.and_then(|fact| fact.fullscreen);
            let sticky = observed.and_then(|fact| fact.sticky);
            // Positive tiled evidence: an explicit typed allocation, not a
            // float classification, no hold, and not a known fullscreen,
            // sticky, or minimized row. Missing classification never counts
            // as tiled.
            let tiled = window.allocated
                && !window.floating
                && window.hold_or_refusal_reason.is_none()
                && minimized != Some(true)
                && fullscreen != Some(true)
                && sticky != Some(true);
            if let Some((output_pos, workspace_pos)) = workspace_index
                .get(&(window.output.as_str(), window.workspace.as_str()))
                .copied()
            {
                let counts = &mut outputs[output_pos].workspaces[workspace_pos];
                if tiled {
                    counts.tiled = counts.tiled.saturating_add(1);
                }
                if window.floating {
                    counts.floating = counts.floating.saturating_add(1);
                }
                if fullscreen == Some(true) {
                    counts.fullscreen = counts.fullscreen.saturating_add(1);
                }
                if sticky == Some(true) {
                    counts.sticky = counts.sticky.saturating_add(1);
                }
                if window.hold_or_refusal_reason.is_some() {
                    counts.held = counts.held.saturating_add(1);
                }
            }
            windows.push(SummaryWindow {
                output: output_index.get(window.output.as_str()).copied(),
                workspace_index: workspace_index
                    .get(&(window.output.as_str(), window.workspace.as_str()))
                    .map(|(_, index)| *index),
                app_class_or_hash: observed.and_then(|fact| fact.app_class_or_hash.clone()),
                tiled,
                floating: window.floating,
                minimized,
                maximized,
                fullscreen,
                sticky,
                rect: window.rect,
                hold_or_refusal_reason: window.hold_or_refusal_reason,
            });
        }

        Self { outputs, windows }
    }

    /// Encode the bounded summary. Called only from the read-only endpoint,
    /// never on capture acceptance.
    pub(crate) fn to_json(&self) -> String {
        let outputs: Vec<_> = self
            .outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                json!({
                    "opaque_id": format!("out-{index}"),
                    "workspace_count": output.workspace_count,
                    "workspace_mode": output.mode.as_str(),
                    "active_workspace_index": output.active_workspace_index,
                    "workspaces": output
                        .workspaces
                        .iter()
                        .map(|workspace| {
                            json!({
                                "index": workspace.index,
                                "tiled": workspace.tiled,
                                "floating": workspace.floating,
                                "fullscreen": workspace.fullscreen,
                                "sticky": workspace.sticky,
                                "held": workspace.held,
                            })
                        })
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        let windows: Vec<_> = self
            .windows
            .iter()
            .enumerate()
            .map(|(index, window)| {
                json!({
                    "opaque_id": format!("w-{index}"),
                    "output": window.output.map(|output| format!("out-{output}")),
                    "workspace_index": window.workspace_index,
                    "app_class_or_hash": window.app_class_or_hash,
                    "state": {
                        "tiled": window.tiled,
                        "floating": window.floating,
                        "minimized": window.minimized,
                        "maximized": window.maximized,
                        "fullscreen": window.fullscreen,
                        "sticky": window.sticky,
                    },
                    "rect": window.rect,
                    "hold_or_refusal_reason": window.hold_or_refusal_reason,
                })
            })
            .collect();
        json!({
            "schema_version": WORLD_SUMMARY_SCHEMA_VERSION,
            "outputs": outputs,
            "windows": windows,
        })
        .to_string()
    }
}

/// Typed hold/refusal reason from the accepted row's authorities. Priority:
/// membership hold, frame hold, then the first held state target.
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

/// Valid observed app identity from owned fields: the first grammar-clean
/// class or app ID, moved out by ownership. Executable paths are never
/// consulted; invalid or absent values stay null. Export-time app hashing is
/// the exporter's concern, not this broker RPC's.
fn owned_app_class(class: Option<String>, app_id: Option<String>) -> Option<String> {
    [class, app_id]
        .into_iter()
        .flatten()
        .find(|candidate| !candidate.is_empty() && allowlisted_app_text(candidate))
}

/// Strict app-class / bundle-id grammar: bounded ASCII alphanumeric plus
/// `.`, `_`, `-`, starting and ending alphanumeric, and never a `..` path
/// fragment.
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
mod tests {
    use super::*;

    #[test]
    fn app_allowlist_rejects_hostile_labels_and_keeps_common_ids() {
        for allowed in [
            "firefox",
            "com.apple.Terminal",
            "Code.exe",
            "org.kde.dolphin",
        ] {
            assert!(allowlisted_app_text(allowed), "{allowed}");
        }
        for hostile in [
            "/home/alice/Documents/tax.pdf",
            "https://example.com/secret",
            "firefox title",
            "native:win-42",
            "a..b",
            ".hidden",
            "trailing.",
            "x:1.42",
            "",
        ] {
            assert!(!allowlisted_app_text(hostile), "{hostile}");
        }
    }

    #[test]
    fn invalid_observed_app_fields_emit_null() {
        assert_eq!(
            owned_app_class(
                Some("firefox title".to_owned()),
                Some("/home/alice/firefox".to_owned())
            ),
            None
        );
        assert_eq!(
            owned_app_class(Some("org.kde.dolphin".to_owned()), None),
            Some("org.kde.dolphin".to_owned())
        );
        assert_eq!(
            owned_app_class(
                Some("bad title".to_owned()),
                Some("com.example.App".to_owned())
            ),
            Some("com.example.App".to_owned())
        );
    }
}
