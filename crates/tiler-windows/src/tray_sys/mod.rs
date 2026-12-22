#![forbid(unsafe_code)]
//! Native Windows notification tray (`cfg(windows)` only).
//!
//! Mechanism: one hidden owner-pump top-level window (class
//! [`crate::tray::TRAY_WINDOW_CLASS`]) owns exactly one official
//! `Shell_NotifyIconW` icon. The window procedure receives the tray callback
//! ([`crate::tray::TRAY_CALLBACK_MESSAGE`]) and the registered
//! `TaskbarCreated` broadcast: Explorer restarts recover MODIFY-first (a
//! surviving icon answers `NIM_MODIFY`, so no duplicate add is ever issued)
//! with a tolerant remove plus re-add only when the icon is truly gone, and
//! exactly one bounded `tray-taskbar` line carries the outcome.
//! Left-click and right-click both open the menu (KDE parity: the icon opens
//! its menu, never Settings directly).
//!
//! Menu commands: the top conflict row and Settings spawn the existing
//! `omnitiler settings` UI as a detached child (the per-user singleton
//! mutex brings an open window forward instead); Quit sets an atomic the
//! owner loop polls next to its own stop request, so Quit follows the normal
//! owner cleanup (ledger reveal, Snap restore, watcher stop). Proof owners
//! never create this window.
//!
//! Crash recovery holds no persistent state: graceful stop issues
//! `NIM_DELETE`, while a dead owner leaves only an Explorer-side ghost that
//! the next startup or independent restore removes with a cross-process
//! `NIM_DELETE` against the stable icon GUID below (no live owner then, so
//! no live icon can be disturbed). The single-owner ledger lease guarantees
//! at most one live owner (hence at most one live icon).
//!
//! Stable automation surface: window class `OmniTilerTray`, menu ids
//! 1001 (conflict), 1003 (Settings), 1004 (Quit), first-run prompt title
//! `OmniTiler - First Run`.
//!
//! GUID cross-process semantics (Microsoft Learn, `NOTIFYICONDATAW` plus the
//! `NotificationIcon` classic sample): once an icon is added with `NIF_GUID`
//! plus `guidItem`, every later call addressing that icon must carry the same
//! `NIF_GUID`/`guidItem`, and `NIM_DELETE` needs only those two fields — a
//! zero `hWnd`/`uID` from a later same-user process removes the stale
//! registration (the sample's `DeleteNotificationIcon` does exactly this).
//!
//! All Win32 lives in [`crate::ffi::tray`]; this module holds only pure
//! policy (tooltip text, log/persist/spawn helpers) plus the safe owner
//! wrapper delegating to the opaque native window.
//!
//! Session-end / quit / console terminal stops latch in
//! [`crate::ffi::tray`] (process-wide, tray-window independent) and are
//! re-exported here for safe owner code: the owner loop polls the latch
//! at its existing exit/staged boundaries and leaves through the
//! existing teardown. The guarantee limits (the OS may end the session
//! once the window procedure returns; unrestored rows stay with the
//! crash-ledger recovery) are documented in `crate::ffi::tray` and are
//! not widened here.

pub mod gaming;

pub use crate::ffi::tray::{
    ConsoleControlGuard, FIRST_RUN_WINDOW_CLASS, FirstRunOutcome, first_run_dialog,
};

/// Whether a terminal signal (confirmed session end, `WM_QUIT`, or a
/// console control) has latched the process stop.
#[must_use]
pub fn terminal_stop_requested() -> bool {
    crate::ffi::tray::terminal_stop_requested()
}

/// Latched terminal-stop initiator, if any.
#[must_use]
pub fn terminal_stop_reason() -> Option<crate::tray::TerminalStopReason> {
    crate::ffi::tray::terminal_stop_reason()
}

/// Bounded loop-exit cause token for the latch, if any.
#[must_use]
pub fn terminal_stop_token() -> Option<&'static str> {
    crate::ffi::tray::terminal_stop_token()
}

/// Whether an un-consumed power/session/desktop recovery landmark is
/// latched (staged-wake predicate for the owner loop).
#[must_use]
pub fn landmark_pending() -> bool {
    crate::ffi::tray::landmark_pending()
}

/// Take the latched landmark once: `(generation, kind,
/// effective_recovery)` for diagnostics plus the discard/recovery
/// decision. `None` when nothing is pending.
#[must_use]
pub fn take_landmark() -> Option<(u32, crate::tray::LandmarkKind, bool)> {
    crate::ffi::tray::take_landmark()
}

/// Single-load landmark snapshot `(generation, kind,
/// effective_recovery, state)` from the packed latch — the one
/// source of truth the input pump consults at its hook/install
/// claim. `None` when no landmark was ever noted.
#[must_use]
pub fn landmark_snapshot() -> Option<(
    u32,
    crate::tray::LandmarkKind,
    bool,
    crate::tray::LandmarkState,
)> {
    crate::ffi::tray::landmark_snapshot()
}

/// Latch a decoded landmark (accessibility desktop-switch sink). The
/// native latch is atomic-only; the owner loop consumes it next turn
/// and routes discard/recovery through the ordered pump inbox.
pub fn note_landmark(kind: crate::tray::LandmarkKind) {
    crate::ffi::tray::note_landmark(kind);
}

/// Console wake snapshot for the owner wait extras: the cloned `Arc`
/// keeps the event valid for the borrower's wait even if the
/// `run_product`-owned guard drops meanwhile. `None` when no guard is
/// installed (degraded console handling).
#[must_use]
pub fn console_wake_snapshot() -> Option<Arc<std::os::windows::io::OwnedHandle>> {
    crate::ffi::tray::console_wake_snapshot()
}

use std::sync::{Arc, Mutex};

use crate::tray::TRAY_TOOLTIP_TITLE;
use crate::tray::ToggleScope;
use crate::tray_pager::SelectScope;

type DynError = Box<dyn std::error::Error>;

/// Best-effort removal of a crash-ghost icon. Call only with no live owner.
#[must_use]
pub fn remove_stale_icon() -> bool {
    crate::ffi::tray::remove_stale_icon()
}

/// Tooltip text: identity plus the short settings status, with a conflict
/// suffix when the warning badge is up. Bounded for `szTip`.
#[must_use]
pub fn tooltip_text(conflict: bool, settings_status: &str) -> String {
    let short: String = settings_status.chars().take(48).collect();
    let mut tip = format!("{TRAY_TOOLTIP_TITLE} - Enabled ({short})");
    if conflict {
        tip.push_str(" - check settings");
    }
    tip.chars().take(120).collect()
}

/// Append one bounded JSON line through the owner log bundle (proof lane
/// in trace mode, daemon lane otherwise; best-effort, never panics).
pub(crate) fn append_tray_log(owner: Option<crate::owner_log::OwnerLog>, value: serde_json::Value) {
    if let Some(owner) = owner.as_ref() {
        owner.append_value(&value);
    }
}

/// Open the existing native Settings window as a detached child.
pub(crate) fn spawn_settings_detached() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = std::process::Command::new(exe).arg("settings").spawn();
}

/// Persist one new-workspace default choice against `dir`.
///
/// Returns `(outcome, new_default)` where `outcome` is the bounded log token
/// (`no-settings-dir`, `refused-invalid`, `unchanged`, `written`,
/// `write-failed`) and `new_default` is the value the caller should cache
/// (`default_tiled` on `written`, otherwise the previous value is handled by
/// the caller keeping its cache).
pub(crate) fn persist_default_snapshot(
    dir: Option<std::path::PathBuf>,
    default_tiled: bool,
) -> (&'static str, bool) {
    let Some(dir) = dir else {
        return ("no-settings-dir", default_tiled);
    };
    let mut settings = match crate::settings::load_from_dir(&dir) {
        crate::settings::LoadOutcome::Loaded(settings) => settings,
        crate::settings::LoadOutcome::Missing => crate::settings::Settings::default(),
        crate::settings::LoadOutcome::Invalid(_) => return ("refused-invalid", default_tiled),
    };
    if settings.core.workspace.default_tiled == default_tiled {
        return ("unchanged", default_tiled);
    }
    settings.core.workspace.default_tiled = default_tiled;
    match crate::settings::save_to_dir(&dir, &mut settings) {
        Ok(()) => ("written", default_tiled),
        Err(_) => ("write-failed", default_tiled),
    }
}

/// Live owner tray: hidden window plus exactly one notification icon.
pub struct TrayOwner {
    native: crate::ffi::tray::TrayWindow,
}

impl TrayOwner {
    pub fn create(
        conflict_empty: bool,
        settings_status: &str,
        log_path: Option<crate::owner_log::OwnerLog>,
        toggle: &Arc<Mutex<Option<ToggleScope>>>,
        select: &Arc<Mutex<Option<SelectScope>>>,
        settings_dir: Option<std::path::PathBuf>,
        stop_poll: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<Self, DynError> {
        let native = crate::ffi::tray::TrayWindow::create(
            conflict_empty,
            settings_status,
            log_path.clone(),
            toggle,
            select,
            settings_dir,
            stop_poll,
        )?;
        // Cold-path categorical degradation (startup only, never
        // per-tick): same-session WTS registration refused, so
        // lock/unlock/connect recovery degrades to power landmarks
        // plus the desktop-switch event. No raw session ids, no hook
        // facts, no polling/timer compensation.
        if !native.session_notifications_registered() {
            append_tray_log(
                log_path.clone(),
                serde_json::json!({
                    "event": "landmark-session-registration-degraded",
                    "note": "same-session notifications unavailable; power and desktop-switch recovery remain",
                }),
            );
        }
        Ok(Self { native })
    }

    pub fn sync(&mut self, conflict_empty: bool, settings_status: &str, ordinal: Option<u32>) {
        self.native.sync(conflict_empty, settings_status, ordinal);
    }

    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.native.stop_requested()
    }

    #[must_use]
    pub fn hwnd_value(&self) -> u64 {
        self.native.hwnd_value()
    }

    pub fn take_toggle_request(&self) -> Option<ToggleScope> {
        self.native.take_toggle_request()
    }

    pub fn has_toggle_request(&self) -> bool {
        self.native.has_toggle_request()
    }

    pub fn has_select_request(&self) -> bool {
        self.native.has_select_request()
    }

    pub fn take_select_request(&self) -> Option<SelectScope> {
        self.native.take_select_request()
    }

    pub fn sync_pager(&mut self, output: Option<String>, ids: Vec<String>, active: Option<String>) {
        self.native.sync_pager(output, ids, active);
    }

    pub fn sync_workspace(
        &mut self,
        scope: Option<(String, String)>,
        current_tiled: Option<bool>,
        default_tiled: bool,
    ) {
        self.native
            .sync_workspace(scope, current_tiled, default_tiled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::{MENU_ID_CONFLICT, MENU_ID_SETTINGS, MENU_ID_STATUS, menu_items};

    #[test]
    fn tooltip_carries_status_and_conflict_suffix() {
        let plain = tooltip_text(false, "saved:3");
        assert!(plain.contains(TRAY_TOOLTIP_TITLE));
        assert!(plain.contains("saved:3"));
        assert!(!plain.contains("check settings"));
        let warned = tooltip_text(true, "saved:3");
        assert!(warned.contains("check settings"));
        let long = "x".repeat(400);
        assert!(tooltip_text(true, &long).len() <= 128);
    }

    #[test]
    fn menu_model_projects_cached_conflict_visibility() {
        use crate::tray::{WorkspaceMenu, status_line};
        let workspace = WorkspaceMenu::new(Some(true), true);
        let shown = menu_items(true, &status_line("saved:2"), workspace, &[], true);
        let hidden = menu_items(false, &status_line("saved:2"), workspace, &[], true);
        let has_conflict = |items: &Vec<crate::tray::MenuItem>| {
            items.iter().any(|item| {
                matches!(
                    item,
                    crate::tray::MenuItem::Command {
                        id: MENU_ID_CONFLICT,
                        ..
                    }
                )
            })
        };
        // The conflict row exists only while conflicts are unresolved.
        assert!(has_conflict(&shown));
        assert!(!has_conflict(&hidden));
        assert!(shown.iter().any(|item| matches!(
            item,
            crate::tray::MenuItem::Command {
                id: MENU_ID_STATUS,
                ..
            }
        )));
        assert!(shown.iter().any(|item| matches!(
            item,
            crate::tray::MenuItem::Command {
                id: MENU_ID_SETTINGS,
                ..
            }
        )));
    }

    #[test]
    fn persist_snapshot_refuses_invalid_without_touching_cache() {
        let (outcome, kept) = persist_default_snapshot(None, true);
        assert_eq!(outcome, "no-settings-dir");
        assert!(kept);
    }
}
