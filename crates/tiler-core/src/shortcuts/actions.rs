//! Canonical shortcut action catalog.
//!
//! Every user-facing shortcut binds exactly one [`ActionId`]. The IDs, stable
//! tokens, categories, labels, and descriptions here are the single source of
//! truth for settings storage and UI; platform adapters translate actions into
//! native input, never into parallel catalogs.

/// User-facing grouping for the Keybindings list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionCategory {
    Focus,
    Move,
    Resize,
    LayoutAndState,
    Workspaces,
    Output,
    System,
}

/// Static description of one catalog action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionMeta {
    pub id: ActionId,
    /// Stable kebab-case wire/config key (e.g. "focus-left", "workspace-select-0").
    pub token: &'static str,
    pub category: ActionCategory,
    /// Plain-English UI label (never raw internal IDs).
    pub label: &'static str,
    /// Short tooltip / description for Settings search and help.
    pub description: &'static str,
    /// True for unbound-by-default power-user actions (stay / migrate).
    pub advanced: bool,
    /// True if held auto-repeat dispatches repeatedly (Resize actions).
    pub repeatable: bool,
}

macro_rules! action_catalog {
    ($(
        $variant:ident => $token:literal, $category:ident,
            $label:literal, $description:literal, $advanced:literal, $repeatable:literal;
    )+) => {
        /// Every logical shortcut action in the shared catalog.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum ActionId {
            $($variant,)+
        }

        impl ActionId {
            /// Every action, in category and declaration order.
            pub const ALL: [Self; 73] = [$(Self::$variant,)+];

            /// Static metadata for this action.
            pub fn meta(self) -> &'static ActionMeta {
                static META: &[ActionMeta] = &[
                    $(ActionMeta {
                        id: ActionId::$variant,
                        token: $token,
                        category: ActionCategory::$category,
                        label: $label,
                        description: $description,
                        advanced: $advanced,
                        repeatable: $repeatable,
                    },)+
                ];
                &META[self as usize]
            }

            /// Stable kebab-case config token.
            pub fn as_str(self) -> &'static str {
                self.meta().token
            }

            /// Parse a stable kebab-case config token.
            ///
            /// Matching is exact: legacy aliases and display names are not
            /// accepted, so persisted tokens round-trip without ambiguity.
            pub fn parse(token: &str) -> Option<Self> {
                match token {
                    $($token => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

action_catalog! {
    // Focus
    FocusLeft => "focus-left", Focus, "Focus left", "Focus the window to the left.", false, false;
    FocusDown => "focus-down", Focus, "Focus down", "Focus the window below.", false, false;
    FocusUp => "focus-up", Focus, "Focus up", "Focus the window above.", false, false;
    FocusRight => "focus-right", Focus, "Focus right", "Focus the window to the right.", false, false;

    // Move
    MoveLeft => "move-left", Move, "Move window left", "Move the focused window one position to the left.", false, false;
    MoveDown => "move-down", Move, "Move window down", "Move the focused window one position down.", false, false;
    MoveUp => "move-up", Move, "Move window up", "Move the focused window one position up.", false, false;
    MoveRight => "move-right", Move, "Move window right", "Move the focused window one position to the right.", false, false;

    // Resize
    ResizeGrowLeft => "resize-grow-left", Resize, "Grow left edge", "Expand the focused window toward the left.", false, true;
    ResizeGrowDown => "resize-grow-down", Resize, "Grow down edge", "Expand the focused window downward.", false, true;
    ResizeGrowUp => "resize-grow-up", Resize, "Grow up edge", "Expand the focused window upward.", false, true;
    ResizeGrowRight => "resize-grow-right", Resize, "Grow right edge", "Expand the focused window toward the right.", false, true;
    ResizeShrinkLeft => "resize-shrink-left", Resize, "Shrink left edge", "Shrink the focused window from the left.", false, true;
    ResizeShrinkDown => "resize-shrink-down", Resize, "Shrink down edge", "Shrink the focused window from the bottom.", false, true;
    ResizeShrinkUp => "resize-shrink-up", Resize, "Shrink up edge", "Shrink the focused window from the top.", false, true;
    ResizeShrinkRight => "resize-shrink-right", Resize, "Shrink right edge", "Shrink the focused window from the right.", false, true;

    // Layout & state
    ToggleFloat => "toggle-float", LayoutAndState, "Toggle floating", "Float or tile the focused window.", false, false;
    ToggleSticky => "toggle-sticky", LayoutAndState, "Toggle sticky", "Keep the focused window visible on every workspace.", false, false;
    ToggleMaximize => "toggle-maximize", LayoutAndState, "Toggle maximize", "Maximize or restore the focused window.", false, false;
    ToggleFullscreen => "toggle-fullscreen", LayoutAndState, "Toggle fullscreen", "Enter or leave fullscreen for the focused window.", false, false;
    ToggleOrientation => "toggle-orientation", LayoutAndState, "Toggle split orientation", "Flip the current tiling split direction.", false, false;
    ToggleWorkspaceTiling => "toggle-workspace-tiling", LayoutAndState, "Toggle workspace tiling", "Enable or disable tiling for the current workspace.", false, false;

    // Workspaces: primary
    WorkspaceSelect1 => "workspace-select-1", Workspaces, "Switch to workspace 1", "Show workspace 1.", false, false;
    WorkspaceSelect2 => "workspace-select-2", Workspaces, "Switch to workspace 2", "Show workspace 2.", false, false;
    WorkspaceSelect3 => "workspace-select-3", Workspaces, "Switch to workspace 3", "Show workspace 3.", false, false;
    WorkspaceSelect4 => "workspace-select-4", Workspaces, "Switch to workspace 4", "Show workspace 4.", false, false;
    WorkspaceSelect5 => "workspace-select-5", Workspaces, "Switch to workspace 5", "Show workspace 5.", false, false;
    WorkspaceSelect6 => "workspace-select-6", Workspaces, "Switch to workspace 6", "Show workspace 6.", false, false;
    WorkspaceSelect7 => "workspace-select-7", Workspaces, "Switch to workspace 7", "Show workspace 7.", false, false;
    WorkspaceSelect8 => "workspace-select-8", Workspaces, "Switch to workspace 8", "Show workspace 8.", false, false;
    WorkspaceSelect9 => "workspace-select-9", Workspaces, "Switch to workspace 9", "Show workspace 9.", false, false;
    WorkspaceSelectTrailing => "workspace-select-0", Workspaces, "Switch to trailing workspace", "Show the trailing empty workspace, creating it if needed.", false, false;
    WorkspaceSend1 => "workspace-send-1", Workspaces, "Send to workspace 1", "Move the focused window to workspace 1.", false, false;
    WorkspaceSend2 => "workspace-send-2", Workspaces, "Send to workspace 2", "Move the focused window to workspace 2.", false, false;
    WorkspaceSend3 => "workspace-send-3", Workspaces, "Send to workspace 3", "Move the focused window to workspace 3.", false, false;
    WorkspaceSend4 => "workspace-send-4", Workspaces, "Send to workspace 4", "Move the focused window to workspace 4.", false, false;
    WorkspaceSend5 => "workspace-send-5", Workspaces, "Send to workspace 5", "Move the focused window to workspace 5.", false, false;
    WorkspaceSend6 => "workspace-send-6", Workspaces, "Send to workspace 6", "Move the focused window to workspace 6.", false, false;
    WorkspaceSend7 => "workspace-send-7", Workspaces, "Send to workspace 7", "Move the focused window to workspace 7.", false, false;
    WorkspaceSend8 => "workspace-send-8", Workspaces, "Send to workspace 8", "Move the focused window to workspace 8.", false, false;
    WorkspaceSend9 => "workspace-send-9", Workspaces, "Send to workspace 9", "Move the focused window to workspace 9.", false, false;
    WorkspaceSendTrailing => "workspace-send-0", Workspaces, "Send to trailing workspace", "Move the focused window to the trailing workspace, creating it if needed.", false, false;
    WorkspacePrevious => "workspace-previous", Workspaces, "Switch to previous workspace", "Return to the previously focused workspace.", false, false;
    WorkspaceSelectPrev => "workspace-select-prev", Workspaces, "Select previous workspace", "Switch to the previous workspace in the workspace ring.", false, false;
    WorkspaceSelectNext => "workspace-select-next", Workspaces, "Select next workspace", "Switch to the next workspace in the workspace ring.", false, false;
    WorkspaceSendPrev => "workspace-send-prev", Workspaces, "Send to previous workspace", "Move the focused window to the previous workspace and follow it.", false, false;
    WorkspaceSendNext => "workspace-send-next", Workspaces, "Send to next workspace", "Move the focused window to the next workspace and follow it.", false, false;

    // Workspaces: advanced, unbound by default
    WorkspaceStay1 => "workspace-stay-1", Workspaces, "Send to workspace 1 and stay", "Move the focused window to workspace 1 without changing the visible workspace.", true, false;
    WorkspaceStay2 => "workspace-stay-2", Workspaces, "Send to workspace 2 and stay", "Move the focused window to workspace 2 without changing the visible workspace.", true, false;
    WorkspaceStay3 => "workspace-stay-3", Workspaces, "Send to workspace 3 and stay", "Move the focused window to workspace 3 without changing the visible workspace.", true, false;
    WorkspaceStay4 => "workspace-stay-4", Workspaces, "Send to workspace 4 and stay", "Move the focused window to workspace 4 without changing the visible workspace.", true, false;
    WorkspaceStay5 => "workspace-stay-5", Workspaces, "Send to workspace 5 and stay", "Move the focused window to workspace 5 without changing the visible workspace.", true, false;
    WorkspaceStay6 => "workspace-stay-6", Workspaces, "Send to workspace 6 and stay", "Move the focused window to workspace 6 without changing the visible workspace.", true, false;
    WorkspaceStay7 => "workspace-stay-7", Workspaces, "Send to workspace 7 and stay", "Move the focused window to workspace 7 without changing the visible workspace.", true, false;
    WorkspaceStay8 => "workspace-stay-8", Workspaces, "Send to workspace 8 and stay", "Move the focused window to workspace 8 without changing the visible workspace.", true, false;
    WorkspaceStay9 => "workspace-stay-9", Workspaces, "Send to workspace 9 and stay", "Move the focused window to workspace 9 without changing the visible workspace.", true, false;
    WorkspaceStayTrailing => "workspace-stay-0", Workspaces, "Send to trailing workspace and stay", "Move the focused window to the trailing workspace without changing the visible workspace.", true, false;
    WorkspaceStayPrev => "workspace-stay-prev", Workspaces, "Send to previous workspace and stay", "Move the focused window to the previous workspace without following it.", true, false;
    WorkspaceStayNext => "workspace-stay-next", Workspaces, "Send to next workspace and stay", "Move the focused window to the next workspace without following it.", true, false;

    // Output: primary
    SendOutputLeft => "send-output-left", Output, "Send to left output", "Move the focused window to the output on the left.", false, false;
    SendOutputDown => "send-output-down", Output, "Send to lower output", "Move the focused window to the output below.", false, false;
    SendOutputUp => "send-output-up", Output, "Send to upper output", "Move the focused window to the output above.", false, false;
    SendOutputRight => "send-output-right", Output, "Send to right output", "Move the focused window to the output on the right.", false, false;

    // Output: advanced, unbound by default
    SendOutputLeftStay => "send-output-left-stay", Output, "Send to left output and stay", "Move the focused window to the output on the left without following it.", true, false;
    SendOutputDownStay => "send-output-down-stay", Output, "Send to lower output and stay", "Move the focused window to the output below without following it.", true, false;
    SendOutputUpStay => "send-output-up-stay", Output, "Send to upper output and stay", "Move the focused window to the output above without following it.", true, false;
    SendOutputRightStay => "send-output-right-stay", Output, "Send to right output and stay", "Move the focused window to the output on the right without following it.", true, false;
    MigrateWorkspaceLeft => "migrate-workspace-left", Output, "Migrate workspace left", "Move the whole current workspace to the output on the left.", true, false;
    MigrateWorkspaceDown => "migrate-workspace-down", Output, "Migrate workspace down", "Move the whole current workspace to the output below.", true, false;
    MigrateWorkspaceUp => "migrate-workspace-up", Output, "Migrate workspace up", "Move the whole current workspace to the output above.", true, false;
    MigrateWorkspaceRight => "migrate-workspace-right", Output, "Migrate workspace right", "Move the whole current workspace to the output on the right.", true, false;

    // System: host-gated launchers
    LaunchBrowser => "launch-browser", System, "Launch browser", "Open the default web browser.", false, false;
    LaunchTerminal => "launch-terminal", System, "Launch terminal", "Open the configured terminal.", false, false;
}
