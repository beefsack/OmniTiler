//! GNOME-only shortcut-preimage restore route (`RestoreShortcutPreimage`).
//!
//! Frozen v1 scope (settings control plane, Linux D-Bus): GNOME only,
//! additionally requiring the current selected GNOME Shell owner on top
//! of the fail-closed same-UID authentication every planner route runs.
//! KDE answers `UnsupportedOperation` to an authenticated same-UID
//! caller; a GNOME caller that is not the current Shell owner answers
//! `Unauthorized`. All authorization runs before any filesystem access,
//! so a refused caller learns nothing about the ledger on disk.
//!
//! The durable store is the shared safe-Rust
//! `ShortcutPreimageLedger<Vec<String>>` (`crates/tiler-settings/`, GN2)
//! at `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json` (with
//! `$HOME/.config` when `XDG_CONFIG_HOME` is unset or empty). This is
//! deliberately distinct from the broker's `$XDG_RUNTIME_DIR` per-window
//! `native_preimage_store.rs` snapshots.
//!
//! There is no production GNOME shortcut host backend yet: no
//! `linux_gnome.rs` and no `ShortcutHostBackend` implementation exists,
//! so the conditional plan/read-back/`confirm_restored` restore a real
//! backend would run cannot be performed here, and no key encoding is
//! invented to fake one. This route therefore succeeds only when the
//! ledger opens validly and contains nothing to restore (a missing file
//! counts as empty, and still creates nothing). Pending entries, and
//! any corrupt, oversized, unknown-version, or otherwise unavailable
//! ledger, answer the fixed S1 `Unavailable` instead of claiming a
//! restore that never happened. The ledger is only ever opened here -
//! never mutated - so its bytes survive every outcome byte-for-byte.

use std::path::{Path, PathBuf};

use tiler_log::{Event, Field, FieldKey, Level};
use tiler_settings::preimage_ledger::ShortcutPreimageLedger;

use crate::broker_log::BrokerLog;
use crate::host::Host;

use super::PlannerEndpoint;

/// Directory under the user config home holding the ledger file.
pub(super) const GNOME_SHORTCUT_PREIMAGE_DIR: &str = "omnitiler";
/// Ledger file name under [`GNOME_SHORTCUT_PREIMAGE_DIR`].
pub(super) const GNOME_SHORTCUT_PREIMAGE_FILE: &str = "gnome-shortcut-preimage.json";

const OP: &str = "restore-shortcut-preimage";

/// Restore-route wire errors. Names follow the v1 S1 mapping, mirroring
/// `CapturePauseError`: every kind lives in the planner error namespace.
/// Descriptions stay `None` so no path or ledger detail ever leaks.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ShortcutPreimageError {
    Unauthorized,
    UnsupportedOperation,
    Unavailable,
}

impl ShortcutPreimageError {
    /// Fixed diagnostics reason token (never payload-derived).
    pub(super) const fn reason(&self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::UnsupportedOperation => "unsupported-operation",
            Self::Unavailable => "unavailable",
        }
    }
}

impl zbus::DBusError for ShortcutPreimageError {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        let name = self.name();
        zbus::message::Message::error(call, name)?.build(&())
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Unauthorized => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unauthorized",
            ),
            Self::UnsupportedOperation => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.UnsupportedOperation",
            ),
            Self::Unavailable => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unavailable",
            ),
        }
    }

    fn description(&self) -> Option<&str> {
        None
    }
}

/// Production ledger path: `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json`,
/// falling back to `$HOME/.config/...`. `None` when neither variable
/// names a non-empty directory (there is then no ledger to consult).
pub(super) fn gnome_shortcut_preimage_path() -> Option<PathBuf> {
    gnome_shortcut_preimage_path_for(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

pub(super) fn gnome_shortcut_preimage_path_for(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(dir) = xdg_config_home.filter(|dir| !dir.is_empty()) {
        return Some(
            PathBuf::from(dir)
                .join(GNOME_SHORTCUT_PREIMAGE_DIR)
                .join(GNOME_SHORTCUT_PREIMAGE_FILE),
        );
    }
    let home = home.filter(|home| !home.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join(GNOME_SHORTCUT_PREIMAGE_DIR)
            .join(GNOME_SHORTCUT_PREIMAGE_FILE),
    )
}

/// Restore decision for one ledger file, with no host backend behind it.
///
/// `Ok(())` only when the ledger opens validly and holds no entries:
/// there is genuinely nothing to restore, and a missing file (which the
/// ledger opens as empty) stays missing. Non-empty ledgers refuse with
/// `Unavailable` because restoring their entries needs the missing
/// GNOME shortcut host backend; corrupt, oversized, unknown-version, or
/// unreadable files refuse the same fixed way. Opening never writes, so
/// ledger bytes are preserved in every case.
pub(super) fn restore_shortcut_preimage_at(path: &Path) -> Result<(), ShortcutPreimageError> {
    match ShortcutPreimageLedger::<Vec<String>>::open(path) {
        Ok(ledger) if ledger.entries().is_empty() => Ok(()),
        Ok(_) => Err(ShortcutPreimageError::Unavailable),
        Err(_) => Err(ShortcutPreimageError::Unavailable),
    }
}

fn log_shortcut_rejection(log: &BrokerLog, reason: &'static str) {
    log.log(
        Level::Warn,
        Event::WorldCall,
        &[
            Field::text(FieldKey::Op, OP),
            Field::text(FieldKey::Outcome, "rejected"),
            Field::text(FieldKey::Reason, reason),
        ],
    );
}

/// `RestoreShortcutPreimage` handler body behind the D-Bus method.
///
/// Order is the security contract: serving-connection loss, then
/// fail-closed same-UID authentication, then the GNOME host gate, then
/// current selected Shell ownership (the wire error for a non-owner is
/// `Unauthorized`), and only then the
/// ledger file. A KDE host answers `UnsupportedOperation` to an
/// authenticated same-UID caller without touching the filesystem.
pub(super) async fn handle_restore_shortcut_preimage(
    endpoint: &PlannerEndpoint,
    header: &zbus::message::Header<'_>,
    connection: &zbus::Connection,
) -> Result<(), ShortcutPreimageError> {
    if connection.is_closed() {
        log_shortcut_rejection(&endpoint.log, "connection-closed");
        return Err(ShortcutPreimageError::Unavailable);
    }
    let Some(sender) = endpoint.authorize_caller(connection, header).await else {
        log_shortcut_rejection(&endpoint.log, "unauthorized");
        return Err(ShortcutPreimageError::Unauthorized);
    };
    if endpoint.world.host() != Host::Gnome {
        log_shortcut_rejection(&endpoint.log, "unsupported-operation");
        return Err(ShortcutPreimageError::UnsupportedOperation);
    }
    if let Err(reason) = endpoint
        .authorize_trusted_sender(connection, header, &sender)
        .await
    {
        log_shortcut_rejection(&endpoint.log, reason);
        return Err(if reason == "not-compositor-owner" {
            ShortcutPreimageError::Unauthorized
        } else {
            ShortcutPreimageError::Unavailable
        });
    }
    let Some(path) = &endpoint.shortcut_preimage_path else {
        log_shortcut_rejection(&endpoint.log, "unavailable");
        return Err(ShortcutPreimageError::Unavailable);
    };
    match restore_shortcut_preimage_at(path) {
        Ok(()) => Ok(()),
        Err(error) => {
            log_shortcut_rejection(&endpoint.log, error.reason());
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_ledger_path(tag: &str) -> (PathBuf, PathBuf) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-test-shortcut-ledger-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let mut builder = std::fs::DirBuilder::new();
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&dir)
            .expect("create temp shortcut ledger dir");
        let file = dir.join(GNOME_SHORTCUT_PREIMAGE_FILE);
        (dir, file)
    }

    fn open_test_ledger(path: &Path) -> ShortcutPreimageLedger<Vec<String>> {
        ShortcutPreimageLedger::open(path).expect("open test ledger")
    }

    #[test]
    fn shortcut_preimage_path_prefers_xdg_then_home_config() {
        let expected = PathBuf::from("/xdg/omnitiler/gnome-shortcut-preimage.json");
        assert_eq!(
            gnome_shortcut_preimage_path_for(Some("/xdg"), Some("/home/u")),
            Some(expected)
        );
        // An empty XDG_CONFIG_HOME counts as unset.
        assert_eq!(
            gnome_shortcut_preimage_path_for(Some(""), Some("/home/u")),
            Some(PathBuf::from(
                "/home/u/.config/omnitiler/gnome-shortcut-preimage.json"
            ))
        );
        assert_eq!(
            gnome_shortcut_preimage_path_for(None, Some("/home/u")),
            Some(PathBuf::from(
                "/home/u/.config/omnitiler/gnome-shortcut-preimage.json"
            ))
        );
        assert_eq!(gnome_shortcut_preimage_path_for(None, None), None);
        assert_eq!(gnome_shortcut_preimage_path_for(Some(""), Some("")), None);
        assert_eq!(gnome_shortcut_preimage_path_for(None, Some("")), None);
    }

    #[test]
    fn restore_at_missing_ledger_succeeds_and_creates_nothing() {
        let (dir, file) = temp_ledger_path("missing");
        assert_eq!(restore_shortcut_preimage_at(&file), Ok(()));
        assert!(!file.exists(), "missing ledger must stay missing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_at_empty_ledger_succeeds_and_preserves_bytes() {
        let (dir, file) = temp_ledger_path("empty");
        let mut ledger = open_test_ledger(&file);
        ledger
            .prepare(
                "test-key",
                vec!["<Super>Tab".to_owned()],
                vec!["<Alt>Tab".to_owned()],
            )
            .expect("prepare test entry");
        ledger
            .confirm_restored("test-key", &vec!["<Super>Tab".to_owned()])
            .expect("confirm restored back to empty");
        let before = std::fs::read(&file).expect("read empty ledger bytes");
        assert_eq!(restore_shortcut_preimage_at(&file), Ok(()));
        assert_eq!(
            std::fs::read(&file).expect("re-read empty ledger bytes"),
            before
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_at_pending_ledger_is_unavailable_and_preserves_bytes() {
        let (dir, file) = temp_ledger_path("pending");
        {
            let mut ledger = open_test_ledger(&file);
            ledger
                .prepare(
                    "test-key",
                    vec!["<Super>Tab".to_owned()],
                    vec!["<Alt>Tab".to_owned()],
                )
                .expect("prepare test entry");
        }
        let before = std::fs::read(&file).expect("read pending ledger bytes");
        assert_eq!(
            restore_shortcut_preimage_at(&file),
            Err(ShortcutPreimageError::Unavailable)
        );
        assert_eq!(
            std::fs::read(&file).expect("re-read pending ledger bytes"),
            before
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_at_applied_ledger_is_unavailable_and_preserves_bytes() {
        let (dir, file) = temp_ledger_path("applied");
        {
            let mut ledger = open_test_ledger(&file);
            ledger
                .prepare(
                    "test-key",
                    vec!["<Super>Tab".to_owned()],
                    vec!["<Alt>Tab".to_owned()],
                )
                .expect("prepare test entry");
            ledger
                .record_applied("test-key", vec!["<Alt>Tab".to_owned()])
                .expect("record applied test entry");
        }
        let before = std::fs::read(&file).expect("read applied ledger bytes");
        assert_eq!(
            restore_shortcut_preimage_at(&file),
            Err(ShortcutPreimageError::Unavailable)
        );
        assert_eq!(
            std::fs::read(&file).expect("re-read applied ledger bytes"),
            before
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_at_corrupt_ledger_is_unavailable_and_preserves_bytes() {
        let (dir, file) = temp_ledger_path("corrupt");
        std::fs::write(&file, b"not a ledger").expect("write corrupt ledger");
        assert_eq!(
            restore_shortcut_preimage_at(&file),
            Err(ShortcutPreimageError::Unavailable)
        );
        assert_eq!(
            std::fs::read(&file).expect("re-read corrupt ledger bytes"),
            b"not a ledger"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_at_directory_is_unavailable() {
        let (dir, file) = temp_ledger_path("directory");
        std::fs::create_dir(&file).expect("create ledger directory");
        assert_eq!(
            restore_shortcut_preimage_at(&file),
            Err(ShortcutPreimageError::Unavailable)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
