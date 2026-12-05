//! Closed projection for the sanitized v1 world report.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tiler_core::world_report::HoldReason;

/// Exact sanitized-summary v1 shape from
/// `docs/porting/world-contract.md#linux-planner-diagnostics-control`.
///
/// Deserializing and re-serializing this projection drops every unknown field
/// (including a would-be title field), and a type or enum mismatch removes the
/// whole snapshot instead of forwarding it.
#[derive(Deserialize, Serialize)]
struct SanitizedWorldSummaryV1 {
    schema_version: u64,
    outputs: Vec<SanitizedOutput>,
    windows: Vec<SanitizedWindow>,
}

#[derive(Deserialize, Serialize)]
struct SanitizedOutput {
    opaque_id: String,
    workspace_count: u64,
    workspace_mode: WorkspaceMode,
    active_workspace_index: Option<u64>,
    workspaces: Vec<SanitizedWorkspace>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum WorkspaceMode {
    HostOwned,
    Virtualised,
}

#[derive(Deserialize, Serialize)]
struct SanitizedWorkspace {
    index: u64,
    tiled: u64,
    floating: u64,
    fullscreen: u64,
    sticky: u64,
    held: u64,
}

#[derive(Deserialize, Serialize)]
struct SanitizedWindow {
    opaque_id: String,
    output: Option<String>,
    workspace_index: Option<u64>,
    app_class_or_hash: Option<String>,
    state: SanitizedWindowState,
    rect: Option<[i64; 4]>,
    hold_or_refusal_reason: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct SanitizedWindowState {
    tiled: bool,
    floating: bool,
    minimized: Option<bool>,
    maximized: Option<bool>,
    fullscreen: Option<bool>,
    sticky: Option<bool>,
}

pub(super) fn project_world_summary(summary: &Value) -> Option<Value> {
    let parsed = SanitizedWorldSummaryV1::deserialize(summary).ok()?;
    if parsed.schema_version != 1 {
        return None;
    }
    for (index, output) in parsed.outputs.iter().enumerate() {
        if !indexed_id_matches(&output.opaque_id, "out-", index) {
            return None;
        }
        for (workspace_index, workspace) in output.workspaces.iter().enumerate() {
            if workspace.index != workspace_index as u64 {
                return None;
            }
        }
    }
    for (index, window) in parsed.windows.iter().enumerate() {
        if !indexed_id_matches(&window.opaque_id, "w-", index) {
            return None;
        }
        if window
            .output
            .as_deref()
            .is_some_and(|output| !parsed.outputs.iter().any(|item| item.opaque_id == output))
        {
            return None;
        }
        if window
            .app_class_or_hash
            .as_deref()
            .is_some_and(|value| !valid_app_text(value))
        {
            return None;
        }
        if window
            .hold_or_refusal_reason
            .as_deref()
            .is_some_and(|value| !valid_hold_reason(value))
        {
            return None;
        }
    }
    serde_json::to_value(parsed).ok()
}

/// Exact canonical broker ID (`out-0`, `w-12`): digits only, no sign, no
/// leading zero except the single `0`.
fn indexed_id_matches(value: &str, prefix: &str, index: usize) -> bool {
    let Some(suffix) = value.strip_prefix(prefix) else {
        return false;
    };
    let canonical = !suffix.is_empty()
        && suffix.bytes().all(|byte| byte.is_ascii_digit())
        && (suffix == "0" || !suffix.starts_with('0'));
    canonical && suffix.parse::<usize>().is_ok_and(|parsed| parsed == index)
}

/// Mirrors the broker's app-class grammar so a hostile or buggy daemon cannot
/// smuggle a title through the field the exporter hashes.
fn valid_app_text(value: &str) -> bool {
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

/// Core's closed token set. The token strings come from
/// `tiler_core::world_report::HoldReason::as_str`; `tiler-core` exposes no
/// `ALL` constant, so the variants are listed here explicitly.
const HOLD_REASONS: [HoldReason; 8] = [
    HoldReason::Unreadable,
    HoldReason::IncompleteInventory,
    HoldReason::GestureBarrier,
    HoldReason::RefusedTarget,
    HoldReason::AmbiguousCreation,
    HoldReason::OccupiedRemoval,
    HoldReason::ConstraintClamp,
    HoldReason::Minimized,
];

fn valid_hold_reason(value: &str) -> bool {
    HOLD_REASONS.iter().any(|reason| reason.as_str() == value)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{HOLD_REASONS, project_world_summary, valid_hold_reason};

    fn base_summary() -> Value {
        json!({
            "schema_version": 1,
            "outputs": [{
                "opaque_id": "out-0",
                "workspace_count": 1,
                "workspace_mode": "host-owned",
                "active_workspace_index": 0,
                "workspaces": [{
                    "index": 0,
                    "tiled": 1,
                    "floating": 0,
                    "fullscreen": 0,
                    "sticky": 0,
                    "held": 0
                }]
            }],
            "windows": [{
                "opaque_id": "w-0",
                "output": "out-0",
                "workspace_index": 0,
                "app_class_or_hash": "firefox",
                "state": {
                    "tiled": true,
                    "floating": false,
                    "minimized": null,
                    "maximized": null,
                    "fullscreen": null,
                    "sticky": null
                },
                "rect": [0, 0, 100, 100],
                "hold_or_refusal_reason": null
            }]
        })
    }

    #[test]
    fn projection_drops_unknown_fields_and_keeps_v1_shape() {
        let mut summary = base_summary();
        summary["title"] = json!("Secret title");
        summary["outputs"][0]["title"] = json!("Secret output");
        summary["outputs"][0]["workspaces"][0]["title"] = json!("Secret workspace");
        summary["windows"][0]["title"] = json!("Secret window");
        summary["windows"][0]["state"]["title"] = json!("Secret state");

        let projected = project_world_summary(&summary).expect("valid summary");
        let object = projected.as_object().expect("object");
        assert_eq!(object.len(), 3);
        assert!(!projected.to_string().contains("Secret"));
        assert_eq!(projected["windows"][0]["state"]["tiled"], Value::Bool(true));
    }

    #[test]
    fn every_core_hold_reason_token_is_accepted() {
        for reason in HOLD_REASONS {
            let mut summary = base_summary();
            summary["windows"][0]["hold_or_refusal_reason"] = json!(reason.as_str());
            assert!(
                project_world_summary(&summary).is_some(),
                "rejected core hold reason {}",
                reason.as_str()
            );
        }
        assert!(!valid_hold_reason("unreadable "));
    }

    #[test]
    fn projection_rejects_smuggled_text_and_noncanonical_ids() {
        let mut summary = base_summary();
        summary["windows"][0]["app_class_or_hash"] = json!("Tax return");
        assert!(project_world_summary(&summary).is_none());

        let mut summary = base_summary();
        summary["windows"][0]["opaque_id"] = json!("w-01");
        assert!(project_world_summary(&summary).is_none());

        let mut summary = base_summary();
        summary["windows"][0]["hold_or_refusal_reason"] = json!("Tax return");
        assert!(project_world_summary(&summary).is_none());

        let mut summary = base_summary();
        summary["windows"][0]["output"] = json!("Tax return");
        assert!(project_world_summary(&summary).is_none());
    }
}
