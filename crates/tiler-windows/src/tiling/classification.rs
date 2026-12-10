#![forbid(unsafe_code)]
use super::*;

/// Stable opaque per-run window tokens (`w1`, `w2`, ...). Keyed by
/// `(HWND, process creation)` so a recycled HWND never inherits its
/// predecessor's token, even within the same tick. HWND values never enter
/// logs; tokens are the only window naming in production output.
#[derive(Debug, Default)]
pub struct TokenMap {
    next: u64,
    by_window: HashMap<(u64, String), String>,
}

impl TokenMap {
    #[must_use]
    pub fn token_for(&mut self, hwnd: u64, process_creation: &str) -> String {
        let key = (hwnd, process_creation.to_owned());
        if let Some(token) = self.by_window.get(&key) {
            return token.clone();
        }
        self.next += 1;
        let token = format!("w{}", self.next);
        self.by_window.insert(key, token.clone());
        token
    }

    /// Mint a fresh token for an already-known `(HWND, creation)` pair after
    /// a same-process HWND reuse repair: the new window generation must never
    /// inherit the previous generation's Engine identity, layout slot, or
    /// focus. The caller patches the current tick's rows to the returned
    /// token; later ticks mint it back stably via [`TokenMap::token_for`].
    #[must_use]
    pub fn reissue(&mut self, hwnd: u64, process_creation: &str) -> String {
        self.next += 1;
        let token = format!("w{}", self.next);
        self.by_window
            .insert((hwnd, process_creation.to_owned()), token.clone());
        token
    }

    /// Forget entries for windows no longer enumerated so the map stays
    /// bounded. Identity is `(hwnd, creation)` pairs, never HWND alone.
    pub fn retain(&mut self, live: &[ObservedTargetRef<'_>]) {
        self.by_window.retain(|(hwnd, creation), _| {
            live.iter()
                .any(|t| t.hwnd == *hwnd && t.creation == creation)
        });
    }
}

/// Borrowed identity reference for [`TokenMap::retain`].
pub struct ObservedTargetRef<'a> {
    pub hwnd: u64,
    pub creation: &'a str,
}

/// Deterministic FNV-1a 64-bit fingerprint over sorted `(token, rect)` pairs.
#[must_use]
pub fn fingerprint(windows: &[(String, Rect)]) -> u64 {
    let mut sorted: Vec<(&String, &Rect)> = windows.iter().map(|(t, r)| (t, r)).collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut hash: u64 = 0xcbf29ce484222325;
    for (token, rect) in sorted {
        for byte in token.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        for word in [rect.x, rect.y, rect.w, rect.h] {
            for byte in word.to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
    }
    hash
}

/// Pre-queried native facts for one top-level window. All fields are plain
/// observed state; policy in [`classify`] decides eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFacts {
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub cloaked: bool,
    pub elevated: bool,
    /// Shell-surface recognizer verdict from the same class/executable
    /// reads: `Desktop`/`Dock` are the membership classes (the local
    /// safety bit derives from them in `safety_facts_of`), `Popup`/
    /// `HideOnly` are border-only shell surfaces, `Clear` is a known
    /// non-shell class, and `Unknown` is an unreadable class or a
    /// generic XAML class whose executable identity could not be read.
    /// Capture projects this verdict to the neutral `shellSurface`
    /// fact and the `Desktop`/`Dock` window types on direct rows.
    pub shell_kind: ShellKind,
    pub tool_window: bool,
    pub owned: bool,
    pub captionless_fullscreen: bool,
    pub no_activate: bool,
    /// Live `WS_EX_TOPMOST` read; the source of the `above` observable fact.
    pub topmost: bool,
    /// Generic Win32 dialog class (`#32770`) without an owner window. Owned
    /// dialogs are reported as `OwnedDialog` instead. The project's own
    /// Settings UI is an ordinary member (see [`workspace_dialog_refuses`]),
    /// never a dialog.
    pub dialog: bool,
}

/// Closed skip vocabulary for ineligible windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Hidden,
    Minimized,
    Maximized,
    Cloaked,
    Elevated,
    Shell,
    Tool,
    OwnedDialog,
    /// Unowned generic dialog (`#32770`): never a tile target. The
    /// project's own Settings UI is an ordinary slotless member instead.
    Dialog,
    Fullscreen,
    NoActivate,
    Unreadable,
    /// Frozen-allowlist identity stopped matching (vanished HWND, recycled
    /// HWND/PID, or foreign process): a true unknown, never a counted skip.
    /// Produced only by the stateless inspection verdict, never by `classify`.
    IdentityChanged,
}

impl SkipReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
            Self::Cloaked => "cloaked",
            Self::Elevated => "elevated",
            Self::Shell => "shell",
            Self::Tool => "tool",
            Self::OwnedDialog => "owned-dialog",
            Self::Dialog => "dialog",
            Self::Fullscreen => "fullscreen",
            Self::NoActivate => "no-activate",
            Self::Unreadable => "unreadable",
            Self::IdentityChanged => "identity-changed",
        }
    }
}

/// Native window class of the project's own Settings UI. Must stay in sync
/// with `crate::settings_ui::SETTINGS_WINDOW_CLASS` (duplicated here so this
/// portable policy compiles everywhere).
pub const OWN_SETTINGS_WINDOW_CLASS: &str = "OmniTilerSettings";

/// Generic Win32 dialog class. Unowned top-level dialogs are never
/// workspace members; owned ones are already excluded as owned dialogs.
/// (Duplicated here so this portable policy compiles everywhere; native
/// gates carry their own copy.)
pub const GENERIC_DIALOG_CLASS: &str = "#32770";

/// True when a top-level window is the project's own Settings UI: its class
/// is the settings class and its executable matches the owner's exactly
/// (slash/case-insensitive, same [`crate::lifecycle::exe_paths_equal`]
/// identity the owner checks use). Class alone never excludes: a foreign app
/// reusing the class name stays eligible, and our own executable with any
/// other class stays eligible.
#[must_use]
pub fn is_own_settings_window(class: &str, exe_path: &str, owner_exe_path: &str) -> bool {
    class == OWN_SETTINGS_WINDOW_CLASS
        && crate::lifecycle::exe_paths_equal(exe_path, owner_exe_path)
}

/// Workspace-membership dialog gate (Windows): true when the window refuses
/// membership as a dialog. Only an unowned generic Win32 dialog
/// (`#32770`) refuses here. The project's own Settings UI (own executable
/// plus settings class, see [`is_own_settings_window`]) is an ordinary
/// slotless workspace member: it never refuses on this gate, follows
/// workspace visibility, and supports sends without being tiled. It runs as
/// a separate Settings process (`tiler-windows settings`, detached from the
/// owner tray), so the callers' same-process gates still refuse every
/// same-process window and proof/control windows keep their own gates.
#[must_use]
pub fn workspace_dialog_refuses(
    class: &str,
    owned: bool,
    exe_path: &str,
    owner_exe_path: &str,
) -> bool {
    if is_own_settings_window(class, exe_path, owner_exe_path) {
        return false;
    }
    !owned && class == GENERIC_DIALOG_CLASS
}

/// Exact shell-surface verdict for one top-level window, from its native
/// class name and executable path only. This is the single recognizer
/// shared by observation fact production, capture projection, the live
/// border gate, and the product-hide shell exclusion; the three exact
/// class sets it preserves are: membership (`Desktop`/`Dock`), border
/// only (`Popup` plus the gated generic-XAML hosts, which also land in
/// `Popup`), and product-hide exclusion (`Desktop`/`Dock`/`HideOnly`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// Base desktop surface (`Progman`, `WorkerW`): never a member.
    Desktop,
    /// Taskbar/dock surface (`Shell_TrayWnd`, `Shell_SecondaryTrayWnd`,
    /// `DV2ControlHost`): never a member.
    Dock,
    /// Border-only shell popup (task view, switcher, tray/shell flyouts)
    /// or a generic-XAML island proven to run in a shell experience
    /// host. Membership is unaffected.
    Popup,
    /// Border-only shell class that product hiding also refuses
    /// (`MSCTFIME UI`, `SystemTray_Main`). Membership unaffected.
    HideOnly,
    /// Known non-shell class (ordinary windows, foreign generic-XAML
    /// hosts, `explorer.exe` browsers, dialogs): shell-clear.
    Clear,
    /// Unreadable class, or a known generic-XAML class whose executable
    /// identity could not be read: the shell verdict is undecidable.
    Unknown,
}

impl ShellKind {
    /// Membership refusal: exactly the `Desktop`/`Dock` classes behind
    /// the local safety bit (`safety_facts_of` derives it from this).
    #[must_use]
    pub const fn is_membership_shell(self) -> bool {
        matches!(self, Self::Desktop | Self::Dock)
    }

    /// Product-hide exclusion: the membership classes plus the
    /// hide-only classes, never the border-only popups.
    #[must_use]
    pub const fn hide_excluded(self) -> bool {
        matches!(self, Self::Desktop | Self::Dock | Self::HideOnly)
    }

    /// Neutral `shellSurface` projection: `Some(true)` for every proven
    /// shell surface, `Some(false)` for a known non-shell, and `None`
    /// for the supported unknown (core treats a supported unknown as
    /// border-suppressing; availability is the capability declaration,
    /// never this value).
    #[must_use]
    pub const fn surface_fact(self) -> Option<bool> {
        match self {
            Self::Desktop | Self::Dock | Self::Popup | Self::HideOnly => Some(true),
            Self::Clear => Some(false),
            Self::Unknown => None,
        }
    }

    /// Border suppression: every verdict except a known non-shell,
    /// including the supported unknown (fail closed on the ring).
    #[must_use]
    pub const fn border_suppressed(self) -> bool {
        !matches!(self, Self::Clear)
    }
}

/// Shell experience host basenames (lowercase): only these make a
/// generic-XAML island class (`Windows.UI.Core.CoreWindow`,
/// `XamlExplorerHostIslandWindow`) a shell surface. The classes alone
/// are generic (store apps, browsers), so the executable identity is
/// required and an unreadable one stays `Unknown`, never `Clear`.
const XAML_SHELL_BASENAMES: [&str; 6] = [
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "searchui.exe",
    "widgets.exe",
    "textinputhost.exe",
];

/// Recognize the shell surface of one window from its native class name
/// and executable path. Exact class matches only; the executable is
/// reduced to its basename on either slash and compared ASCII
/// case-insensitively in place (no allocation, no case-folded copy).
/// An empty `class` is the unreadable-class sentinel (the native class
/// read yields `""` on failure and a real class name is never empty);
/// an empty executable basename is an unreadable identity. Both stay
/// [`ShellKind::Unknown`] rather than guessing either way.
#[must_use]
pub fn shell_kind_of(class: &str, exe_path: &str) -> ShellKind {
    if class.is_empty() {
        return ShellKind::Unknown;
    }
    match class {
        "Progman" | "WorkerW" => ShellKind::Desktop,
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "DV2ControlHost" => ShellKind::Dock,
        "MultitaskingViewFrame"
        | "TaskSwitcherWnd"
        | "NotifyIconOverflowWindow"
        | "Shell_Flyout" => ShellKind::Popup,
        "MSCTFIME UI" | "SystemTray_Main" => ShellKind::HideOnly,
        "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow" => {
            let basename = exe_path.rsplit(['/', '\\']).next().unwrap_or(exe_path);
            if basename.is_empty() {
                ShellKind::Unknown
            } else if XAML_SHELL_BASENAMES
                .iter()
                .any(|host| basename.eq_ignore_ascii_case(host))
            {
                ShellKind::Popup
            } else {
                ShellKind::Clear
            }
        }
        _ => ShellKind::Clear,
    }
}

/// Eligibility gate over host facts. Thin normalization over the shared
/// core ordered classification ([`tiler_core::window_policy::classify_geometry`]):
/// terminal windows are ordinary tile targets (KDE parity) and dimensions
/// alone never classify fullscreen (`captionless_fullscreen` requires a
/// captionless style covering the monitor). Priority is the core order:
/// safety gates, overlays (fullscreen before maximized), then `no_activate`.
pub fn classify(facts: &WindowFacts) -> Result<(), SkipReason> {
    tiler_core::window_policy::classify_geometry(
        &safety_facts_of(facts),
        facts.captionless_fullscreen,
        facts.maximized,
    )
    .map_err(SkipReason::from)
}

/// Normalize host facts into neutral core facts. Field mapping:
/// `elevated` to `privileged`, `tool_window` to `tool`, `owned` to
/// `owned_dialog`; `captionless_fullscreen` and `maximized` ride separately
/// so the core orders the overlays after the safety gates.
pub(super) fn safety_facts_of(facts: &WindowFacts) -> tiler_core::window_policy::SafetyFacts {
    tiler_core::window_policy::SafetyFacts {
        visible: facts.visible,
        minimized: facts.minimized,
        cloaked: facts.cloaked,
        privileged: facts.elevated,
        shell: facts.shell_kind.is_membership_shell(),
        tool: facts.tool_window,
        owned_dialog: facts.owned,
        dialog: facts.dialog,
        no_activate: facts.no_activate,
    }
}

impl From<tiler_core::window_policy::EligibilityRefusal> for SkipReason {
    /// Map the neutral core refusal to the existing native diagnostic
    /// vocabulary. Only `privileged` renames (to `elevated`); every other
    /// token is already the log vocabulary.
    fn from(refusal: tiler_core::window_policy::EligibilityRefusal) -> Self {
        use tiler_core::window_policy::EligibilityRefusal as Core;
        match refusal {
            Core::Hidden => Self::Hidden,
            Core::Minimized => Self::Minimized,
            Core::Cloaked => Self::Cloaked,
            Core::Privileged => Self::Elevated,
            Core::Shell => Self::Shell,
            Core::Tool => Self::Tool,
            Core::OwnedDialog => Self::OwnedDialog,
            Core::Dialog => Self::Dialog,
            Core::Fullscreen => Self::Fullscreen,
            Core::Maximized => Self::Maximized,
            Core::NoActivate => Self::NoActivate,
        }
    }
}
