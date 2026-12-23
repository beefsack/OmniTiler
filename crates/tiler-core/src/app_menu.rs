//! Shared app menu order, labels and state rules
//! (`docs/decisions/settings.md#shared-app-menu`): optional conflict,
//! status, current-workspace toggle, new-workspace default submenu,
//! workspaces grouped by output, Settings, and Quit where supported.
//! An item is disabled when its state is unknown. Hosts supply only
//! the conflict and status labels verbatim (only the conflict label
//! may name the platform); this module mints the output headings and
//! workspace labels from the structured output/workspace facts and
//! carries zero OS-specific strings.

use std::borrow::Cow;

pub const STATUS_UNAVAILABLE_LABEL: &str = "Status unavailable";
pub const CURRENT_LABEL: &str = "Tile current workspace";
pub const DEFAULT_LABEL: &str = "New workspaces";
pub const DEFAULT_TILED_LABEL: &str = "Tiled";
pub const DEFAULT_FLOATING_LABEL: &str = "Floating";
pub const NEW_WORKSPACE_LABEL: &str = "New workspace";
pub const NEW_WORKSPACE_UNKNOWN_LABEL: &str = "New workspace (occupancy unknown)";
pub const FULLSCREEN_LABEL: &str = "Fullscreen";
pub const SETTINGS_LABEL: &str = "Settings...";
pub const QUIT_LABEL: &str = "Quit";

/// One app-menu row kind, in menu order. `Default` is the single
/// new-workspaces submenu parent; its children carry the
/// `Tiled`/`Floating` choices (see [`AppMenuRow::children`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppMenuRowKind {
    Conflict,
    Status,
    Current,
    Default,
    Output,
    Workspace,
    Settings,
    Quit,
}

/// Which new-workspace default one [`AppMenuRowKind::Default`] child
/// selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppMenuDefaultChoice {
    Tiled,
    Floating,
}

/// What a workspace row selects. `Numbered` carries the 1-based
/// workspace ordinal (ordinals need not be contiguous);
/// `Append` is the trailing new-workspace slot; `Fullscreen` is the
/// unhomed fullscreen slot, which carries no ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppMenuWorkspaceTarget {
    Numbered(u32),
    Append,
    Fullscreen,
}

/// Host-supplied workspace row: structured target plus the facts the
/// shared label and state rules read. `active` = checked,
/// `selectable` = enabled (an append row with unknown occupancy is
/// additionally always disabled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMenuWorkspace {
    pub target: AppMenuWorkspaceTarget,
    pub occupancy_unknown: bool,
    pub spare: bool,
    pub active: bool,
    pub selectable: bool,
}

/// Host-supplied output group. `key` is the stable output identity
/// used for tie-breaking and for ordering unknown-origin groups;
/// `origin` is the output origin `(x, y)`, `None` when unknown;
/// `primary` breaks coordinate ties. Workspaces stay in menu order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMenuOutput {
    pub key: String,
    pub origin: Option<(i32, i32)>,
    pub primary: bool,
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

/// One app-menu row; `label` borrows a host-supplied label or owns a
/// minted platform-neutral label. `separator_before` marks the
/// current-workspace toggle, the first row of each shown output
/// group, and the Settings row. `workspace_index` is set only on
/// workspace rows and identifies the row by its original input
/// group index and its row index within that group, so hosts keep
/// their exact click routes whatever the display order. Only the
/// `Default` parent carries `children`: the `Tiled` then `Floating`
/// choices with exactly one checked when the default is known, and
/// none when it is unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMenuRow<'a> {
    pub kind: AppMenuRowKind,
    pub label: Cow<'a, str>,
    pub enabled: bool,
    pub checked: bool,
    pub separator_before: bool,
    pub workspace_index: Option<(usize, usize)>,
    pub children: Vec<AppMenuChild>,
}

/// One `Tiled`/`Floating` choice inside the `Default` row's submenu.
/// The parent row is disabled exactly when the default state is
/// unknown, in which case it carries no children; known children
/// are enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppMenuChild {
    pub choice: AppMenuDefaultChoice,
    pub label: &'static str,
    pub checked: bool,
}

/// Minted label for one workspace row. A numbered row reads
/// `Workspace N`, with `(occupancy unknown)` when occupancy is known
/// to be unknown and `(spare)` for a spare; when both apply the
/// unknown label alone wins. The append slot reads `New workspace`,
/// or `New workspace (occupancy unknown)` when occupancy is unknown.
/// The fullscreen slot reads `Fullscreen`.
fn workspace_label(workspace: &AppMenuWorkspace) -> Cow<'static, str> {
    match workspace.target {
        AppMenuWorkspaceTarget::Numbered(ordinal) => {
            if workspace.occupancy_unknown {
                Cow::Owned(format!("Workspace {ordinal} (occupancy unknown)"))
            } else if workspace.spare {
                Cow::Owned(format!("Workspace {ordinal} (spare)"))
            } else {
                Cow::Owned(format!("Workspace {ordinal}"))
            }
        }
        AppMenuWorkspaceTarget::Append => {
            if workspace.occupancy_unknown {
                Cow::Borrowed(NEW_WORKSPACE_UNKNOWN_LABEL)
            } else {
                Cow::Borrowed(NEW_WORKSPACE_LABEL)
            }
        }
        AppMenuWorkspaceTarget::Fullscreen => Cow::Borrowed(FULLSCREEN_LABEL),
    }
}

/// Enabled verdict for one workspace row: the host's `selectable`,
/// except that an append row with unknown occupancy is always
/// disabled. Checked state stays the host's `active` regardless.
fn workspace_enabled(workspace: &AppMenuWorkspace) -> bool {
    workspace.selectable
        && !(workspace.target == AppMenuWorkspaceTarget::Append && workspace.occupancy_unknown)
}

/// Display order for output groups: known origins first by `x`, then
/// `y`, then primary before non-primary, then stable key; groups with
/// unknown origin follow, ordered by key only.
fn output_order(a: &AppMenuOutput, b: &AppMenuOutput) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.origin, b.origin) {
        (Some((ax, ay)), Some((bx, by))) => ax
            .cmp(&bx)
            .then_with(|| ay.cmp(&by))
            .then_with(|| b.primary.cmp(&a.primary))
            .then_with(|| a.key.cmp(&b.key)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.key.cmp(&b.key),
    }
}

/// Render the ordered rows: conflict (only when present; enabled iff
/// Settings is available, its link target), status (always disabled),
/// current (checked = tiled; disabled when unknown), the default
/// submenu parent (`New workspaces: Tiled` or
/// `New workspaces: Floating` when known, carrying the `Tiled` /
/// `Floating` children with exactly one checked; plain
/// `New workspaces`, disabled and childless, when the default is
/// unknown), then per shown output group its workspace rows - with
/// a disabled `Display N` heading only when two or more groups are
/// shown - settings (enabled iff available), and quit (only when
/// supported). Empty output groups are not shown and do not consume
/// a display number. `separator_before` is set on the current row,
/// the first row of each shown group, and the settings row.
#[must_use]
pub fn app_menu_rows(input: &AppMenuInput) -> Vec<AppMenuRow<'_>> {
    use AppMenuRowKind as Kind;
    let row = |kind, label, enabled, checked, separator_before, workspace_index| AppMenuRow {
        kind,
        label,
        enabled,
        checked,
        separator_before,
        workspace_index,
        children: Vec::new(),
    };
    let mut rows = Vec::new();
    if let Some(label) = input.conflict_label.as_deref() {
        rows.push(row(
            Kind::Conflict,
            Cow::Borrowed(label),
            input.settings_available,
            false,
            false,
            None,
        ));
    }
    rows.push(row(
        Kind::Status,
        Cow::Borrowed(
            input
                .status_label
                .as_deref()
                .unwrap_or(STATUS_UNAVAILABLE_LABEL),
        ),
        false,
        false,
        false,
        None,
    ));
    rows.push(row(
        Kind::Current,
        Cow::Borrowed(CURRENT_LABEL),
        input.current_tiled.is_some(),
        input.current_tiled.unwrap_or(false),
        true,
        None,
    ));
    let default_children = match input.default_tiled {
        Some(tiled) => vec![
            AppMenuChild {
                choice: AppMenuDefaultChoice::Tiled,
                label: DEFAULT_TILED_LABEL,
                checked: tiled,
            },
            AppMenuChild {
                choice: AppMenuDefaultChoice::Floating,
                label: DEFAULT_FLOATING_LABEL,
                checked: !tiled,
            },
        ],
        None => Vec::new(),
    };
    let default_label: Cow<'_, str> = match input.default_tiled {
        Some(true) => Cow::Owned(format!("New workspaces: {DEFAULT_TILED_LABEL}")),
        Some(false) => Cow::Owned(format!("New workspaces: {DEFAULT_FLOATING_LABEL}")),
        None => Cow::Borrowed(DEFAULT_LABEL),
    };
    let mut default_row = row(
        Kind::Default,
        default_label,
        input.default_tiled.is_some(),
        false,
        false,
        None,
    );
    default_row.children = default_children;
    rows.push(default_row);
    // Shown groups in display order, keeping each group's original
    // input index so workspace rows retain their input identity.
    let mut shown: Vec<(usize, &AppMenuOutput)> = input
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| !output.workspaces.is_empty())
        .collect();
    shown.sort_by(|(_, a), (_, b)| output_order(a, b));
    let show_headings = shown.len() >= 2;
    for (display, (group_index, output)) in shown.iter().enumerate() {
        let mut first_in_group = true;
        if show_headings {
            rows.push(row(
                Kind::Output,
                Cow::Owned(format!("Display {}", display + 1)),
                false,
                false,
                true,
                None,
            ));
            first_in_group = false;
        }
        for (row_index, workspace) in output.workspaces.iter().enumerate() {
            rows.push(row(
                Kind::Workspace,
                workspace_label(workspace),
                workspace_enabled(workspace),
                workspace.active,
                first_in_group,
                Some((*group_index, row_index)),
            ));
            first_in_group = false;
        }
    }
    rows.push(row(
        Kind::Settings,
        Cow::Borrowed(SETTINGS_LABEL),
        input.settings_available,
        false,
        true,
        None,
    ));
    if input.quit_supported {
        rows.push(row(
            Kind::Quit,
            Cow::Borrowed(QUIT_LABEL),
            true,
            false,
            false,
            None,
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{
        AppMenuInput, AppMenuOutput, AppMenuRowKind, AppMenuWorkspace, AppMenuWorkspaceTarget,
        app_menu_rows,
    };
    use serde_json::{Value, json};

    fn kind_str(kind: AppMenuRowKind) -> &'static str {
        match kind {
            AppMenuRowKind::Conflict => "conflict",
            AppMenuRowKind::Status => "status",
            AppMenuRowKind::Current => "current",
            AppMenuRowKind::Default => "default",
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

    fn opt_origin(value: &Value, case: &str, key: &str) -> Option<(i32, i32)> {
        let value = field(value, case, key);
        if value.is_null() {
            return None;
        }
        let pair = value
            .as_array()
            .unwrap_or_else(|| panic!("{case}: {key} must be a [x, y] pair or null"));
        assert_eq!(pair.len(), 2, "{case}: {key} must be a [x, y] pair");
        let coord = |index: usize| {
            pair[index]
                .as_i64()
                .unwrap_or_else(|| panic!("{case}: {key} coordinates must be integers"))
        };
        Some((coord(0) as i32, coord(1) as i32))
    }

    fn workspace_target(value: &Value, case: &str) -> AppMenuWorkspaceTarget {
        let target = field(value, case, "target");
        if let Some(ordinal) = target.as_u64() {
            AppMenuWorkspaceTarget::Numbered(u32::try_from(ordinal).unwrap_or(u32::MAX))
        } else {
            match target.as_str() {
                Some("append") => AppMenuWorkspaceTarget::Append,
                Some("fullscreen") => AppMenuWorkspaceTarget::Fullscreen,
                _ => panic!("{case}: target must be a number, \"append\", or \"fullscreen\""),
            }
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
                        target: workspace_target(workspace, case),
                        occupancy_unknown: flag(workspace, case, "occupancyUnknown"),
                        spare: flag(workspace, case, "spare"),
                        active: flag(workspace, case, "active"),
                        selectable: flag(workspace, case, "selectable"),
                    })
                    .collect();
                AppMenuOutput {
                    key: text(output, case, "key"),
                    origin: opt_origin(output, case, "origin"),
                    primary: flag(output, case, "primary"),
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
                        "label": &*row.label,
                        "enabled": row.enabled,
                        "checked": row.checked,
                        "separatorBefore": row.separator_before,
                        "workspaceIndex": row.workspace_index,
                        "children": row.children.iter().map(|child| json!({
                            "label": child.label,
                            "checked": child.checked,
                        })).collect::<Vec<_>>(),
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
