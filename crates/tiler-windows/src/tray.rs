#![forbid(unsafe_code)]
//! Owner-owned Windows notification tray plus the first-run preset choice.
//!
//! Portable policy only (no Win32 here): unresolved-conflict computation over
//! validated effective bindings, the menu model, the first-run decision and
//! disclosure text, the embedded multi-size BGRA tiling logo (plus the
//! warning/ordinal overlays), and
//! the icon add/remove gate (duplicate-add refusal plus MODIFY-first
//! TaskbarCreated recovery).
//!
//! The popup menu follows the shared app menu
//! (`docs/decisions/settings.md#shared-app-menu`): the portable model
//! builds its rows through core `app_menu_rows`, so labels, order and
//! enabled/checked rules match every platform. Windows differences are
//! explicit:
//!
//! - The current-workspace checkbox reflects the core logical tiling
//!   mode for the current view; a missing current scope disables only
//!   the checkbox while the default choices stay usable. Only the
//!   default persists. `Quit` is the graceful stop row (the same
//!   internal stop routing the CLI `stop` command uses).
//! - The conflict row names Windows OS shortcut conflicts (there is no
//!   `kwinrc [Windows]` edge-key analogue on Windows).
//! - The warning fires only for kept effective bindings with known-unresolved
//!   OS conflicts (Win+G Game Bar, Win+F11 Xbox mode, plus the Win+L lock
//!   chord only when it is actually kept as Win+L and the runtime Win+L
//!   opt-in allows it, evaluated at the actual rebound chords). Other kept
//!   chords stay silent (physical containment remains unproven; the tray
//!   warns only known unresolved conflicts); disabled bindings, unimplemented
//!   resize rows, and a gated/passing-through Win+L never warn.
//!
//! Native effects live in `crate::tray_sys` (`cfg(windows)` only) through
//! official `Shell_NotifyIconW` on a hidden owner-pump top-level window. The
//! icon holds no persistent state (no file, no registry): graceful stop
//! removes it with `NIM_DELETE`, recovery deletes a crash ghost by the stable
//! project GUID under the lease, and the single-owner ledger lease guarantees
//! at most one live owner (hence at most one live icon).

use tiler_core::app_menu::{AppMenuInput, AppMenuOutput, AppMenuRowKind, app_menu_rows};

use crate::settings::{Settings, apply_preset, effective_bindings};

// ---------------------------------------------------------------------------
// Stable native surface (window class, callback, menu ids, prompt title).
// ---------------------------------------------------------------------------

/// Hidden owner-pump top-level window class for the tray icon.
pub const TRAY_WINDOW_CLASS: &str = "OmniTilerTray";
/// Broadcast name re-registering the icon after Explorer restarts.
pub const TASKBAR_CREATED_MESSAGE: &str = "TaskbarCreated";
/// First-run prompt title (stable for UI Automation lookup).
pub const FIRST_RUN_TITLE: &str = "OmniTiler - First Run";
/// Tray tooltip title.
pub const TRAY_TOOLTIP_TITLE: &str = "OmniTiler";

/// Tray callback message id (`WM_APP + 100`, private to the owner window).
pub const TRAY_CALLBACK_MESSAGE: u32 = 0x8000 + 100;

/// Menu command: top conflict row, visible only with unresolved conflicts.
pub const MENU_ID_CONFLICT: u32 = 1001;
/// Menu row: disabled live-status line (not a command).
pub const MENU_ID_STATUS: u32 = 1002;
/// Menu command: open the existing native Settings window.
pub const MENU_ID_SETTINGS: u32 = 1003;
/// Menu command: the `Quit` row; graceful owner stop through the normal
/// cleanup path.
pub const MENU_ID_STOP: u32 = 1004;
/// Menu command: toggle tiling for the current workspace (session-only).
pub const MENU_ID_WORKSPACE_TOGGLE: u32 = 1005;
/// Menu command: new workspaces start tiled (persisted default);
/// child of the `MENU_ID_DEFAULT` submenu.
pub const MENU_ID_DEFAULT_TILED: u32 = 1006;
/// Menu command: new workspaces start floating (persisted default);
/// child of the `MENU_ID_DEFAULT` submenu.
pub const MENU_ID_DEFAULT_FLOATING: u32 = 1007;
/// Submenu parent: the new-workspaces default choice. Never a
/// tracking return itself (its children carry the commands);
/// it only opens the submenu.
pub const MENU_ID_DEFAULT: u32 = 1008;

/// Top conflict row label, the one platform-named label the shared menu
/// allows (KDE names its `[Windows]` edge keys here; Windows names OS
/// shortcut conflicts instead). Every other row label is minted by core
/// `app_menu_rows`.
pub const CONFLICT_LABEL: &str = "Conflicting Windows settings...";

/// Generated notification-icon raster sizes (square, px): 16 at 100%
/// DPI, then the 125%/150%/200% steps. See the tiling-glyph section.
pub const TRAY_ICON_SIZES: [usize; 4] = [16, 20, 24, 32];
/// Largest generated raster; bounds caller-owned stack raster buffers.
pub const TRAY_ICON_MAX_SIZE: usize = 32;

// ---------------------------------------------------------------------------
// Session-end / quit / console-control decoding (pure, no Win32 here).
//
// Message ids mirror the Win32 constants handled in `crate::ffi::tray`
// (`WM_QUERYENDSESSION`, `WM_ENDSESSION`, `WM_QUIT`); console ids mirror
// `CTRL_*_EVENT` in `Win32::System::Console`. Decoding lives here so the
// vote/latch contract is unit-testable without any window, queue, or
// console signal.
// ---------------------------------------------------------------------------

/// `WM_QUERYENDSESSION`: logoff/shutdown query; the reply is a vote.
pub const QUERY_END_SESSION_MESSAGE: u32 = 0x0011;
/// `WM_ENDSESSION`: session outcome; `wParam` distinguishes end vs cancel.
pub const END_SESSION_MESSAGE: u32 = 0x0016;
/// `WM_QUIT`: thread-queue terminal (never dispatched to a window proc).
pub const QUIT_MESSAGE: u32 = 0x0012;

/// `CTRL_C_EVENT`.
pub const CTRL_C_EVENT_ID: u32 = 0;
/// `CTRL_BREAK_EVENT`.
pub const CTRL_BREAK_EVENT_ID: u32 = 1;
/// `CTRL_CLOSE_EVENT` (console window closed).
pub const CTRL_CLOSE_EVENT_ID: u32 = 2;
/// `CTRL_LOGOFF_EVENT` (services in practice).
pub const CTRL_LOGOFF_EVENT_ID: u32 = 5;
/// `CTRL_SHUTDOWN_EVENT` (services in practice).
pub const CTRL_SHUTDOWN_EVENT_ID: u32 = 6;

/// Decoded session-end message. `wParam == 0` on `WM_ENDSESSION` means the
/// session is NOT ending (another application voted no, or the logoff was
/// canceled): the owner must stay alive and do nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMessageAction {
    /// `WM_QUERYENDSESSION`: vote promptly, destructively do nothing.
    VoteAllowEnd,
    /// `WM_ENDSESSION` with `wParam` true: session confirmed ending.
    ConfirmEnd,
    /// `WM_ENDSESSION` with `wParam` false: canceled, stay alive.
    EndCanceled,
    /// Any other message.
    Other,
}

/// Decode a session message id plus its `wParam` into the vote/latch action.
#[must_use]
pub const fn session_message_action(msg: u32, wparam: usize) -> SessionMessageAction {
    match msg {
        QUERY_END_SESSION_MESSAGE => SessionMessageAction::VoteAllowEnd,
        END_SESSION_MESSAGE => {
            if wparam != 0 {
                SessionMessageAction::ConfirmEnd
            } else {
                SessionMessageAction::EndCanceled
            }
        }
        _ => SessionMessageAction::Other,
    }
}

/// Window-proc reply for a decoded session action: `TRUE` (1) only for the
/// query vote, `0` (handled, per the `WM_ENDSESSION` contract) for both
/// end-session outcomes, `None` for anything else (fall through to the
/// default procedure).
#[must_use]
pub const fn session_message_reply(action: SessionMessageAction) -> Option<isize> {
    match action {
        SessionMessageAction::VoteAllowEnd => Some(1),
        SessionMessageAction::ConfirmEnd | SessionMessageAction::EndCanceled => Some(0),
        SessionMessageAction::Other => None,
    }
}

/// Whether a queued message is the thread terminal `WM_QUIT`.
#[must_use]
pub const fn message_requests_quit_stop(msg: u32) -> bool {
    msg == QUIT_MESSAGE
}

/// Whether a console control type asks the owner to stop gracefully:
/// Ctrl+C / Ctrl+Break, console close, and the logoff/shutdown signals
/// (received by services in practice, handled identically if delivered).
/// Unknown types do not stop and fall through to the next handler.
#[must_use]
pub const fn console_control_requests_stop(ctrl_type: u32) -> bool {
    matches!(
        ctrl_type,
        CTRL_C_EVENT_ID
            | CTRL_BREAK_EVENT_ID
            | CTRL_CLOSE_EVENT_ID
            | CTRL_LOGOFF_EVENT_ID
            | CTRL_SHUTDOWN_EVENT_ID
    )
}

/// First terminal-stop initiator, latched for the process lifetime. The
/// token names the single clean-loop-exit cause line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStopReason {
    /// Confirmed `WM_ENDSESSION` (query voted yes, session ending).
    SessionEnd,
    /// Console control handler signal (Ctrl+C/Break/Close/Logoff/Shutdown).
    ConsoleControl,
    /// `WM_QUIT` observed in the owner pump.
    Quit,
}

impl TerminalStopReason {
    /// Bounded `loop-exit` cause token (no paths, ids, or content).
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::SessionEnd => "session-end",
            Self::ConsoleControl => "console-control",
            Self::Quit => "quit",
        }
    }
}

/// Native-write batch gate: a promoted hook edge pending OR a latched
/// terminal stop blocks fresh writes. Post-terminal, deferred work is
/// abandoned by the exiting loop (never claimed applied).
#[must_use]
pub const fn apply_write_blocked(hook_pending: bool, terminal_stop: bool) -> bool {
    hook_pending || terminal_stop
}

// ---------------------------------------------------------------------------
// Power / session / desktop landmark recovery decoding (pure, no Win32).
//
// Message ids mirror the Win32 constants handled in `crate::ffi::tray`
// (`WM_POWERBROADCAST`, `WM_WTSSESSION_CHANGE`) and the accessibility
// event in `crate::tiling_sys::observe` (`EVENT_SYSTEM_DESKTOPSWITCH`).
// A landmark is a discontinuity the process cannot classify through: the
// keyboard hook may have been silently evicted (Windows sends no explicit
// eviction notification on an unchanged session — the low-level hook
// timeout removes it silently), the secure desktop may have replaced the
// interactive one, or carried modifier/hold state may no longer match the
// physical keyboard. Recovery never replays carried edges across a
// landmark: the input pump discards them, and real resume/unlock/connect
// (and desktop switch) additionally rebind `WH_KEYBOARD_LL` on the pump
// thread. Suspend/lock/disconnect only discard (the hook cannot be
// usefully rebound while the session is going away, and the matching
// resume/unlock/connect landmark performs the rebind). Decoding lives
// here so the landmark contract is unit-testable without any window.
// ---------------------------------------------------------------------------

/// `WM_POWERBROADCAST`: power-state broadcast; `wParam` selects the kind.
pub const POWER_BROADCAST_MESSAGE: u32 = 0x0218;
/// `WM_WTSSESSION_CHANGE`: session notification (same session only, via
/// `WTSRegisterSessionNotification` with `NOTIFY_FOR_THIS_SESSION`);
/// `wParam` selects the change kind.
pub const WTS_SESSION_CHANGE_MESSAGE: u32 = 0x02B1;
/// Accessibility desktop-switch event (`EVENT_SYSTEM_DESKTOPSWITCH`):
/// the interactive desktop changed (secure desktop, UAC, lock, or a
/// virtual-desktop switch).
pub const DESKTOP_SWITCH_EVENT: u32 = 0x0020;

/// `PBT_APMSUSPEND`: system is suspending.
pub const POWER_SUSPEND_ID: u32 = 4;
/// `PBT_APMRESUMESUSPEND`: user-initiated resume from suspend.
pub const POWER_RESUME_SUSPEND_ID: u32 = 7;
/// `PBT_APMPOWERSTATUSCHANGE`: battery/AC status only; NOT a landmark.
pub const POWER_STATUS_CHANGE_ID: u32 = 10;
/// `PBT_APMRESUMEAUTOMATIC`: automatic resume from suspend.
pub const POWER_RESUME_AUTOMATIC_ID: u32 = 18;

/// `WTS_CONSOLE_CONNECT`: session connected to the console.
pub const SESSION_CONSOLE_CONNECT_ID: u32 = 1;
/// `WTS_CONSOLE_DISCONNECT`: session disconnected from the console.
pub const SESSION_CONSOLE_DISCONNECT_ID: u32 = 2;
/// `WTS_REMOTE_CONNECT`: session connected remotely.
pub const SESSION_REMOTE_CONNECT_ID: u32 = 3;
/// `WTS_REMOTE_DISCONNECT`: session disconnected remotely.
pub const SESSION_REMOTE_DISCONNECT_ID: u32 = 4;
/// `WTS_SESSION_LOGON`: session logon (NOT a recovery landmark here).
pub const SESSION_LOGON_ID: u32 = 5;
/// `WTS_SESSION_LOGOFF`: session logoff belongs to the terminal stop.
pub const SESSION_LOGOFF_ID: u32 = 6;
/// `WTS_SESSION_LOCK`: session locked (secure desktop shown).
pub const SESSION_LOCK_ID: u32 = 7;
/// `WTS_SESSION_UNLOCK`: session unlocked (interactive desktop back).
pub const SESSION_UNLOCK_ID: u32 = 8;
/// `WTS_SESSION_REMOTE_CONTROL`: remote-control change (NOT a landmark).
pub const SESSION_REMOTE_CONTROL_ID: u32 = 9;
/// `WTS_SESSION_CREATE`: session created (NOT a landmark here).
pub const SESSION_CREATE_ID: u32 = 10;
/// `WTS_SESSION_TERMINATE`: session terminating (terminal stop owns it).
pub const SESSION_TERMINATE_ID: u32 = 11;

/// One decoded recovery landmark. `DesktopSwitch` arrives through the
/// owner-thread WinEvent sink, never a window message; the others mirror
/// the `wParam` kinds above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandmarkKind {
    /// `PBT_APMSUSPEND`.
    PowerSuspend,
    /// `PBT_APMRESUMEAUTOMATIC` or `PBT_APMRESUMESUSPEND`.
    PowerResume,
    /// `WTS_SESSION_LOCK`.
    SessionLock,
    /// `WTS_SESSION_UNLOCK`.
    SessionUnlock,
    /// `WTS_CONSOLE_DISCONNECT` or `WTS_REMOTE_DISCONNECT`.
    SessionDisconnect,
    /// `WTS_CONSOLE_CONNECT` or `WTS_REMOTE_CONNECT`.
    SessionConnect,
    /// `EVENT_SYSTEM_DESKTOPSWITCH`.
    DesktopSwitch,
}

impl LandmarkKind {
    /// Bounded log token (no paths, ids, or content).
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::PowerSuspend => "power-suspend",
            Self::PowerResume => "power-resume",
            Self::SessionLock => "session-lock",
            Self::SessionUnlock => "session-unlock",
            Self::SessionDisconnect => "session-disconnect",
            Self::SessionConnect => "session-connect",
            Self::DesktopSwitch => "desktop-switch",
        }
    }

    /// Whether recovery must rebind the keyboard hook (real resume,
    /// unlock, connect, or a desktop switch into an interactive desktop).
    /// Suspend/lock/disconnect only discard carried state; their matching
    /// resume/unlock/connect performs the rebind.
    #[must_use]
    pub const fn needs_recovery(self) -> bool {
        match self {
            Self::PowerResume
            | Self::SessionUnlock
            | Self::SessionConnect
            | Self::DesktopSwitch => true,
            Self::PowerSuspend | Self::SessionLock | Self::SessionDisconnect => false,
        }
    }

    /// Compact latch code for the native atomic (0 reserved for none).
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::PowerSuspend => 1,
            Self::PowerResume => 2,
            Self::SessionLock => 3,
            Self::SessionUnlock => 4,
            Self::SessionDisconnect => 5,
            Self::SessionConnect => 6,
            Self::DesktopSwitch => 7,
        }
    }

    /// Inverse of [`LandmarkKind::code`]; unknown codes read `None`.
    #[must_use]
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::PowerSuspend),
            2 => Some(Self::PowerResume),
            3 => Some(Self::SessionLock),
            4 => Some(Self::SessionUnlock),
            5 => Some(Self::SessionDisconnect),
            6 => Some(Self::SessionConnect),
            7 => Some(Self::DesktopSwitch),
            _ => None,
        }
    }
}

/// Observed session-state transition for one landmark: the next packed
/// state plus whether this note is a genuine transition into an
/// interactive state (the only note that latches full recovery).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandmarkObservation {
    /// State after applying the landmark kind.
    pub state: LandmarkState,
    /// True only on a real blocked-to-interactive transition (or the
    /// first desktop switch in an interactive state): duplicate
    /// resume/unlock/connect echoes and notifications while blocked
    /// never recover.
    pub effective_recovery: bool,
    /// True when the kind changes no blocker (duplicate
    /// suspend/resume/lock/unlock/connect/disconnect echo, or a
    /// desktop switch while blocked). Such notes are ignored
    /// entirely by the latch: they must neither cancel a pending
    /// genuine recovery nor drop readiness. A desktop switch in an
    /// interactive state changes no blocker either but IS effective
    /// recovery, so it is never unchanged.
    pub unchanged: bool,
}

/// Packed session state behind the landmark latch: which blockers are
/// currently in force. Starts interactive (connected, awake, unlocked).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandmarkState {
    /// System suspended (power).
    pub suspended: bool,
    /// Session locked (secure desktop).
    pub locked: bool,
    /// Session connected (console/remote).
    pub connected: bool,
}

impl LandmarkState {
    /// The initial interactive state at process start.
    #[must_use]
    pub const fn interactive() -> Self {
        Self {
            suspended: false,
            locked: false,
            connected: true,
        }
    }

    /// True while any blocker is in force: suspend, lock, or disconnect.
    #[must_use]
    pub const fn blocked(self) -> bool {
        self.suspended || self.locked || !self.connected
    }

    /// Apply one landmark kind to the packaged state.
    ///
    /// Plain kinds (suspend/lock/disconnect) set their blocker and
    /// never recover. Recovery kinds (resume/unlock/connect) clear
    /// their blocker and recover only when the state was blocked
    /// before and is fully interactive after — a duplicate echo in an
    /// already interactive state recovers nothing, and a recovery
    /// that leaves another blocker in force (resume while still
    /// locked) recovers nothing yet either. Desktop switch never
    /// changes blockers: it recovers only in a fully interactive
    /// state (a switch into the interactive desktop); while blocked
    /// it is a plain discard echo of the earlier lock/suspend.
    #[must_use]
    pub const fn observe(self, kind: LandmarkKind) -> LandmarkObservation {
        let mut next = self;
        let mut effective = false;
        match kind {
            LandmarkKind::PowerSuspend => next.suspended = true,
            LandmarkKind::PowerResume => {
                let was = self.blocked();
                next.suspended = false;
                effective = was && !next.blocked();
            }
            LandmarkKind::SessionLock => next.locked = true,
            LandmarkKind::SessionUnlock => {
                let was = self.blocked();
                next.locked = false;
                effective = was && !next.blocked();
            }
            LandmarkKind::SessionDisconnect => next.connected = false,
            LandmarkKind::SessionConnect => {
                let was = self.blocked();
                next.connected = true;
                effective = was && !next.blocked();
            }
            LandmarkKind::DesktopSwitch => {
                effective = !self.blocked();
            }
        }
        let unchanged = !effective
            && !(next.suspended ^ self.suspended)
            && !(next.locked ^ self.locked)
            && !(next.connected ^ self.connected);
        LandmarkObservation {
            state: next,
            effective_recovery: effective,
            unchanged,
        }
    }
}

/// Decode a power/session window message id plus its `wParam` into a
/// landmark kind. Battery status changes, logon/logoff/create/remote-
/// control/terminate session changes, and every other message are NOT
/// landmarks (`None`): logoff/terminate belong to the terminal stop, and
/// a status change carries no discontinuity.
#[must_use]
pub const fn landmark_kind(msg: u32, wparam: usize) -> Option<LandmarkKind> {
    if msg == POWER_BROADCAST_MESSAGE {
        match wparam as u32 {
            POWER_SUSPEND_ID => Some(LandmarkKind::PowerSuspend),
            POWER_RESUME_AUTOMATIC_ID | POWER_RESUME_SUSPEND_ID => Some(LandmarkKind::PowerResume),
            _ => None,
        }
    } else if msg == WTS_SESSION_CHANGE_MESSAGE {
        match wparam as u32 {
            SESSION_CONSOLE_CONNECT_ID | SESSION_REMOTE_CONNECT_ID => {
                Some(LandmarkKind::SessionConnect)
            }
            SESSION_CONSOLE_DISCONNECT_ID | SESSION_REMOTE_DISCONNECT_ID => {
                Some(LandmarkKind::SessionDisconnect)
            }
            SESSION_LOCK_ID => Some(LandmarkKind::SessionLock),
            SESSION_UNLOCK_ID => Some(LandmarkKind::SessionUnlock),
            _ => None,
        }
    } else {
        None
    }
}

/// Decode an accessibility event id into a landmark kind: only the
/// desktop-switch event is one; everything else is `None`.
#[must_use]
pub const fn landmark_kind_for_event(event: u32) -> Option<LandmarkKind> {
    if event == DESKTOP_SWITCH_EVENT {
        Some(LandmarkKind::DesktopSwitch)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Unresolved conflicts.
// ---------------------------------------------------------------------------

/// One kept effective binding whose OS containment is known-incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedConflict {
    pub id: &'static str,
    pub chord: String,
    pub note: &'static str,
}

/// True for the two known-incomplete containment notes (Xbox Game Bar on
/// Win+G, Xbox mode on Win+F11). Other kept chords stay silent (physical
/// containment remains unproven; the tray warns only known unresolved
/// conflicts).
#[must_use]
pub fn is_incomplete_containment(note: &str) -> bool {
    note.contains("cannot fully contain") || note.contains("containment is incomplete")
}

/// Unresolved conflicts for the tray: active plus effective bindings with
/// known-unresolved OS conflicts, evaluated at the actual enabled/rebound
/// chords. `takeover` is the runtime keyboard policy: with takeover off every
/// kept chord passes through natively by user choice, so nothing warns (even
/// with the Win+L opt-in on). `allow_win_l` is the runtime Win+L opt-in
/// (CLI `--allow-win-l` via `state.keyboard.allow_win_l`): the OS lock chord
/// warns only when it is actually kept as Win+L and the opt-in allows it (the
/// hook cannot reliably intercept it); a gated/passing-through, rebound-away,
/// or disabled Win+L never warns. Disabled bindings pass through natively by
/// user choice and unimplemented rows never intercept: none of those warn.
/// Other kept chords stay silent (physical containment remains unproven; the
/// tray warns only known unresolved conflicts).
#[must_use]
pub fn unresolved_conflicts(
    settings: &Settings,
    takeover: bool,
    allow_win_l: bool,
) -> Vec<UnresolvedConflict> {
    if !takeover {
        return Vec::new();
    }
    effective_bindings(settings)
        .into_iter()
        .filter(|row| row.active && row.effective)
        .filter_map(|row| {
            let note = row.conflict?;
            if is_incomplete_containment(note) {
                return Some(UnresolvedConflict {
                    id: row.id,
                    chord: row.chords.join(", "),
                    note,
                });
            }
            if allow_win_l
                && note.contains("cannot reliably intercept")
                && row.chords.iter().any(|chord| chord == "Win+L")
            {
                return Some(UnresolvedConflict {
                    id: row.id,
                    chord: row.chords.join(", "),
                    note,
                });
            }
            None
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Menu model.
// ---------------------------------------------------------------------------

/// One popup-menu entry in top-to-bottom order. Absent rows (no conflict,
/// no output groups) simply never appear; there is no hidden-row state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuItem {
    Command {
        id: u32,
        label: String,
        enabled: bool,
        /// Checked presentation (tiled checkbox, default radios, active
        /// workspace rows).
        checked: bool,
        /// Core workspace identity `(input group, row)` for workspace
        /// rows; `None` for every fixed row. A pick routes through
        /// this index, never through display position.
        workspace_index: Option<(usize, usize)>,
    },
    /// Disabled output heading naming the group below it (not a command;
    /// menu tracking never returns it).
    Heading {
        label: String,
    },
    /// Submenu parent with command children (the new-workspaces
    /// default choices). The parent itself is never a tracking
    /// return; a pick returns a child command id.
    Submenu {
        label: String,
        enabled: bool,
        children: Vec<MenuItem>,
    },
    Separator,
}

/// Total workspace rows across the groups: the flat render-order count
/// the native menu bounds pager ids against.
#[must_use]
pub fn workspace_row_count(outputs: &[AppMenuOutput]) -> usize {
    outputs.iter().map(|group| group.workspaces.len()).sum()
}

/// Workspace command facts `(id, checked)` for grouping, or `None`
/// for non-workspace rows: `Some(group)` keys a consecutive run.
#[cfg(any(windows, test))]
fn workspace_command(item: &MenuItem) -> Option<(usize, u32, bool)> {
    match item {
        MenuItem::Command {
            id,
            checked,
            workspace_index: Some((group, _)),
            ..
        } => Some((*group, *id, *checked)),
        _ => None,
    }
}

/// Allocation-free iterator over each display group's inclusive
/// radio range `(first_id, last_id, checked_id)` in the built items
/// (display order; core sorts groups, so an input-order walk would
/// bullet wrong rows). Runs are consecutive workspace commands
/// sharing one input group; a run with no checked row yields
/// nothing, and `checked_id` is the first checked row (the legacy
/// position-of-first-active behaviour on duplicate active facts).
/// `cfg` mirrors the sole production caller (`ffi::tray`, windows)
/// plus tests so non-windows clippy sees no dead code.
#[cfg(any(windows, test))]
pub(crate) fn workspace_radio_ranges(
    items: &[MenuItem],
) -> impl Iterator<Item = (u32, u32, u32)> + '_ {
    items
        .chunk_by(|a, b| {
            workspace_command(a)
                .zip(workspace_command(b))
                .is_some_and(|(x, y)| x.0 == y.0)
        })
        .filter_map(|run| {
            let mut checked = None;
            for item in run {
                if let Some((_, id, true)) = workspace_command(item)
                    && checked.is_none()
                {
                    checked = Some(id);
                }
            }
            let (_, first, _) = workspace_command(run.first()?)?;
            let (_, last, _) = workspace_command(run.last()?)?;
            Some((first, last, checked?))
        })
}

/// `(output, workspace)` identity of the workspace row named by a core
/// `workspace_index` (original input group index and row index within
/// that group), or `None` when out of range. `workspace_ids` runs
/// parallel to `outputs`: the opaque workspace ids captured beside
/// the menu facts, in input order, so a pick routes by index whatever
/// the display order core chose.
#[must_use]
pub fn workspace_identity_at<'a>(
    outputs: &'a [AppMenuOutput],
    workspace_ids: &'a [Vec<String>],
    workspace_index: (usize, usize),
) -> Option<(&'a str, &'a str)> {
    let (group_index, row_index) = workspace_index;
    let output = outputs.get(group_index)?;
    let ids = workspace_ids.get(group_index)?;
    ids.get(row_index)
        .map(|workspace| (output.key.as_str(), workspace.as_str()))
}

/// Workspace section of the tray menu: the current-workspace tiled state
/// (`None` when the scope is unreadable: the checkbox disables while the
/// default choices stay usable) plus the persisted new-workspace default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceMenu {
    pub current_tiled: Option<bool>,
    pub default_tiled: bool,
}

impl WorkspaceMenu {
    #[must_use]
    pub const fn new(current_tiled: Option<bool>, default_tiled: bool) -> Self {
        Self {
            current_tiled,
            default_tiled,
        }
    }
}

/// Scoped tray-toggle request: the opaque `(output, workspace)` rendered with
/// the menu. The owner drains it once on its pump and applies it only when
/// the live active workspace still matches exactly; a stale render or a
/// switched output refuses with no guessed fallback scope. Same-process
/// menu-to-pump lifetime needs no generation: the modal menu blocks the pump
/// between render and pick, so a drained request is either current or refused
/// below, never replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggleScope {
    pub output: String,
    pub workspace: String,
}

impl ToggleScope {
    #[must_use]
    pub fn new(output: &str, workspace: &str) -> Self {
        Self {
            output: output.to_owned(),
            workspace: workspace.to_owned(),
        }
    }
}

/// Verify one drained toggle request against the live active workspace.
/// True only when the rendered scope still names the live active pair;
/// `None` on either side (unreadable render scope, unknown live output)
/// refuses. The checkbox truth visible on the immediately following menu
/// comes from the per-pump `sync_workspace` refresh, never from this.
#[must_use]
pub fn verify_toggle_scope(rendered: Option<(&str, &str)>, live: Option<(&str, &str)>) -> bool {
    match (rendered, live) {
        (Some((output, workspace)), Some((live_output, live_workspace))) => {
            output == live_output && workspace == live_workspace
        }
        _ => false,
    }
}

/// Build the tray menu through the shared app-menu rules
/// (`tiler_core::app_menu::app_menu_rows`): conflict row (top, only when
/// `conflict_visible`; enabled exactly when `settings_available`, its
/// link target), the disabled live-status row, the current-workspace
/// checkbox (disabled without a readable scope), the single
/// new-workspaces submenu (`New workspaces: Tiled` or
/// `New workspaces: Floating` showing the current value; its
/// `Tiled`/`Floating` children carry exactly one checked - the
/// persisted Windows default is always known), the shown output groups' workspace rows
/// (core mints the `Display N` heading only when two or more groups
/// are shown, so the single focused-output group renders headingless),
/// Settings, then `Quit` (still `MENU_ID_STOP` internally, same
/// graceful-stop routing). Workspace rows take native ids in flat
/// render order across the shown groups (`1100 + flat index`, see
/// `crate::tray_pager`) and carry their core `workspace_index`; a pick
/// routes through that index ([`workspace_identity_at`], stale renders
/// refuse at dispatch like the toggle fence), never through display
/// position. Separators come from core `separator_before`: before the
/// current row, before the first row of each shown group, and before
/// Settings.
#[must_use]
pub fn menu_items(
    conflict_visible: bool,
    status_line: &str,
    workspace: WorkspaceMenu,
    outputs: &[AppMenuOutput],
    settings_available: bool,
) -> Vec<MenuItem> {
    let input = AppMenuInput {
        conflict_label: conflict_visible.then(|| CONFLICT_LABEL.to_owned()),
        status_label: Some(status_line.to_owned()),
        current_tiled: workspace.current_tiled,
        default_tiled: Some(workspace.default_tiled),
        outputs: outputs.to_vec(),
        settings_available,
        quit_supported: true,
    };
    let fixed_id = |kind: AppMenuRowKind| match kind {
        AppMenuRowKind::Conflict => MENU_ID_CONFLICT,
        AppMenuRowKind::Status => MENU_ID_STATUS,
        AppMenuRowKind::Current => MENU_ID_WORKSPACE_TOGGLE,
        AppMenuRowKind::Default => MENU_ID_DEFAULT,
        AppMenuRowKind::Settings => MENU_ID_SETTINGS,
        AppMenuRowKind::Quit => MENU_ID_STOP,
        AppMenuRowKind::Output | AppMenuRowKind::Workspace => {
            unreachable!("headings and workspace rows take the grouped path below")
        }
    };
    let mut workspace_flat = 0usize;
    let mut items = Vec::new();
    for row in app_menu_rows(&input) {
        if row.separator_before {
            items.push(MenuItem::Separator);
        }
        match row.kind {
            AppMenuRowKind::Output => items.push(MenuItem::Heading {
                label: row.label.into_owned(),
            }),
            AppMenuRowKind::Workspace => {
                let id = crate::tray_pager::menu_id_for_index(workspace_flat);
                workspace_flat += 1;
                items.push(MenuItem::Command {
                    id,
                    label: row.label.into_owned(),
                    enabled: row.enabled,
                    checked: row.checked,
                    workspace_index: row.workspace_index,
                });
            }
            AppMenuRowKind::Default => {
                let children = row
                    .children
                    .iter()
                    .map(|child| {
                        let id = match child.choice {
                            tiler_core::app_menu::AppMenuDefaultChoice::Tiled => {
                                MENU_ID_DEFAULT_TILED
                            }
                            tiler_core::app_menu::AppMenuDefaultChoice::Floating => {
                                MENU_ID_DEFAULT_FLOATING
                            }
                        };
                        MenuItem::Command {
                            id,
                            label: child.label.to_owned(),
                            enabled: row.enabled,
                            checked: child.checked,
                            workspace_index: None,
                        }
                    })
                    .collect();
                items.push(MenuItem::Submenu {
                    label: row.label.into_owned(),
                    enabled: row.enabled,
                    children,
                });
            }
            kind => items.push(MenuItem::Command {
                id: fixed_id(kind),
                label: row.label.into_owned(),
                enabled: row.enabled,
                checked: row.checked,
                workspace_index: row.workspace_index,
            }),
        }
    }
    items
}

/// Disabled status-row text for the menu: enabled state plus the owner's
/// settings status (`saved:N`, `missing: defaults`, `degraded:...`).
#[must_use]
pub fn status_line(settings_status: &str) -> String {
    let short: String = settings_status.chars().take(64).collect();
    format!("Status: Enabled ({short})")
}

// ---------------------------------------------------------------------------
// Menu tracking cancellation and pick outcome.
// ---------------------------------------------------------------------------

/// Outcome of one tray-menu pick after tracking returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuPickOutcome {
    /// Open Settings (top conflict row or Settings row).
    SpawnSettings,
    /// Graceful owner stop through the normal cleanup path.
    RequestStop,
    /// Flip the current-workspace tiling mode on the owner loop.
    ToggleWorkspace,
    /// Persist the new-workspace default (never a session override).
    PersistDefault { default_tiled: bool },
    /// Select one workspace row, named by its core `workspace_index`
    /// (original input group index and row index within that group).
    SelectWorkspace { workspace_index: (usize, usize) },
    /// Dismissal, disabled status row, unknown id, or a pick discarded by a
    /// racing graceful stop: no spawn, no toggle, no write.
    Noop,
}

/// Pure post-tracking decision used by the native menu path. `picked` is the
/// tracking return (0 when cancelled or dismissed), `stop_during` whether a
/// graceful stop was observed while the menu was open, and
/// `toggle_available` whether the rendered scope can carry a toggle (live
/// current scope present, the same fence the native side enforces). A stop
/// wins over any racing pick except the Quit pick itself (already stopping):
/// settings spawns, workspace toggles and default persists are discarded so
/// teardown mutates nothing. Dismissal, the disabled status row and unknown
/// ids are always noop.
#[must_use]
pub const fn resolve_menu_pick(
    picked: u32,
    stop_during: bool,
    toggle_available: bool,
) -> MenuPickOutcome {
    resolve_menu_pick_with_pager(picked, stop_during, toggle_available, None)
}

/// Pure post-tracking decision with the workspace section:
/// `workspace_index` is the picked row's core index (`Some` only when
/// `picked` names a rendered workspace row, resolved from the rendered
/// items by the native side). Workspace rows resolve to
/// `SelectWorkspace` carrying that index; out-of-range ids stay noop,
/// and a racing stop discards workspace picks like every other pick
/// except Quit itself.
#[must_use]
pub const fn resolve_menu_pick_with_pager(
    picked: u32,
    stop_during: bool,
    toggle_available: bool,
    workspace_index: Option<(usize, usize)>,
) -> MenuPickOutcome {
    if stop_during && picked != MENU_ID_STOP {
        return MenuPickOutcome::Noop;
    }
    if picked >= crate::tray_pager::MENU_ID_WORKSPACE_FIRST {
        return match workspace_index {
            Some(workspace_index) => MenuPickOutcome::SelectWorkspace { workspace_index },
            None => MenuPickOutcome::Noop,
        };
    }
    match picked {
        MENU_ID_CONFLICT | MENU_ID_SETTINGS => MenuPickOutcome::SpawnSettings,
        MENU_ID_STOP => MenuPickOutcome::RequestStop,
        MENU_ID_STATUS => MenuPickOutcome::Noop,
        MENU_ID_WORKSPACE_TOGGLE => {
            if toggle_available {
                MenuPickOutcome::ToggleWorkspace
            } else {
                MenuPickOutcome::Noop
            }
        }
        MENU_ID_DEFAULT_TILED => MenuPickOutcome::PersistDefault {
            default_tiled: true,
        },
        MENU_ID_DEFAULT_FLOATING => MenuPickOutcome::PersistDefault {
            default_tiled: false,
        },
        _ => MenuPickOutcome::Noop,
    }
}

/// Pure menu-cancel predicate used by the native stop-timer handler: cancel
/// only when a stop is observed while a track is actually active (the handler
/// passes the live tracking guard, cleared before teardown so a queued stale
/// timer cannot cancel anything).
#[must_use]
pub const fn menu_cancel_due(stop_requested: bool, menu_open: bool) -> bool {
    stop_requested && menu_open
}

/// Whether a fresh menu track may start: refuses while a track is already
/// active on this owner (a second tray callback dispatched by the modal track
/// never opens its own menu; nested submenus stay internal to the one track).
#[must_use]
pub const fn menu_track_enter(menu_tracking: bool) -> bool {
    !menu_tracking
}

/// Whether menu tracking may proceed: the legacy path needs no timer, while
/// the stop-aware path proceeds only with its timer installed. A failed
/// install fails closed (no untracked blocking menu) so graceful stop cannot
/// starve again.
#[must_use]
pub const fn menu_track_proceed(stop_timer_needed: bool, timer_installed: bool) -> bool {
    !stop_timer_needed || timer_installed
}

// ---------------------------------------------------------------------------
// First run.
// ---------------------------------------------------------------------------

/// First-run preset choice offered when the settings file is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRunChoice {
    Authentic,
    Compatible,
}

impl FirstRunChoice {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentic => "authentic",
            Self::Compatible => "compatible",
        }
    }
}

/// Native prompt body: the two presets plus the brief Win+G/Win+F11 Xbox and
/// Game Bar implication. The owned dialog labels its buttons directly, so no
/// button mapping is encoded here.
#[must_use]
pub fn first_run_body() -> String {
    "Choose the shortcut preset for this PC.\n\n\
     Authentic keeps the KDE shortcut catalog, including \
     Win+G (float) and Win+F11 (fullscreen). Windows also owns those chords \
     for Xbox Game Bar and Xbox mode, and the tiler cannot fully contain \
     the OS handlers there.\n\n\
     Compatible disables every other OS-conflicting chord and rebinds float \
     to Win+Ctrl+G and fullscreen to Win+Ctrl+F11; rows can be re-enabled or rebound later in \
     Settings.\n\n\
     Choose Authentic or Compatible."
        .to_owned()
}

/// Validated settings for one first-run choice. Authentic is the catalog
/// defaults; compatible is the deterministic reset disabling the 39
/// OS-conflicting rows and rebinding float/fullscreen to Win+Ctrl+G /
/// Win+Ctrl+F11 (Win+L opt-in preserved in both).
#[must_use]
pub fn settings_for_choice(choice: FirstRunChoice) -> Settings {
    let mut settings = Settings::default();
    if choice == FirstRunChoice::Compatible {
        apply_preset(&mut settings, crate::settings::Preset::Compatible);
    }
    settings
}

/// Whether the owner shows the first-run prompt: only when the settings file
/// is absent and no graceful stop was already requested. A stop racing
/// startup skips the modal UI so the loop exits promptly.
#[must_use]
pub const fn first_run_should_prompt(file_missing_before: bool, stop_before: bool) -> bool {
    file_missing_before && !stop_before
}

/// Post-prompt first-run outcome: what the owner does with a prompt result.
/// `choice` is the prompt outcome (`None` when dismissed), `file_missing_after`
/// is the lease-held recheck after the prompt, and `stop_during` is the
/// lease-held stop recheck after the prompt. A stop observed while the prompt
/// was pending wins over any pending choice: nothing is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRunPostDecision {
    Publish(FirstRunChoice),
    DiscardPresent,
    DismissedUnsaved,
    CancelledStopped,
}

/// Pure post-prompt decision used by the actual owner path. Order matters:
/// stop-during wins over a racing choice (no write), then dismissal (no
/// write), then a file that appeared mid-prompt (discard, no overwrite), else
/// publish the choice.
#[must_use]
pub const fn first_run_post_decision(
    choice: Option<FirstRunChoice>,
    file_missing_after: bool,
    stop_during: bool,
) -> FirstRunPostDecision {
    if stop_during {
        return FirstRunPostDecision::CancelledStopped;
    }
    let Some(choice) = choice else {
        return FirstRunPostDecision::DismissedUnsaved;
    };
    if !file_missing_after {
        return FirstRunPostDecision::DiscardPresent;
    }
    FirstRunPostDecision::Publish(choice)
}

// ---------------------------------------------------------------------------
// Tiling glyph: embedded straight-alpha BGRA logo rasters (top-down,
// B,G,R,A per pixel) at the generated sizes, with tray-only overlays
// composed into a caller-owned buffer (no heap raster, no text
// formatting: ordinal digits are extracted arithmetically into a
// fixed stack array). The canonical cyan pane is light on a light
// taskbar, so the logo composites over a tight dark backplate with a
// pale rim (the SVG/ICO assets are unchanged); warning badge and
// ordinal chip are hard pixel-grid shapes on that plate.
// ---------------------------------------------------------------------------

const BASE_16: &[u8] = include_bytes!("../../../assets/icons/omnitiler-16.bgra");
const BASE_20: &[u8] = include_bytes!("../../../assets/icons/omnitiler-20.bgra");
const BASE_24: &[u8] = include_bytes!("../../../assets/icons/omnitiler-24.bgra");
const BASE_32: &[u8] = include_bytes!("../../../assets/icons/omnitiler-32.bgra");

const _: () = assert!(BASE_16.len() == 16 * 16 * 4);
const _: () = assert!(BASE_20.len() == 20 * 20 * 4);
const _: () = assert!(BASE_24.len() == 24 * 24 * 4);
const _: () = assert!(BASE_32.len() == 32 * 32 * 4);

fn base_bgra(size: usize) -> Option<&'static [u8]> {
    match size {
        16 => Some(BASE_16),
        20 => Some(BASE_20),
        24 => Some(BASE_24),
        32 => Some(BASE_32),
        _ => None,
    }
}

/// Generated raster for a taskbar DPI: direct thresholds (ties round
/// up to the larger raster, which the shell downscales; 0 falls in
/// the first band).
#[must_use]
pub const fn tray_icon_size_for_dpi(dpi: u32) -> usize {
    if dpi < 108 {
        16
    } else if dpi < 132 {
        20
    } else if dpi < 168 {
        24
    } else {
        32
    }
}

/// Dark-slate backplate fill `#1E293B`, pale rim `#CBD5E1` (BGRA).
const PLATE_FILL: [u8; 4] = [0x3B, 0x29, 0x1E, 0xFF];
const PLATE_EDGE: [u8; 4] = [0xE1, 0xD5, 0xCB, 0xFF];
/// Flat ordinal chip fill `#020617` (BGRA; no rim, so white digit
/// strokes never touch a pale edge).
const CHIP_FILL: [u8; 4] = [0x17, 0x06, 0x02, 0xFF];
const WARN: [u8; 4] = [0x29, 0xB4, 0xF0, 0xFF];
const WARN_INK: [u8; 4] = [0x1A, 0x1A, 0x1A, 0xFF];
const DIGIT_INK: [u8; 4] = [0xFF, 0xFF, 0xFF, 0xFF];

/// 3x5 micro font for `0..=9`: each row holds 3 bits (high bit left).
const DIGIT_FONT: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];
const PLUS_FONT: [u8; 5] = [0b010, 0b010, 0b111, 0b010, 0b010];
const PLUS_CELL: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    radius: usize,
}

fn shrunk(rect: Rect, by: usize) -> Rect {
    Rect {
        x: rect.x + by,
        y: rect.y + by,
        w: rect.w.saturating_sub(2 * by),
        h: rect.h.saturating_sub(2 * by),
        radius: rect.radius.saturating_sub(by),
    }
}

fn put_pixel(pixels: &mut [u8], size: usize, x: usize, y: usize, color: [u8; 4]) {
    if x < size && y < size {
        let at = (y * size + x) * 4;
        if at + 4 <= pixels.len() {
            pixels[at..at + 4].copy_from_slice(&color);
        }
    }
}

/// Hard pixel-grid membership: the pixel centre (doubled integer
/// coordinates) inside the rounded rect.
fn in_rounded_rect(x: usize, y: usize, rect: &Rect) -> bool {
    if rect.w == 0 || rect.h == 0 {
        return false;
    }
    let r = (2 * rect.radius.min(rect.w / 2).min(rect.h / 2)) as i32;
    let (px, py) = (2 * x as i32 + 1, 2 * y as i32 + 1);
    let (x0, y0) = (2 * rect.x as i32, 2 * rect.y as i32);
    let (x1, y1) = (x0 + 2 * rect.w as i32, y0 + 2 * rect.h as i32);
    if px < x0 || px >= x1 || py < y0 || py >= y1 {
        return false;
    }
    let dx = px - px.clamp(x0 + r, x1 - r);
    let dy = py - py.clamp(y0 + r, y1 - r);
    dx * dx + dy * dy <= r * r
}

fn fill_rounded_rect(pixels: &mut [u8], size: usize, rect: &Rect, color: [u8; 4]) {
    for y in rect.y..rect.y.saturating_add(rect.h) {
        for x in rect.x..rect.x.saturating_add(rect.w) {
            if in_rounded_rect(x, y, rect) {
                put_pixel(pixels, size, x, y, color);
            }
        }
    }
}

fn tray_inset(size: usize) -> usize {
    (size / 16).max(1)
}

/// Tight dark backplate behind the logo: the asset squircle inset by
/// the transparent logo padding, expanded by roughly that padding.
fn plate_rect(size: usize) -> Rect {
    let inset = tray_inset(size);
    let w = size.saturating_sub(2 * inset);
    Rect {
        x: inset,
        y: inset,
        w,
        h: w,
        radius: w / 4,
    }
}

fn badge_rect(size: usize) -> Rect {
    let b = (size * 2 / 5).clamp(5, 13);
    let inset = tray_inset(size) + 1;
    let at = size.saturating_sub(inset + b);
    Rect {
        x: at,
        y: at,
        w: b,
        h: b,
        radius: b / 4,
    }
}

/// Amber rounded badge with a dark exclamation (bar plus dot) over
/// the bottom-right of the backplate.
fn draw_warning(pixels: &mut [u8], size: usize) {
    let rect = badge_rect(size);
    fill_rounded_rect(pixels, size, &rect, WARN);
    let bar_w = if rect.w >= 10 { 2 } else { 1 };
    let bar_x = rect.x + (rect.w - bar_w) / 2;
    let inner_y = rect.y + 1;
    let bar_h = rect.h.saturating_sub(2).saturating_sub(bar_w + 1);
    for y in inner_y..inner_y + bar_h {
        for x in bar_x..bar_x + bar_w {
            put_pixel(pixels, size, x, y, WARN_INK);
        }
    }
    let dot_y = inner_y + bar_h + 1;
    for y in dot_y..dot_y + bar_w {
        for x in bar_x..bar_x + bar_w {
            put_pixel(pixels, size, x, y, WARN_INK);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OrdinalLayout {
    rect: Rect,
    scale: usize,
    pad: usize,
    cells: [u8; 10],
    len: usize,
}

/// Ordinal chip layout for one raster. Digits are extracted
/// arithmetically (no formatting allocation). The layout is stable
/// whether or not the warning badge is showing: the chip always
/// reserves the badge band at the bottom, so toggling the warning
/// never rescales the digits. The largest scale (3, then 2, then 1)
/// whose chip fits wins; an ordinal with more digits than the
/// scale-1 capacity saturates visibly (leading digits plus a `+`
/// cell) instead of clipping silently.
fn ordinal_layout(size: usize, ordinal: u32) -> OrdinalLayout {
    let mut digits = [0u8; 10];
    let mut n = 0usize;
    let mut v = ordinal;
    loop {
        digits[n] = (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    digits[..n].reverse();
    let inset = tray_inset(size);
    let max_w = size.saturating_sub(2 * inset);
    let max_h = badge_rect(size).y.saturating_sub(inset);
    let fits = |cells: usize, scale: usize| {
        let pad = if scale >= 3 { 2 } else { 1 };
        scale * (4 * cells - 1) + 2 * pad <= max_w && 5 * scale + 2 * pad <= max_h
    };
    let mut scale = 1usize;
    for cand in [3usize, 2, 1] {
        if fits(n, cand) {
            scale = cand;
            break;
        }
    }
    let mut len = n;
    let mut overflow = false;
    if !fits(n, scale) {
        // Scale 1 with pad 1: 4k - 1 + 2 <= max_w, so k <= (max_w - 1) / 4.
        let max_cells = ((max_w.saturating_sub(1)) / 4).max(1);
        if n > max_cells {
            len = max_cells;
            overflow = true;
        }
    }
    let pad = if scale >= 3 { 2 } else { 1 };
    let mut cells = [0u8; 10];
    if overflow {
        let shown = len.saturating_sub(1);
        cells[..shown].copy_from_slice(&digits[..shown]);
        cells[shown] = PLUS_CELL;
    } else {
        cells[..len].copy_from_slice(&digits[..len]);
    }
    let w = scale * (4 * len - 1) + 2 * pad;
    let h = 5 * scale + 2 * pad;
    OrdinalLayout {
        rect: Rect {
            x: inset,
            y: inset,
            w,
            h,
            radius: (h / 4).max(1),
        },
        scale,
        pad,
        cells,
        len,
    }
}

/// Flat dark ordinal chip with white digits over the top-left of
/// the backplate, clear of the warning badge.
fn draw_ordinal_chip(pixels: &mut [u8], size: usize, layout: &OrdinalLayout) {
    fill_rounded_rect(pixels, size, &layout.rect, CHIP_FILL);
    for (slot, &cell) in layout.cells[..layout.len].iter().enumerate() {
        let glyph = if cell == PLUS_CELL {
            PLUS_FONT
        } else {
            DIGIT_FONT[cell as usize]
        };
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..3 {
                if bits & (1 << (2 - col)) == 0 {
                    continue;
                }
                let bx = layout.rect.x + layout.pad + slot * 4 * layout.scale + col * layout.scale;
                let by = layout.rect.y + layout.pad + row * layout.scale;
                for dy in 0..layout.scale {
                    for dx in 0..layout.scale {
                        put_pixel(pixels, size, bx + dx, by + dy, DIGIT_INK);
                    }
                }
            }
        }
    }
}

/// Render the tray icon at a generated size from the embedded logo:
/// backplate plus logo, the amber warning badge when `warning`, and
/// the focused-output active 1-based ordinal chip when `ordinal` is
/// `Some`. Writes straight-alpha BGRA (logo pixels composited over
/// the opaque plate) into the first `size * size * 4` bytes of
/// `out`; false for unsupported sizes or a short buffer.
pub fn render_tray_icon(size: usize, warning: bool, ordinal: Option<u32>, out: &mut [u8]) -> bool {
    let Some(base) = base_bgra(size) else {
        return false;
    };
    let total = size * size * 4;
    if out.len() < total {
        return false;
    }
    out[..total].fill(0);
    let plate = plate_rect(size);
    let plate_inner = shrunk(plate, 1);
    for y in 0..size {
        for x in 0..size {
            let at = (y * size + x) * 4;
            let px = [base[at], base[at + 1], base[at + 2], base[at + 3]];
            let plate_color = if in_rounded_rect(x, y, &plate_inner) {
                Some(PLATE_FILL)
            } else if in_rounded_rect(x, y, &plate) {
                Some(PLATE_EDGE)
            } else {
                None
            };
            let composed = match plate_color {
                Some(pc) => {
                    let a = u32::from(px[3]);
                    let blend = |c: u8, p: u8| {
                        ((u32::from(c) * a + u32::from(p) * (255 - a) + 127) / 255) as u8
                    };
                    [
                        blend(px[0], pc[0]),
                        blend(px[1], pc[1]),
                        blend(px[2], pc[2]),
                        0xFF,
                    ]
                }
                None => px,
            };
            out[at..at + 4].copy_from_slice(&composed);
        }
    }
    if warning {
        draw_warning(out, size);
    }
    if let Some(ordinal) = ordinal {
        let layout = ordinal_layout(size, ordinal);
        draw_ordinal_chip(out, size, &layout);
    }
    true
}

// ---------------------------------------------------------------------------
// Icon add/remove state machine.
// ---------------------------------------------------------------------------

/// Duplicate-add gate. The caller issues exactly one `NIM_ADD` per
/// `needs_add() == true`, marks `on_added()`, and issues `NIM_DELETE` once
/// via `on_removed()`. Explorer-restart recovery is MODIFY-first through
/// [`taskbar_recovery`]: a surviving icon answers `NIM_MODIFY`, so no
/// duplicate add is ever issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayIconState {
    added: bool,
}

impl TrayIconState {
    #[must_use]
    pub const fn new() -> Self {
        Self { added: false }
    }

    #[must_use]
    pub const fn is_added(self) -> bool {
        self.added
    }

    #[must_use]
    pub const fn needs_add(self) -> bool {
        !self.added
    }

    pub const fn on_added(&mut self) {
        self.added = true;
    }

    pub const fn on_removed(&mut self) {
        self.added = false;
    }
}

/// Outcome of one `TaskbarCreated` recovery attempt. The native side tries
/// `NIM_MODIFY` first (the icon survived: a duplicate `NIM_ADD` would fail),
/// else a tolerant remove plus re-add. `Pending` keeps the state gate open
/// so the normal sync retries the add; exactly one bounded `tray-taskbar`
/// log line carries the outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarRecovery {
    Revalidated,
    ReAdded,
    Pending,
}

/// Pure `TaskbarCreated` recovery decision: a successful modify means the
/// icon survived (no add attempted); otherwise the re-add result decides.
#[must_use]
pub const fn taskbar_recovery(modify_ok: bool, add_ok: bool) -> TaskbarRecovery {
    if modify_ok {
        TaskbarRecovery::Revalidated
    } else if add_ok {
        TaskbarRecovery::ReAdded
    } else {
        TaskbarRecovery::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        BindingSetting, BindingState, compatible_disabled_ids, validate_settings,
    };

    fn authentic() -> Settings {
        Settings::default()
    }

    #[test]
    fn landmark_decode_covers_power_and_session_kinds() {
        use LandmarkKind as K;
        // Power: suspend discards, resume (both flavours) recovers, the
        // battery status change is not a landmark.
        assert_eq!(
            landmark_kind(POWER_BROADCAST_MESSAGE, POWER_SUSPEND_ID as usize),
            Some(K::PowerSuspend)
        );
        assert_eq!(
            landmark_kind(POWER_BROADCAST_MESSAGE, POWER_RESUME_AUTOMATIC_ID as usize),
            Some(K::PowerResume)
        );
        assert_eq!(
            landmark_kind(POWER_BROADCAST_MESSAGE, POWER_RESUME_SUSPEND_ID as usize),
            Some(K::PowerResume)
        );
        assert_eq!(
            landmark_kind(POWER_BROADCAST_MESSAGE, POWER_STATUS_CHANGE_ID as usize),
            None
        );
        // Session: lock/unlock and both connect/disconnect flavours.
        assert_eq!(
            landmark_kind(WTS_SESSION_CHANGE_MESSAGE, SESSION_LOCK_ID as usize),
            Some(K::SessionLock)
        );
        assert_eq!(
            landmark_kind(WTS_SESSION_CHANGE_MESSAGE, SESSION_UNLOCK_ID as usize),
            Some(K::SessionUnlock)
        );
        assert_eq!(
            landmark_kind(
                WTS_SESSION_CHANGE_MESSAGE,
                SESSION_CONSOLE_DISCONNECT_ID as usize
            ),
            Some(K::SessionDisconnect)
        );
        assert_eq!(
            landmark_kind(
                WTS_SESSION_CHANGE_MESSAGE,
                SESSION_REMOTE_DISCONNECT_ID as usize
            ),
            Some(K::SessionDisconnect)
        );
        assert_eq!(
            landmark_kind(
                WTS_SESSION_CHANGE_MESSAGE,
                SESSION_CONSOLE_CONNECT_ID as usize
            ),
            Some(K::SessionConnect)
        );
        assert_eq!(
            landmark_kind(
                WTS_SESSION_CHANGE_MESSAGE,
                SESSION_REMOTE_CONNECT_ID as usize
            ),
            Some(K::SessionConnect)
        );
        // Logon/logoff/create/remote-control/terminate are not landmarks:
        // logoff/terminate belong to the terminal stop, the rest carry no
        // discontinuity for this process.
        for id in [
            SESSION_LOGON_ID,
            SESSION_LOGOFF_ID,
            SESSION_REMOTE_CONTROL_ID,
            SESSION_CREATE_ID,
            SESSION_TERMINATE_ID,
        ] {
            assert_eq!(landmark_kind(WTS_SESSION_CHANGE_MESSAGE, id as usize), None);
        }
        // Session-end messages and ordinary messages never decode.
        assert_eq!(landmark_kind(QUERY_END_SESSION_MESSAGE, 0), None);
        assert_eq!(landmark_kind(END_SESSION_MESSAGE, 1), None);
        assert_eq!(landmark_kind(0x0201, 0), None);
        // The desktop-switch accessibility event decodes; foreground does not.
        assert_eq!(
            landmark_kind_for_event(DESKTOP_SWITCH_EVENT),
            Some(K::DesktopSwitch)
        );
        assert_eq!(landmark_kind_for_event(0x0003), None);
    }

    #[test]
    fn landmark_recovery_flags_and_codes_round_trip() {
        use LandmarkKind as K;
        for kind in [
            K::PowerSuspend,
            K::PowerResume,
            K::SessionLock,
            K::SessionUnlock,
            K::SessionDisconnect,
            K::SessionConnect,
            K::DesktopSwitch,
        ] {
            assert_eq!(K::from_code(kind.code()), Some(kind));
            assert!(!kind.token().is_empty());
        }
        assert_eq!(K::from_code(0), None);
        assert_eq!(K::from_code(99), None);
        // Recovery (rebind) only on real resume/unlock/connect/desktop.
        assert!(K::PowerResume.needs_recovery());
        assert!(K::SessionUnlock.needs_recovery());
        assert!(K::SessionConnect.needs_recovery());
        assert!(K::DesktopSwitch.needs_recovery());
        assert!(!K::PowerSuspend.needs_recovery());
        assert!(!K::SessionLock.needs_recovery());
        assert!(!K::SessionDisconnect.needs_recovery());
    }

    #[test]
    fn landmark_state_recovers_only_on_real_transitions() {
        use LandmarkKind as K;
        let start = LandmarkState::interactive();
        // Suspend then resume: real transition, effective.
        let suspended = start.observe(K::PowerSuspend);
        assert!(!suspended.effective_recovery);
        assert!(suspended.state.blocked());
        let resumed = suspended.state.observe(K::PowerResume);
        assert!(resumed.effective_recovery);
        assert!(!resumed.state.blocked());
        // Duplicate resume while already awake: no recovery.
        let dup = resumed.state.observe(K::PowerResume);
        assert!(!dup.effective_recovery);
        // Lock then unlock: real transition, effective. Duplicate
        // unlock while already unlocked: no recovery.
        let locked = start.observe(K::SessionLock);
        assert!(!locked.effective_recovery);
        let unlocked = locked.state.observe(K::SessionUnlock);
        assert!(unlocked.effective_recovery);
        assert!(!unlocked.state.observe(K::SessionUnlock).effective_recovery);
        // Resume while still locked does not recover yet; the unlock
        // after it does.
        let both = start
            .observe(K::SessionLock)
            .state
            .observe(K::PowerSuspend)
            .state;
        let resumed_locked = both.observe(K::PowerResume);
        assert!(!resumed_locked.effective_recovery, "still locked");
        assert!(resumed_locked.state.locked);
        let finally = resumed_locked.state.observe(K::SessionUnlock);
        assert!(finally.effective_recovery);
        // Disconnect then reconnect: real transition, effective.
        let disc = start.observe(K::SessionDisconnect);
        assert!(!disc.effective_recovery);
        assert!(disc.state.blocked());
        assert!(disc.state.observe(K::SessionConnect).effective_recovery);
        // Desktop switch (input desktop change: secure/UAC/lock):
        // recovers only in a fully interactive state; while blocked
        // it is a plain echo. Never conflated with a shell workspace
        // (virtual desktop) switch, which carries no landmark here.
        assert!(start.observe(K::DesktopSwitch).effective_recovery);
        assert!(!locked.state.observe(K::DesktopSwitch).effective_recovery);
        assert!(!suspended.state.observe(K::DesktopSwitch).effective_recovery);
        assert!(!disc.state.observe(K::DesktopSwitch).effective_recovery);
    }

    #[test]
    fn authentic_default_warns_only_g_and_f11() {
        let conflicts = unresolved_conflicts(&authentic(), true, false);
        let ids: Vec<&str> = conflicts.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec!["toggle-float", "toggle-fullscreen"]);
        assert!(
            conflicts
                .iter()
                .all(|c| is_incomplete_containment(c.note) && !c.chord.is_empty())
        );
    }

    #[test]
    fn compatible_preset_clears_every_warning() {
        let mut settings = authentic();
        apply_preset(&mut settings, crate::settings::Preset::Compatible);
        assert!(validate_settings(&settings).is_ok());
        assert!(unresolved_conflicts(&settings, true, false).is_empty());
        assert!(unresolved_conflicts(&settings, true, true).is_empty());
    }

    #[test]
    fn rebound_g_away_clears_the_float_warning() {
        let mut settings = authentic();
        settings.bindings.insert(
            "toggle-float".to_owned(),
            BindingSetting {
                state: BindingState::Rebind,
                chord: Some("Win+Q".to_owned()),
            },
        );
        assert!(validate_settings(&settings).is_ok());
        let ids: Vec<&str> = unresolved_conflicts(&settings, true, false)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["toggle-fullscreen"]);
    }

    #[test]
    fn disabled_g_clears_the_float_warning() {
        let mut settings = authentic();
        settings.bindings.insert(
            "toggle-float".to_owned(),
            BindingSetting {
                state: BindingState::Disabled,
                chord: None,
            },
        );
        assert!(validate_settings(&settings).is_ok());
        let ids: Vec<&str> = unresolved_conflicts(&settings, true, false)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["toggle-fullscreen"]);
    }

    #[test]
    fn takeover_contained_chords_and_win_l_gate_stay_silent() {
        // Other kept chords stay silent (physical containment remains
        // unproven; the tray warns only known unresolved conflicts) and the
        // gated Win+L pass-through never warns.
        let conflicts = unresolved_conflicts(&authentic(), true, false);
        let ids: Vec<&str> = conflicts.iter().map(|c| c.id).collect();
        assert!(!ids.contains(&"focus-left"));
        assert!(!ids.contains(&"focus-right"));
        assert!(!ids.contains(&"move-left"));
        assert!(!ids.contains(&"toggle-sticky"));
        assert!(!ids.contains(&"workspace-select-1"));
    }

    #[test]
    fn takeover_off_passes_everything_through_silently() {
        // Takeover off is a global pass-through by user choice: even the
        // known-incomplete Xbox chords and an allowed Win+L are no longer
        // intercepted, so the tray must not warn.
        assert!(unresolved_conflicts(&authentic(), false, false).is_empty());
        assert!(unresolved_conflicts(&authentic(), false, true).is_empty());
        let mut compatible_base = authentic();
        apply_preset(&mut compatible_base, crate::settings::Preset::Compatible);
        assert!(unresolved_conflicts(&compatible_base, true, false).is_empty());
    }

    #[test]
    fn allowed_win_l_warns_at_actual_lock_chord() {
        let conflicts = unresolved_conflicts(&authentic(), true, true);
        let ids: Vec<&str> = conflicts.iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            vec!["focus-right", "toggle-float", "toggle-fullscreen"]
        );
        let lock = conflicts
            .iter()
            .find(|c| c.id == "focus-right")
            .expect("lock warns");
        assert_eq!(lock.chord, "Win+L");
        assert!(lock.note.contains("cannot reliably intercept"));
    }

    #[test]
    fn win_l_gate_rebound_and_disabled_stay_silent() {
        let mut rebound = authentic();
        rebound.bindings.insert(
            "focus-right".to_owned(),
            BindingSetting {
                state: BindingState::Rebind,
                chord: Some("Win+Q".to_owned()),
            },
        );
        assert!(validate_settings(&rebound).is_ok());
        let ids: Vec<&str> = unresolved_conflicts(&rebound, true, true)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["toggle-float", "toggle-fullscreen"]);
        let mut disabled = authentic();
        disabled.bindings.insert(
            "focus-right".to_owned(),
            BindingSetting {
                state: BindingState::Disabled,
                chord: None,
            },
        );
        assert!(validate_settings(&disabled).is_ok());
        let ids: Vec<&str> = unresolved_conflicts(&disabled, true, true)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, vec!["toggle-float", "toggle-fullscreen"]);
    }

    #[test]
    fn win_l_gate_uses_runtime_parameter_not_file() {
        let mut file_opt_in = authentic();
        file_opt_in.core.keyboard.allow_win_l = true;
        assert!(validate_settings(&file_opt_in).is_ok());
        let gated_ids: Vec<&str> = unresolved_conflicts(&file_opt_in, true, false)
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(gated_ids, vec!["toggle-float", "toggle-fullscreen"]);
        let allowed_ids: Vec<&str> = unresolved_conflicts(&authentic(), true, true)
            .iter()
            .map(|c| c.id)
            .collect();
        assert!(allowed_ids.contains(&"focus-right"));
    }

    #[test]
    fn taskbar_recovery_prefers_modify_then_readd() {
        // Icon survived: modify succeeds, no add attempted.
        assert_eq!(taskbar_recovery(true, false), TaskbarRecovery::Revalidated);
        // Icon gone: tolerant re-add decides between re-added and pending.
        assert_eq!(taskbar_recovery(false, true), TaskbarRecovery::ReAdded);
        assert_eq!(taskbar_recovery(false, false), TaskbarRecovery::Pending);
    }

    #[test]
    fn menu_conflict_row_present_only_with_conflicts() {
        let tiled = WorkspaceMenu::new(Some(true), true);
        let with = menu_items(
            !unresolved_conflicts(&authentic(), true, false).is_empty(),
            "Status: Enabled (saved:1)",
            tiled,
            &[],
            true,
        );
        // The conflict row is first, platform-named, and enabled (its
        // target, Settings, is available).
        assert_eq!(
            with.first(),
            Some(&MenuItem::Command {
                id: MENU_ID_CONFLICT,
                label: CONFLICT_LABEL.to_owned(),
                enabled: true,
                checked: false,
                workspace_index: None,
            })
        );
        let without = menu_items(false, "Status: Enabled (saved:1)", tiled, &[], true);
        // No conflict row at all without conflicts; the shared order is
        // status, current, the default submenu, Settings, Quit.
        assert!(!without.iter().any(|item| matches!(
            item,
            MenuItem::Command { id, .. } if *id == MENU_ID_CONFLICT
        )));
        let mut ids = Vec::new();
        let mut labels = Vec::new();
        for item in &without {
            match item {
                MenuItem::Command { id, label, .. } => {
                    ids.push(*id);
                    labels.push(label.clone());
                }
                MenuItem::Submenu { label, .. } => {
                    ids.push(MENU_ID_DEFAULT);
                    labels.push(label.clone());
                }
                _ => {}
            }
        }
        assert_eq!(
            ids,
            vec![
                MENU_ID_STATUS,
                MENU_ID_WORKSPACE_TOGGLE,
                MENU_ID_DEFAULT,
                MENU_ID_SETTINGS,
                MENU_ID_STOP
            ]
        );
        // Exact shared labels: core mints the toggle and Quit rows.
        assert_eq!(labels[1], "Tile current workspace");
        assert_eq!(labels[2], "New workspaces: Tiled");
        assert_eq!(labels[3], "Settings...");
        assert_eq!(labels[4], "Quit");
        // The submenu children carry the two default choices, exactly
        // one checked, with the plain choice labels.
        let submenu = without.iter().find_map(|item| match item {
            MenuItem::Submenu { children, .. } => Some(children),
            _ => None,
        });
        let children = submenu.expect("default submenu present");
        assert_eq!(
            children,
            &vec![
                MenuItem::Command {
                    id: MENU_ID_DEFAULT_TILED,
                    label: "Tiled".to_owned(),
                    enabled: true,
                    checked: true,
                    workspace_index: None,
                },
                MenuItem::Command {
                    id: MENU_ID_DEFAULT_FLOATING,
                    label: "Floating".to_owned(),
                    enabled: true,
                    checked: false,
                    workspace_index: None,
                },
            ]
        );
        // Status row is present but disabled.
        let status_enabled = without.iter().find_map(|item| match item {
            MenuItem::Command { id, enabled, .. } if *id == MENU_ID_STATUS => Some(*enabled),
            _ => None,
        });
        assert_eq!(status_enabled, Some(false));
    }

    #[test]
    fn menu_radio_ranges_follow_display_order_not_input_order() {
        use tiler_core::app_menu::{AppMenuOutput, AppMenuWorkspace, AppMenuWorkspaceTarget};
        let workspace = |target: AppMenuWorkspaceTarget, active: bool| AppMenuWorkspace {
            target,
            occupancy_unknown: false,
            spare: false,
            active,
            selectable: true,
        };
        // Input order is the reverse of display order: the group at
        // origin x=1920 is listed first but renders second. The empty
        // first group never renders and consumes no flat id.
        let outputs = vec![
            AppMenuOutput {
                key: "mon-right".to_owned(),
                origin: Some((1920, 0)),
                primary: false,
                workspaces: vec![
                    workspace(AppMenuWorkspaceTarget::Numbered(1), false),
                    workspace(AppMenuWorkspaceTarget::Numbered(2), true),
                ],
            },
            AppMenuOutput {
                key: "mon-empty".to_owned(),
                origin: Some((960, 0)),
                primary: false,
                workspaces: Vec::new(),
            },
            AppMenuOutput {
                key: "mon-left".to_owned(),
                origin: Some((0, 0)),
                primary: true,
                workspaces: vec![
                    workspace(AppMenuWorkspaceTarget::Numbered(1), true),
                    workspace(AppMenuWorkspaceTarget::Numbered(2), false),
                    workspace(AppMenuWorkspaceTarget::Append, false),
                ],
            },
        ];
        let items = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(true), true),
            &outputs,
            true,
        );
        let first = crate::tray_pager::MENU_ID_WORKSPACE_FIRST;
        assert_eq!(
            workspace_radio_ranges(&items).collect::<Vec<_>>(),
            vec![(first, first + 2, first), (first + 3, first + 4, first + 4)],
            "radio ranges cover each display group's flat ids with its active row"
        );
    }

    #[test]
    fn menu_settings_unavailable_disables_conflict_and_settings() {
        // Shared rule: the conflict row links to Settings, so without
        // Settings both rows disable; the workspace rows are unaffected.
        let items = menu_items(
            true,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(false), false),
            &[],
            false,
        );
        let row = |id: u32| {
            items.iter().find_map(|item| match item {
                MenuItem::Command {
                    id: found,
                    enabled,
                    checked,
                    ..
                } if *found == id => Some((*enabled, *checked)),
                _ => None,
            })
        };
        assert_eq!(row(MENU_ID_CONFLICT), Some((false, false)));
        assert_eq!(row(MENU_ID_SETTINGS), Some((false, false)));
        assert_eq!(row(MENU_ID_WORKSPACE_TOGGLE), Some((true, false)));
        assert_eq!(row(MENU_ID_STOP), Some((true, false)));
        // The default choice now lives in the submenu: Floating is
        // checked there, unaffected by Settings availability.
        assert_eq!(row(MENU_ID_DEFAULT_FLOATING), None);
        let submenu = items.iter().find_map(|item| match item {
            MenuItem::Submenu {
                label,
                enabled,
                children,
            } => Some((label.clone(), *enabled, children.clone())),
            _ => None,
        });
        let (label, enabled, children) = submenu.expect("default submenu present");
        assert_eq!(label, "New workspaces: Floating");
        assert!(enabled);
        assert_eq!(
            children,
            vec![
                MenuItem::Command {
                    id: MENU_ID_DEFAULT_TILED,
                    label: "Tiled".to_owned(),
                    enabled: true,
                    checked: false,
                    workspace_index: None,
                },
                MenuItem::Command {
                    id: MENU_ID_DEFAULT_FLOATING,
                    label: "Floating".to_owned(),
                    enabled: true,
                    checked: true,
                    workspace_index: None,
                },
            ]
        );
    }

    #[test]
    fn menu_workspace_toggle_reflects_current_scope_truthfully() {
        let entry = |items: &Vec<MenuItem>, id: u32| {
            items.iter().find_map(|item| match item {
                MenuItem::Command {
                    id: found,
                    enabled,
                    checked,
                    ..
                } if *found == id => Some((*enabled, *checked)),
                _ => None,
            })
        };
        // The default choice lives in the submenu children.
        let default_child = |items: &Vec<MenuItem>, id: u32| {
            items.iter().find_map(|item| match item {
                MenuItem::Submenu { children, .. } => {
                    children.iter().find_map(|child| match child {
                        MenuItem::Command {
                            id: found,
                            enabled,
                            checked,
                            ..
                        } if *found == id => Some((*enabled, *checked)),
                        _ => None,
                    })
                }
                _ => None,
            })
        };
        let default_label = |items: &Vec<MenuItem>| {
            items.iter().find_map(|item| match item {
                MenuItem::Submenu { label, .. } => Some(label.clone()),
                _ => None,
            })
        };
        // Tiled scope: checkbox enabled and checked; Tiled default checked.
        let tiled = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(true), true),
            &[],
            true,
        );
        assert_eq!(entry(&tiled, MENU_ID_WORKSPACE_TOGGLE), Some((true, true)));
        assert_eq!(
            default_label(&tiled).as_deref(),
            Some("New workspaces: Tiled")
        );
        assert_eq!(
            default_child(&tiled, MENU_ID_DEFAULT_TILED),
            Some((true, true))
        );
        assert_eq!(
            default_child(&tiled, MENU_ID_DEFAULT_FLOATING),
            Some((true, false))
        );
        // Floating scope with a floating default: checkbox enabled,
        // unchecked; Floating default checked.
        let floating = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(false), false),
            &[],
            true,
        );
        assert_eq!(
            entry(&floating, MENU_ID_WORKSPACE_TOGGLE),
            Some((true, false))
        );
        assert_eq!(
            default_label(&floating).as_deref(),
            Some("New workspaces: Floating")
        );
        assert_eq!(
            default_child(&floating, MENU_ID_DEFAULT_TILED),
            Some((true, false))
        );
        assert_eq!(
            default_child(&floating, MENU_ID_DEFAULT_FLOATING),
            Some((true, true))
        );
        // Missing scope (unknown current state) disables only the
        // checkbox; the default choices stay usable and exactly one
        // stays checked.
        let missing = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(None, true),
            &[],
            true,
        );
        assert_eq!(
            entry(&missing, MENU_ID_WORKSPACE_TOGGLE),
            Some((false, false))
        );
        assert_eq!(
            default_child(&missing, MENU_ID_DEFAULT_TILED),
            Some((true, true))
        );
        assert_eq!(
            default_child(&missing, MENU_ID_DEFAULT_FLOATING),
            Some((true, false))
        );
    }

    #[test]
    fn toggle_scope_refuses_stale_or_mismatched_without_fallback() {
        // The drained request applies only when it still names the live
        // active pair: a switched workspace or output refuses, and an
        // unreadable side never guesses a scope.
        assert!(verify_toggle_scope(
            Some(("mon-1", "ws-1")),
            Some(("mon-1", "ws-1"))
        ));
        assert!(!verify_toggle_scope(
            Some(("mon-1", "ws-1")),
            Some(("mon-1", "ws-2"))
        ));
        assert!(!verify_toggle_scope(
            Some(("mon-1", "ws-1")),
            Some(("mon-2", "ws-1"))
        ));
        assert!(!verify_toggle_scope(None, Some(("mon-1", "ws-1"))));
        assert!(!verify_toggle_scope(Some(("mon-1", "ws-1")), None));
        assert!(!verify_toggle_scope(None, None));
    }

    #[test]
    fn session_query_votes_allow_and_end_decodes_wparam() {
        // WM_QUERYENDSESSION is only a vote: TRUE immediately, for any
        // wParam/lParam, and never a destructive action by itself.
        for wparam in [0usize, 1, usize::MAX] {
            let action = session_message_action(QUERY_END_SESSION_MESSAGE, wparam);
            assert_eq!(action, SessionMessageAction::VoteAllowEnd);
            assert_eq!(session_message_reply(action), Some(1));
        }
        // WM_ENDSESSION: wParam true confirms the end; wParam false is a
        // canceled session and must NOT be read as a stop (inverting this
        // kills or strands the owner exactly on the paths that matter).
        let confirmed = session_message_action(END_SESSION_MESSAGE, 1);
        assert_eq!(confirmed, SessionMessageAction::ConfirmEnd);
        assert_eq!(session_message_reply(confirmed), Some(0));
        let canceled = session_message_action(END_SESSION_MESSAGE, 0);
        assert_eq!(canceled, SessionMessageAction::EndCanceled);
        assert_eq!(session_message_reply(canceled), Some(0));
        // Any other message falls through to the default procedure.
        let other = session_message_action(0x0002, 1); // WM_DESTROY
        assert_eq!(other, SessionMessageAction::Other);
        assert_eq!(session_message_reply(other), None);
    }

    #[test]
    fn quit_and_console_decoding_names_only_terminal_signals() {
        assert!(message_requests_quit_stop(QUIT_MESSAGE));
        assert!(!message_requests_quit_stop(QUERY_END_SESSION_MESSAGE));
        assert!(!message_requests_quit_stop(END_SESSION_MESSAGE));
        assert!(!message_requests_quit_stop(0));
        for ctrl in [
            CTRL_C_EVENT_ID,
            CTRL_BREAK_EVENT_ID,
            CTRL_CLOSE_EVENT_ID,
            CTRL_LOGOFF_EVENT_ID,
            CTRL_SHUTDOWN_EVENT_ID,
        ] {
            assert!(console_control_requests_stop(ctrl), "{ctrl}");
        }
        // Reserved/unknown control types (3/4, the gaps, huge) never stop.
        for ctrl in [3u32, 4, 7, u32::MAX] {
            assert!(!console_control_requests_stop(ctrl), "{ctrl}");
        }
        assert_eq!(TerminalStopReason::SessionEnd.token(), "session-end");
        assert_eq!(
            TerminalStopReason::ConsoleControl.token(),
            "console-control"
        );
        assert_eq!(TerminalStopReason::Quit.token(), "quit");
    }

    #[test]
    fn apply_write_gate_blocks_on_pending_or_terminal() {
        assert!(!apply_write_blocked(false, false));
        assert!(apply_write_blocked(true, false));
        assert!(apply_write_blocked(false, true));
        assert!(apply_write_blocked(true, true));
    }

    #[test]
    fn menu_cancel_needs_stop_and_open_menu() {
        assert!(menu_cancel_due(true, true));
        assert!(!menu_cancel_due(true, false));
        assert!(!menu_cancel_due(false, true));
        assert!(!menu_cancel_due(false, false));
    }

    #[test]
    fn menu_pick_routes_without_stop() {
        use MenuPickOutcome as O;
        assert_eq!(
            resolve_menu_pick(MENU_ID_CONFLICT, false, true),
            O::SpawnSettings
        );
        assert_eq!(
            resolve_menu_pick(MENU_ID_SETTINGS, false, true),
            O::SpawnSettings
        );
        assert_eq!(resolve_menu_pick(MENU_ID_STOP, false, true), O::RequestStop);
        assert_eq!(resolve_menu_pick(MENU_ID_STATUS, false, true), O::Noop);
        assert_eq!(
            resolve_menu_pick(MENU_ID_WORKSPACE_TOGGLE, false, true),
            O::ToggleWorkspace
        );
        assert_eq!(
            resolve_menu_pick(MENU_ID_WORKSPACE_TOGGLE, false, false),
            O::Noop
        );
        assert_eq!(
            resolve_menu_pick(MENU_ID_DEFAULT_TILED, false, true),
            O::PersistDefault {
                default_tiled: true
            }
        );
        assert_eq!(
            resolve_menu_pick(MENU_ID_DEFAULT_FLOATING, false, true),
            O::PersistDefault {
                default_tiled: false
            }
        );
        // Dismissal (tracking cancel returns 0) and unknown ids noop.
        assert_eq!(resolve_menu_pick(0, false, true), O::Noop);
        assert_eq!(resolve_menu_pick(9999, false, true), O::Noop);
    }

    #[test]
    fn menu_pick_stop_wins_over_every_racing_pick() {
        use MenuPickOutcome as O;
        // A stop observed while open discards every racing pick except Stop
        // itself: no settings spawn, no workspace flip, no default persist.
        for picked in [
            MENU_ID_CONFLICT,
            MENU_ID_SETTINGS,
            MENU_ID_STATUS,
            MENU_ID_WORKSPACE_TOGGLE,
            MENU_ID_DEFAULT_TILED,
            MENU_ID_DEFAULT_FLOATING,
            0,
            9999,
        ] {
            assert_eq!(
                resolve_menu_pick(picked, true, true),
                O::Noop,
                "pick {picked} must discard under stop"
            );
            assert_eq!(
                resolve_menu_pick(picked, true, false),
                O::Noop,
                "pick {picked} must discard under stop"
            );
        }
        assert_eq!(resolve_menu_pick(MENU_ID_STOP, true, true), O::RequestStop);
        assert_eq!(resolve_menu_pick(MENU_ID_STOP, true, false), O::RequestStop);
    }

    #[test]
    fn menu_track_enter_refuses_while_tracking() {
        assert!(menu_track_enter(false));
        assert!(!menu_track_enter(true));
    }

    #[test]
    fn menu_track_proceed_fails_closed_without_timer() {
        assert!(menu_track_proceed(false, false));
        assert!(menu_track_proceed(false, true));
        assert!(menu_track_proceed(true, true));
        assert!(!menu_track_proceed(true, false));
    }

    #[test]
    fn first_run_choices_validate_and_match_presets() {
        for choice in [FirstRunChoice::Authentic, FirstRunChoice::Compatible] {
            let settings = settings_for_choice(choice);
            assert!(validate_settings(&settings).is_ok(), "{choice:?}");
        }
        assert_eq!(
            settings_for_choice(FirstRunChoice::Authentic),
            Settings::default()
        );
        let compatible = settings_for_choice(FirstRunChoice::Compatible);
        assert_eq!(
            compatible.bindings.len(),
            compatible_disabled_ids().len() + crate::settings::compatible_rebinds().len()
        );
        for id in compatible_disabled_ids() {
            assert_eq!(
                compatible.bindings.get(id).map(|b| &b.state),
                Some(&BindingState::Disabled),
                "{id}"
            );
        }
        for (id, chord) in crate::settings::compatible_rebinds() {
            assert_eq!(
                compatible.bindings.get(id).map(|b| &b.state),
                Some(&BindingState::Rebind),
                "{id}"
            );
            assert_eq!(
                compatible.bindings.get(id).and_then(|b| b.chord.as_deref()),
                Some(chord),
                "{id}"
            );
        }
        assert!(!compatible.bindings.contains_key("move-left"));
        assert!(!compatible.bindings.contains_key("toggle-sticky"));
        // Item 1 history: Compatible disables only the two recorded
        // virtual-desktop arrows; the toggle and the other six steps stay
        // kept with the honest ownership-unknown note (no warning: unknown
        // containment adds none).
        assert!(!compatible.bindings.contains_key("workspace-previous"));
        assert!(!compatible.bindings.contains_key("workspace-prev-h"));
        assert!(unresolved_conflicts(&compatible, true, false).is_empty());
    }

    #[test]
    fn first_run_discloses_xbox_chords() {
        assert!(first_run_body().contains("Win+G"));
        assert!(first_run_body().contains("Win+F11"));
        assert!(first_run_body().contains("Win+Ctrl+G"));
        assert!(first_run_body().contains("Win+Ctrl+F11"));
        assert!(first_run_body().contains("Choose Authentic or Compatible"));
    }

    #[test]
    fn first_run_prompt_gate_skips_on_file_or_stop() {
        assert!(first_run_should_prompt(true, false));
        assert!(!first_run_should_prompt(false, false));
        assert!(!first_run_should_prompt(false, true));
        assert!(!first_run_should_prompt(true, true));
    }

    #[test]
    fn first_run_post_decision_routes_stop_choice_and_file() {
        use FirstRunPostDecision as D;
        // Ordinary paths: publish either choice when the file is still
        // absent and no stop arrived; dismissal publishes nothing.
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Authentic), true, false),
            D::Publish(FirstRunChoice::Authentic)
        );
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Compatible), true, false),
            D::Publish(FirstRunChoice::Compatible)
        );
        assert_eq!(
            first_run_post_decision(None, true, false),
            D::DismissedUnsaved
        );
        // A file appearing mid-prompt discards either choice (no overwrite).
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Authentic), false, false),
            D::DiscardPresent
        );
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Compatible), false, false),
            D::DiscardPresent
        );
        // Stop while pending wins over any pending choice: no publication
        // even when the user picked a preset and the file is still absent.
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Authentic), true, true),
            D::CancelledStopped
        );
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Compatible), true, true),
            D::CancelledStopped
        );
        assert_eq!(
            first_run_post_decision(None, true, true),
            D::CancelledStopped
        );
        assert_eq!(
            first_run_post_decision(Some(FirstRunChoice::Authentic), false, true),
            D::CancelledStopped
        );
    }

    fn pixel(pixels: &[u8], size: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * size + x) * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    fn count_color(pixels: &[u8], color: [u8; 4]) -> usize {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| **px == color)
            .count()
    }

    fn render_sized(size: usize, warning: bool, ordinal: Option<u32>) -> Vec<u8> {
        let mut out = vec![0u8; size * size * 4];
        assert!(render_tray_icon(size, warning, ordinal, &mut out));
        out
    }

    #[test]
    fn embedded_rasters_sizes_and_plain_plate() {
        for (dpi, want) in [
            (0, 16),
            (96, 16),
            (107, 16),
            (108, 20),
            (120, 20),
            (131, 20),
            (132, 24),
            (144, 24),
            (167, 24),
            (168, 32),
            (192, 32),
        ] {
            assert_eq!(tray_icon_size_for_dpi(dpi), want, "dpi {dpi}");
        }
        assert!(!render_tray_icon(18, false, None, &mut [0u8; 64]));
        for size in TRAY_ICON_SIZES {
            let base = base_bgra(size).expect("generated size has an embedded base");
            assert_eq!(base.len(), size * size * 4);
            for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                assert_eq!(
                    pixel(base, size, x, y),
                    [0, 0, 0, 0],
                    "{size} corner {x},{y}"
                );
            }
            assert!(base.as_chunks::<4>().0.iter().any(|px| px[3] == 0xFF));
            let plain = render_sized(size, false, None);
            assert_eq!(pixel(&plain, size, 0, 0), [0, 0, 0, 0], "{size} corner");
            assert!(count_color(&plain, PLATE_FILL) > 0, "{size} plate fill");
            assert!(count_color(&plain, PLATE_EDGE) > 0, "{size} plate rim");
            assert!(
                count_color(&plain, [0xFF, 0xD2, 0x00, 0xFF]) > 0,
                "{size} cyan pane"
            );
            assert!(
                count_color(&plain, [0x8B, 0x74, 0x64, 0xFF]) > 0,
                "{size} slate panes"
            );
            assert_eq!(count_color(&plain, WARN), 0, "{size} no badge");
            assert_eq!(count_color(&plain, DIGIT_INK), 0, "{size} no digits");
        }
    }

    fn output_group(key: &str, rows: &[(&str, bool, bool)]) -> tiler_core::app_menu::AppMenuOutput {
        use tiler_core::app_menu::{AppMenuWorkspace, AppMenuWorkspaceTarget};
        tiler_core::app_menu::AppMenuOutput {
            key: key.to_owned(),
            origin: None,
            primary: false,
            workspaces: rows
                .iter()
                .enumerate()
                .map(|(index, (_id, active, selectable))| AppMenuWorkspace {
                    target: AppMenuWorkspaceTarget::Numbered(index as u32 + 1),
                    occupancy_unknown: false,
                    spare: false,
                    active: *active,
                    selectable: *selectable,
                })
                .collect(),
        }
    }

    fn routing_ids(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|group| group.iter().map(|id| (*id).to_owned()).collect())
            .collect()
    }

    #[test]
    fn grouped_outputs_render_headings_and_flat_rows() {
        // Two groups: an active+selectable and an inactive+unselectable
        // row on the first, an inactive+selectable and an
        // active+unselectable row on the second.
        let groups = vec![
            output_group(
                "mon-a",
                &[
                    ("ws-a", true, true),
                    ("ws-b", false, true),
                    ("ws-c", false, false),
                ],
            ),
            output_group("mon-b", &[("ws-d", false, true), ("ws-e", true, false)]),
        ];
        let ids = routing_ids(&[&["ws-a", "ws-b", "ws-c"], &["ws-d", "ws-e"]]);
        let items = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(true), true),
            &groups,
            true,
        );
        let first = crate::tray_pager::MENU_ID_WORKSPACE_FIRST;
        // Command order: status, toggle, defaults, flat workspace rows
        // across both groups, Settings, Quit (no conflict here).
        let mut order = Vec::new();
        let mut headings = Vec::new();
        let mut workspace_labels = Vec::new();
        let mut workspace_indices = Vec::new();
        let mut checked_ids = Vec::new();
        let mut disabled_ids = Vec::new();
        let mut separators = 0usize;
        for item in &items {
            match item {
                MenuItem::Heading { label } => headings.push(label.clone()),
                MenuItem::Submenu { .. } => order.push(MENU_ID_DEFAULT),
                MenuItem::Command {
                    id,
                    label,
                    enabled,
                    checked,
                    workspace_index,
                } => {
                    order.push(*id);
                    if *id >= first {
                        workspace_labels.push(label.clone());
                        workspace_indices.push(*workspace_index);
                        if *checked {
                            checked_ids.push(*id);
                        }
                        if !*enabled {
                            disabled_ids.push(*id);
                        }
                    }
                }
                MenuItem::Separator => separators += 1,
            }
        }
        assert_eq!(
            order,
            vec![
                MENU_ID_STATUS,
                MENU_ID_WORKSPACE_TOGGLE,
                MENU_ID_DEFAULT,
                first,
                first + 1,
                first + 2,
                first + 3,
                first + 4,
                MENU_ID_SETTINGS,
                MENU_ID_STOP,
            ]
        );
        // Core mints `Display N` headings (two groups shown), in key
        // order for unknown origins.
        assert_eq!(headings, vec!["Display 1", "Display 2"]);
        // Separators: current row, first row of each shown group,
        // Settings row.
        assert_eq!(separators, 4);
        // Labels restart per group; exactly each group's active row is
        // checked, and the unselectable rows are disabled (the second
        // group's active row is both checked and disabled).
        assert_eq!(
            workspace_labels,
            vec![
                "Workspace 1",
                "Workspace 2",
                "Workspace 3",
                "Workspace 1",
                "Workspace 2"
            ]
        );
        assert_eq!(checked_ids, vec![first, first + 4]);
        assert_eq!(disabled_ids, vec![first + 2, first + 4]);
        // Rendered workspace rows carry their original-input indices.
        assert_eq!(
            workspace_indices,
            vec![
                Some((0, 0)),
                Some((0, 1)),
                Some((0, 2)),
                Some((1, 0)),
                Some((1, 1)),
            ]
        );
        // The indices map back to exact (output, workspace) identities
        // for scoped-select routing; out-of-range indices refuse.
        assert_eq!(workspace_row_count(&groups), 5);
        for (index, expected) in [
            ((0, 0), ("mon-a", "ws-a")),
            ((0, 1), ("mon-a", "ws-b")),
            ((0, 2), ("mon-a", "ws-c")),
            ((1, 0), ("mon-b", "ws-d")),
            ((1, 1), ("mon-b", "ws-e")),
        ] {
            assert_eq!(workspace_identity_at(&groups, &ids, index), Some(expected));
        }
        assert_eq!(workspace_identity_at(&groups, &ids, (1, 2)), None);
        assert_eq!(workspace_identity_at(&groups, &ids, (2, 0)), None);
        // Display order does not move the route: with the input groups
        // reversed, core shows mon-a first (unknown origins order by
        // key) but the rows still carry their original indices, and
        // the first rendered row resolves to mon-a's first workspace.
        let reversed = vec![groups[1].clone(), groups[0].clone()];
        let reversed_ids = routing_ids(&[&["ws-d", "ws-e"], &["ws-a", "ws-b", "ws-c"]]);
        let reversed_items = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(true), true),
            &reversed,
            true,
        );
        let reversed_indices: Vec<Option<(usize, usize)>> = reversed_items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Command {
                    id,
                    workspace_index,
                    ..
                } if *id >= first => Some(*workspace_index),
                _ => None,
            })
            .collect();
        assert_eq!(
            reversed_indices,
            vec![
                Some((1, 0)),
                Some((1, 1)),
                Some((1, 2)),
                Some((0, 0)),
                Some((0, 1)),
            ]
        );
        assert_eq!(
            workspace_identity_at(&reversed, &reversed_ids, reversed_indices[0].unwrap()),
            Some(("mon-a", "ws-a"))
        );
        // One shown group renders headingless; an empty group is not
        // shown and its input index still routes correctly.
        let single = vec![
            output_group("mon-z", &[]),
            output_group("mon-a", &[("ws-a", true, true)]),
        ];
        let single_items = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(Some(true), true),
            &single,
            true,
        );
        assert!(
            !single_items
                .iter()
                .any(|item| matches!(item, MenuItem::Heading { .. }))
        );
        let single_index = single_items.iter().find_map(|item| match item {
            MenuItem::Command {
                id,
                workspace_index,
                ..
            } if *id >= first => *workspace_index,
            _ => None,
        });
        assert_eq!(single_index, Some((1, 0)));
        // No groups: no headings and no workspace rows at all.
        let bare = menu_items(
            false,
            "Status: Enabled (saved:1)",
            WorkspaceMenu::new(None, true),
            &[],
            true,
        );
        assert!(
            !bare
                .iter()
                .any(|item| matches!(item, MenuItem::Heading { .. }))
        );
        assert!(!bare.iter().any(|item| matches!(
            item,
            MenuItem::Command { id, .. } if *id >= first
        )));
    }

    #[test]
    fn pager_pick_resolves_by_row_with_stop_precedence() {
        use MenuPickOutcome as O;
        assert_eq!(
            resolve_menu_pick_with_pager(
                crate::tray_pager::MENU_ID_WORKSPACE_FIRST + 1,
                false,
                true,
                Some((0, 1))
            ),
            O::SelectWorkspace {
                workspace_index: (0, 1)
            }
        );
        // Out-of-range pager ids (no rendered row carries that id) and
        // legacy ids behave as before.
        assert_eq!(
            resolve_menu_pick_with_pager(
                crate::tray_pager::MENU_ID_WORKSPACE_FIRST + 3,
                false,
                true,
                None
            ),
            O::Noop
        );
        assert_eq!(
            resolve_menu_pick_with_pager(MENU_ID_SETTINGS, false, true, None),
            O::SpawnSettings
        );
        // A racing stop discards pager picks; Stop itself still stops.
        assert_eq!(
            resolve_menu_pick_with_pager(
                crate::tray_pager::MENU_ID_WORKSPACE_FIRST,
                true,
                true,
                Some((0, 0))
            ),
            O::Noop
        );
        assert_eq!(
            resolve_menu_pick_with_pager(MENU_ID_STOP, true, true, None),
            O::RequestStop
        );
    }

    #[test]
    fn overlays_visible_stable_and_saturating() {
        for size in TRAY_ICON_SIZES {
            let plain = render_sized(size, false, None);
            let warned = render_sized(size, true, None);
            assert!(count_color(&warned, WARN) > 0, "{size} badge");
            assert!(count_color(&warned, WARN_INK) > 0, "{size} exclamation");
            let one = render_sized(size, false, Some(1));
            let two = render_sized(size, false, Some(12));
            assert!(count_color(&one, DIGIT_INK) > 0, "{size} one");
            assert!(count_color(&two, DIGIT_INK) > 0, "{size} two");
            assert_ne!(one, plain, "{size}");
            assert_ne!(two, one, "{size}");
            let both = render_sized(size, true, Some(12));
            assert!(count_color(&both, WARN) > 0, "{size} both badge");
            assert!(count_color(&both, WARN_INK) > 0, "{size} both exclamation");
            assert!(count_color(&both, DIGIT_INK) > 0, "{size} both digits");
            assert_ne!(both, warned, "{size}");
            assert_ne!(both, two, "{size}");
            // Stable chip: identical chip pixels with and without the
            // warning badge (toggling never rescales the digits).
            let layout = ordinal_layout(size, 12);
            for y in layout.rect.y..layout.rect.y + layout.rect.h {
                for x in layout.rect.x..layout.rect.x + layout.rect.w {
                    assert_eq!(
                        pixel(&two, size, x, y),
                        pixel(&both, size, x, y),
                        "{size} chip stable at {x},{y}"
                    );
                }
            }
        }
        // Oversized ordinals saturate visibly instead of clipping.
        let capped = render_sized(16, true, Some(1234));
        assert!(count_color(&capped, DIGIT_INK) > 0);
        assert_ne!(capped, render_sized(16, true, Some(123)));
        assert_ne!(capped, render_sized(16, true, Some(12)));
        let layout = ordinal_layout(16, 1234);
        assert_eq!(layout.cells[..layout.len], [1, 2, PLUS_CELL]);
    }

    #[test]
    fn icon_state_adds_once_and_clears_on_remove() {
        let mut state = TrayIconState::new();
        assert!(state.needs_add());
        state.on_added();
        assert!(!state.needs_add());
        // Duplicate adds are refused by the gate, never reissued.
        state.on_added();
        assert!(!state.needs_add());
        // Graceful stop removes; a fresh owner starts clean.
        state.on_removed();
        assert!(state.needs_add());
    }
}
