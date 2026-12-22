//! Shared app menu order, labels and state rules
//! (`docs/decisions/settings.md#shared-app-menu`): optional conflict,
//! status, current-workspace toggle, new-workspace defaults,
//! workspaces grouped by output, Settings, and Quit where supported.
//! An item is disabled when its state is unknown. Hosts supply the
//! conflict, status, output and workspace labels verbatim (only the
//! conflict label may name the platform); this module mints only
//! platform-neutral labels and carries zero OS-specific strings.

pub const STATUS_UNAVAILABLE_LABEL: &str = "Status unavailable";
pub const CURRENT_LABEL: &str = "Tile current workspace";
pub const DEFAULT_TILED_LABEL: &str = "New workspaces: Tiled";
pub const DEFAULT_FLOATING_LABEL: &str = "New workspaces: Floating";
pub const SETTINGS_LABEL: &str = "Settings...";
pub const QUIT_LABEL: &str = "Quit";

/// One flattened app-menu row kind, in menu order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppMenuRowKind {
    Conflict,
    Status,
    Current,
    DefaultTiled,
    DefaultFloating,
    Output,
    Workspace,
    Settings,
    Quit,
}

/// Host-supplied workspace row: label verbatim, `active` = checked,
/// `selectable` = enabled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMenuWorkspace {
    pub label: String,
    pub active: bool,
    pub selectable: bool,
}

/// Host-supplied output group: heading label verbatim, workspaces in
/// menu order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMenuOutput {
    pub label: String,
    pub workspaces: Vec<AppMenuWorkspace>,
}

/// Host inputs for the shared menu rules. `None` means absent or
/// unknown: no conflict row, the status fallback, or disabled
/// current/default rows respectively.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMenuInput {
    pub conflict_label: Option<String>,
    pub status_label: Option<String>,
    pub current_tiled: Option<bool>,
    pub default_tiled: Option<bool>,
    pub outputs: Vec<AppMenuOutput>,
    pub settings_available: bool,
    pub quit_supported: bool,
}

/// One flattened row; `label` borrows a host-supplied label or a
/// minted platform-neutral `&'static str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppMenuRow<'a> {
    pub kind: AppMenuRowKind,
    pub label: &'a str,
    pub enabled: bool,
    pub checked: bool,
}

/// Render the ordered rows: conflict (only when present; enabled iff
/// Settings is available, its link target), status (always disabled),
/// current (checked = tiled; disabled when unknown), both defaults
/// (exactly one checked when known; disabled when unknown), then per
/// output a disabled heading and its workspace rows, settings
/// (enabled iff available), and quit (only when supported).
#[must_use]
pub fn app_menu_rows(input: &AppMenuInput) -> Vec<AppMenuRow<'_>> {
    use AppMenuRowKind as Kind;
    let row = |kind, label, enabled, checked| AppMenuRow {
        kind,
        label,
        enabled,
        checked,
    };
    let mut rows = Vec::new();
    if let Some(label) = input.conflict_label.as_deref() {
        rows.push(row(Kind::Conflict, label, input.settings_available, false));
    }
    rows.push(row(
        Kind::Status,
        input
            .status_label
            .as_deref()
            .unwrap_or(STATUS_UNAVAILABLE_LABEL),
        false,
        false,
    ));
    rows.push(row(
        Kind::Current,
        CURRENT_LABEL,
        input.current_tiled.is_some(),
        input.current_tiled.unwrap_or(false),
    ));
    let default_known = input.default_tiled.is_some();
    rows.push(row(
        Kind::DefaultTiled,
        DEFAULT_TILED_LABEL,
        default_known,
        input.default_tiled == Some(true),
    ));
    rows.push(row(
        Kind::DefaultFloating,
        DEFAULT_FLOATING_LABEL,
        default_known,
        input.default_tiled == Some(false),
    ));
    for output in &input.outputs {
        rows.push(row(Kind::Output, &output.label, false, false));
        for workspace in &output.workspaces {
            rows.push(row(
                Kind::Workspace,
                &workspace.label,
                workspace.selectable,
                workspace.active,
            ));
        }
    }
    rows.push(row(
        Kind::Settings,
        SETTINGS_LABEL,
        input.settings_available,
        false,
    ));
    if input.quit_supported {
        rows.push(row(Kind::Quit, QUIT_LABEL, true, false));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{AppMenuInput, AppMenuOutput, AppMenuRowKind, AppMenuWorkspace, app_menu_rows};
    use serde_json::{Value, json};

    fn kind_str(kind: AppMenuRowKind) -> &'static str {
        match kind {
            AppMenuRowKind::Conflict => "conflict",
            AppMenuRowKind::Status => "status",
            AppMenuRowKind::Current => "current",
            AppMenuRowKind::DefaultTiled => "default-tiled",
            AppMenuRowKind::DefaultFloating => "default-floating",
            AppMenuRowKind::Output => "output",
            AppMenuRowKind::Workspace => "workspace",
            AppMenuRowKind::Settings => "settings",
            AppMenuRowKind::Quit => "quit",
        }
    }

    fn field<'v>(value: &'v Value, case: &str, key: &str) -> &'v Value {
        value
            .get(key)
            .unwrap_or_else(|| panic!("{case}: {key} is required"))
    }

    fn text(value: &Value, case: &str, key: &str) -> String {
        field(value, case, key)
            .as_str()
            .unwrap_or_else(|| panic!("{case}: {key} must be a string"))
            .to_owned()
    }

    fn flag(value: &Value, case: &str, key: &str) -> bool {
        field(value, case, key)
            .as_bool()
            .unwrap_or_else(|| panic!("{case}: {key} must be a bool"))
    }

    fn opt_text(value: &Value, case: &str, key: &str) -> Option<String> {
        let value = field(value, case, key);
        if value.is_null() {
            None
        } else {
            Some(
                value
                    .as_str()
                    .unwrap_or_else(|| panic!("{case}: {key} must be a string or null"))
                    .to_owned(),
            )
        }
    }

    fn opt_flag(value: &Value, case: &str, key: &str) -> Option<bool> {
        let value = field(value, case, key);
        if value.is_null() {
            None
        } else {
            Some(
                value
                    .as_bool()
                    .unwrap_or_else(|| panic!("{case}: {key} must be a bool or null")),
            )
        }
    }

    fn input_from(case: &str, value: &Value) -> AppMenuInput {
        let outputs = field(value, case, "outputs")
            .as_array()
            .unwrap_or_else(|| panic!("{case}: outputs must be an array"))
            .iter()
            .map(|output| {
                let workspaces = field(output, case, "workspaces")
                    .as_array()
                    .unwrap_or_else(|| panic!("{case}: workspaces must be an array"))
                    .iter()
                    .map(|workspace| AppMenuWorkspace {
                        label: text(workspace, case, "label"),
                        active: flag(workspace, case, "active"),
                        selectable: flag(workspace, case, "selectable"),
                    })
                    .collect();
                AppMenuOutput {
                    label: text(output, case, "label"),
                    workspaces,
                }
            })
            .collect();
        AppMenuInput {
            conflict_label: opt_text(value, case, "conflictLabel"),
            status_label: opt_text(value, case, "statusLabel"),
            current_tiled: opt_flag(value, case, "currentTiled"),
            default_tiled: opt_flag(value, case, "defaultTiled"),
            outputs,
            settings_available: flag(value, case, "settingsAvailable"),
            quit_supported: flag(value, case, "quitSupported"),
        }
    }

    #[test]
    fn shared_app_menu_fixture_conformance() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../test-fixtures/app-menu.json"))
                .expect("shared app-menu fixture parses");
        let cases = fixture
            .get("cases")
            .and_then(Value::as_array)
            .expect("fixture carries a case table");
        assert!(!cases.is_empty(), "fixture case table is non-empty");
        for case in cases {
            let name = case
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unnamed>");
            let input = field(case, name, "input");
            let rendered: Vec<Value> = app_menu_rows(&input_from(name, input))
                .iter()
                .map(|row| {
                    json!({
                        "kind": kind_str(row.kind),
                        "label": row.label,
                        "enabled": row.enabled,
                        "checked": row.checked,
                    })
                })
                .collect();
            assert_eq!(
                Value::Array(rendered),
                *field(case, name, "expected"),
                "{name}"
            );
        }
    }
}
