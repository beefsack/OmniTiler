#![forbid(unsafe_code)]
//! Windows per-user autostart (`HKCU\...\Run`) policy and operation.
//!
//! Portable, safe-Rust only: quoting, status classification, planning, and
//! recheck-then-write orchestration live here; the raw registry calls
//! live in [`crate::ffi::autostart`] behind the [`RunKeyStore`] seam.
//! This is a host-only operation, not a persisted setting: the Run entry
//! itself is the source of truth, read back on every Settings refresh,
//! and nothing here runs at daemon startup.
//!
//! Writes are recheck-then-write, NOT an atomic compare-and-set and NOT
//! transactional: the stored value is re-read immediately before the
//! write and the write is refused when it no longer equals the plan
//! snapshot, but another process editing the same Run value in the
//! window between recheck and write cannot be excluded — the Settings
//! window's per-user singleton mutex serializes Settings windows only,
//! never other writers. No transactional registry API is used.
//!
//! Ownership is exact. The owned registration is one value named
//! [`RUN_VALUE_NAME`] of type `REG_SZ` whose bytes are exactly
//! [`encode_reg_sz`] of [`quoted_command`] for the current
//! `omnitiler.exe` path: fully qualified, double-quoted, no arguments,
//! one terminating NUL. Anything else found under that name (different
//! type, different path or quoting, arguments, missing/extra NUL,
//! malformed bytes, an alternate path) classifies as
//! [`AutostartStatus::Drift`] and is preserved: neither direction
//! writes over or removes it, and no alternate entry authorizes a
//! write. Missing key or value is simply disabled. Other values in
//! the Run key are never read for writing, touched, or scheduled
//! around; no task is ever created.

/// Current-user Run subkey holding the autostart value.
pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Owned value name inside [`RUN_SUBKEY`].
pub const RUN_VALUE_NAME: &str = "OmniTiler";
/// `REG_SZ` registry type number (the only owned type).
pub const REG_SZ_TYPE: u32 = 1;
/// Maximum Run command length in UTF-16 code units, quotes included:
/// Microsoft Learn, "Run and RunOnce Registry Keys" — "The data value
/// for a key is a command line no longer than 260 characters."
pub const MAX_COMMAND_UNITS: usize = 260;

/// Observed content of the owned Run value, exactly as stored. Equality is
/// byte-exact (type plus payload) so the pre-write recheck refuses to
/// write over anything that changed since the plan snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedRunValue {
    MissingKey,
    MissingValue,
    Value { reg_type: u32, data: Vec<u8> },
}

/// Read-back status of the owned registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartStatus {
    /// No Run key or no owned value.
    Disabled,
    /// Exact owned registration present.
    Enabled,
    /// A value is present but is not the exact owned registration
    /// (unexpected type, path, quoting, arguments, or undecodable bytes).
    /// Preserved untouched in both directions.
    Drift,
    /// The entry could not be read, or the running image is not an
    /// `omnitiler.exe` this build may register.
    Unreadable,
}

/// Failure modes of the autostart operation. Messages are fragments for
/// the Settings status line and dialogs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartError {
    InvalidExePath(String),
    Unreadable(String),
    /// The present entry is not the exact owned registration; left as-is.
    DriftPreserved,
    /// The entry changed between plan snapshot and the pre-write recheck.
    Stale,
    WriteFailed(String),
    ReadbackMismatch {
        expected: AutostartStatus,
        actual: AutostartStatus,
    },
}

impl std::fmt::Display for AutostartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidExePath(path) => write!(
                f,
                "autostart needs the running omnitiler.exe image (got {path:?}), so nothing was changed"
            ),
            Self::Unreadable(detail) => {
                write!(
                    f,
                    "could not read the Run entry ({detail}), so nothing was changed"
                )
            }
            Self::DriftPreserved => write!(
                f,
                "the existing OmniTiler Run entry is not the exact registration this build would write, so it was left untouched"
            ),
            Self::Stale => write!(
                f,
                "the Run entry changed before the update could be applied, so nothing was changed"
            ),
            Self::WriteFailed(detail) => {
                write!(f, "writing the Run entry failed ({detail})")
            }
            Self::ReadbackMismatch { expected, actual } => {
                write!(
                    f,
                    "Run entry readback mismatch (expected {expected:?}, got {actual:?})"
                )
            }
        }
    }
}

impl std::error::Error for AutostartError {}

/// Storage seam for the Run key. Production wraps
/// [`crate::ffi::autostart`]; tests use an in-memory fake so no unit test
/// touches the live registry. Implementations re-read the stored value
/// immediately before writing and refuse (`Stale`) when it no longer
/// equals `expected`; that recheck is not atomic with the write (see
/// the module docs), and implementations must not claim otherwise.
pub trait RunKeyStore {
    fn read(&mut self) -> Result<ObservedRunValue, AutostartError>;
    /// Recheck the stored value against `expected`, then write `data`
    /// (`REG_SZ` payload including the single terminating NUL) only when
    /// the recheck still matches exactly.
    fn set_owned_after_recheck(
        &mut self,
        expected: &ObservedRunValue,
        data: &[u8],
    ) -> Result<(), AutostartError>;
    /// Recheck against `expected`, then delete the value only when the
    /// recheck still matches exactly. No other value is ever deleted.
    fn delete_owned_after_recheck(
        &mut self,
        expected: &ObservedRunValue,
    ) -> Result<(), AutostartError>;
}

/// Validated quoted command for `exe_path`: the bare product launch.
///
/// The path must be fully qualified (drive-absolute or UNC), carry no
/// embedded quote or control character, and name `omnitiler.exe`
/// (case-insensitive) — a settings-only or renamed image must never be
/// registered for sign-in. The result is exactly `"<path>"` with no
/// arguments, at most [`MAX_COMMAND_UNITS`] UTF-16 code units including
/// the surrounding quotes (the documented Run command maximum).
pub fn quoted_command(exe_path: &str) -> Result<String, AutostartError> {
    let invalid = || AutostartError::InvalidExePath(exe_path.to_owned());
    if exe_path.is_empty() || exe_path.chars().any(|ch| ch == '"' || ch.is_control()) {
        return Err(invalid());
    }
    // Over-limit commands refuse before any registry access: the quoted
    // result (path plus its two quotes) must fit the 260-unit maximum.
    if exe_path.encode_utf16().count() + 2 > MAX_COMMAND_UNITS {
        return Err(invalid());
    }
    let bytes = exe_path.as_bytes();
    let drive_absolute = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let unc = exe_path.starts_with("\\\\") && exe_path[2..].contains('\\');
    if !drive_absolute && !unc {
        return Err(invalid());
    }
    let basename = exe_path.rsplit(['\\', '/']).next().unwrap_or_default();
    if !basename.eq_ignore_ascii_case("omnitiler.exe") {
        return Err(invalid());
    }
    Ok(format!("\"{exe_path}\""))
}

/// `REG_SZ` payload: UTF-16LE units plus exactly one terminating NUL.
/// This encoding is the ownership yardstick: classification compares
/// stored bytes against it directly, with no decoding pass.
#[must_use]
pub fn encode_reg_sz(command: &str) -> Vec<u8> {
    let units: Vec<u16> = command.encode_utf16().chain([0]).collect();
    units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

/// Classify one observed value against the exact owned `REG_SZ` bytes
/// ([`encode_reg_sz`] of the expected command, encoded once by the
/// caller). Byte equality is the whole test: a missing or extra NUL,
/// odd length, or undecodable payload is drift, never a partial match.
#[must_use]
pub fn classify(observed: &ObservedRunValue, expected_bytes: &[u8]) -> AutostartStatus {
    match observed {
        ObservedRunValue::MissingKey | ObservedRunValue::MissingValue => AutostartStatus::Disabled,
        ObservedRunValue::Value { reg_type, data } => {
            if *reg_type == REG_SZ_TYPE && data.as_slice() == expected_bytes {
                AutostartStatus::Enabled
            } else {
                AutostartStatus::Drift
            }
        }
    }
}

/// Read-back status through the store. Errors only for an invalid image
/// path or an unreadable entry; a merely absent entry is `Disabled`.
pub fn read_status<T: RunKeyStore>(
    store: &mut T,
    exe_path: &str,
) -> Result<AutostartStatus, AutostartError> {
    let expected_bytes = encode_reg_sz(&quoted_command(exe_path)?);
    let observed = store.read()?;
    Ok(classify(&observed, &expected_bytes))
}

/// Explicit plan from one observed snapshot. Drift always refuses: an
/// enabled-looking but different entry is neither overwritten (enable)
/// nor deleted (disable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartPlan {
    Enable { expected: ObservedRunValue },
    Disable { expected: ObservedRunValue },
    NoOp { status: AutostartStatus },
    Refuse { reason: AutostartError },
}

/// Plan one desired state against one observed snapshot.
#[must_use]
pub fn plan_autostart(
    desired: bool,
    observed: &ObservedRunValue,
    expected_bytes: &[u8],
) -> AutostartPlan {
    match classify(observed, expected_bytes) {
        AutostartStatus::Drift => AutostartPlan::Refuse {
            reason: AutostartError::DriftPreserved,
        },
        AutostartStatus::Enabled => {
            if desired {
                AutostartPlan::NoOp {
                    status: AutostartStatus::Enabled,
                }
            } else {
                AutostartPlan::Disable {
                    expected: observed.clone(),
                }
            }
        }
        AutostartStatus::Disabled | AutostartStatus::Unreadable => {
            if desired {
                AutostartPlan::Enable {
                    expected: observed.clone(),
                }
            } else {
                AutostartPlan::NoOp {
                    status: AutostartStatus::Disabled,
                }
            }
        }
    }
}

/// Settings staging rule: the checkbox staged by the user versus the
/// status read back when the window loaded. `Some(desired)` only when the
/// user actually flipped the toggle against a readable saved state;
/// untouched drift/unreadable starts never block unrelated Applies.
#[must_use]
pub const fn staged_change(desired_checked: bool, saved: AutostartStatus) -> Option<bool> {
    if desired_checked == matches!(saved, AutostartStatus::Enabled) {
        None
    } else {
        Some(desired_checked)
    }
}

/// Fresh plan against the store (no write). Settings Apply validates
/// this before saving anything.
pub fn plan_for<T: RunKeyStore>(
    store: &mut T,
    exe_path: &str,
    desired: bool,
) -> Result<AutostartPlan, AutostartError> {
    let expected_bytes = encode_reg_sz(&quoted_command(exe_path)?);
    let observed = store.read()?;
    Ok(plan_autostart(desired, &observed, &expected_bytes))
}

/// Outcome of a successful apply: the read-back status now in effect and
/// whether a write actually happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutostartOutcome {
    pub status: AutostartStatus,
    pub changed: bool,
}

/// Execute one desired state: encode the expected command once, plan
/// from a fresh snapshot, recheck-then-write exactly that snapshot
/// (see the module docs on non-atomicity), then read back and require
/// the desired status. API success alone never counts as an effect.
pub fn apply_autostart<T: RunKeyStore>(
    store: &mut T,
    exe_path: &str,
    desired: bool,
) -> Result<AutostartOutcome, AutostartError> {
    let expected_bytes = encode_reg_sz(&quoted_command(exe_path)?);
    let observed = store.read()?;
    let want = if desired {
        AutostartStatus::Enabled
    } else {
        AutostartStatus::Disabled
    };
    match plan_autostart(desired, &observed, &expected_bytes) {
        AutostartPlan::Refuse { reason } => Err(reason),
        AutostartPlan::NoOp { status } => Ok(AutostartOutcome {
            status,
            changed: false,
        }),
        AutostartPlan::Enable { expected: snapshot } => {
            store.set_owned_after_recheck(&snapshot, &expected_bytes)?;
            let actual = classify(&store.read()?, &expected_bytes);
            if actual == want {
                Ok(AutostartOutcome {
                    status: actual,
                    changed: true,
                })
            } else {
                Err(AutostartError::ReadbackMismatch {
                    expected: want,
                    actual,
                })
            }
        }
        AutostartPlan::Disable { expected: snapshot } => {
            store.delete_owned_after_recheck(&snapshot)?;
            let actual = classify(&store.read()?, &expected_bytes);
            if actual == want {
                Ok(AutostartOutcome {
                    status: actual,
                    changed: true,
                })
            } else {
                Err(AutostartError::ReadbackMismatch {
                    expected: want,
                    actual,
                })
            }
        }
    }
}

/// Windows registry store plus current-image conveniences. Safe wrappers
/// over [`crate::ffi::autostart`]; the only live-write path, reached
/// solely from Settings Apply after explicit user selection.
#[cfg(windows)]
pub mod sys {
    use super::{
        AutostartError, AutostartOutcome, AutostartPlan, AutostartStatus, ObservedRunValue,
        RunKeyStore, apply_autostart, plan_for, read_status,
    };
    use crate::ffi::autostart::{RawRunValue, RawWriteOutcome};

    /// Production store over the raw FFI recheck-then-write (not atomic;
    /// see the module docs).
    pub struct RegistryRunStore;

    fn raw_of(observed: &ObservedRunValue) -> RawRunValue {
        match observed {
            ObservedRunValue::MissingKey => RawRunValue::MissingKey,
            ObservedRunValue::MissingValue => RawRunValue::MissingValue,
            ObservedRunValue::Value { reg_type, data } => RawRunValue::Value {
                reg_type: *reg_type,
                data: data.clone(),
            },
        }
    }

    fn observed_of(raw: &RawRunValue) -> Result<ObservedRunValue, AutostartError> {
        match raw {
            RawRunValue::MissingKey => Ok(ObservedRunValue::MissingKey),
            RawRunValue::MissingValue => Ok(ObservedRunValue::MissingValue),
            RawRunValue::Value { reg_type, data } => Ok(ObservedRunValue::Value {
                reg_type: *reg_type,
                data: data.clone(),
            }),
            RawRunValue::Unreadable(code) => {
                Err(AutostartError::Unreadable(format!("win32 error {code}")))
            }
        }
    }

    fn map_write_outcome(outcome: RawWriteOutcome) -> Result<(), AutostartError> {
        match outcome {
            RawWriteOutcome::Applied => Ok(()),
            RawWriteOutcome::Stale => Err(AutostartError::Stale),
            RawWriteOutcome::Failed(code) => {
                Err(AutostartError::WriteFailed(format!("win32 error {code}")))
            }
        }
    }

    impl RunKeyStore for RegistryRunStore {
        fn read(&mut self) -> Result<ObservedRunValue, AutostartError> {
            observed_of(&crate::ffi::autostart::read_run_value(
                super::RUN_SUBKEY,
                super::RUN_VALUE_NAME,
            ))
        }

        fn set_owned_after_recheck(
            &mut self,
            expected: &ObservedRunValue,
            data: &[u8],
        ) -> Result<(), AutostartError> {
            map_write_outcome(crate::ffi::autostart::recheck_and_write_run_value(
                super::RUN_SUBKEY,
                super::RUN_VALUE_NAME,
                &raw_of(expected),
                Some(data),
            ))
        }

        fn delete_owned_after_recheck(
            &mut self,
            expected: &ObservedRunValue,
        ) -> Result<(), AutostartError> {
            map_write_outcome(crate::ffi::autostart::recheck_and_write_run_value(
                super::RUN_SUBKEY,
                super::RUN_VALUE_NAME,
                &raw_of(expected),
                None,
            ))
        }
    }

    /// Fully-qualified path of the running image (the product binary when
    /// launched as `omnitiler.exe`, including `omnitiler settings`).
    pub fn current_exe_path() -> Result<String, AutostartError> {
        std::env::current_exe()
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| AutostartError::Unreadable(error.to_string()))
    }

    /// Read-back status for the Settings checkbox; any failure collapses
    /// to `Unreadable` (unchecked, non-blocking) rather than guessing.
    #[must_use]
    pub fn read_status_current() -> AutostartStatus {
        match current_exe_path().and_then(|exe| read_status(&mut RegistryRunStore, &exe)) {
            Ok(status) => status,
            Err(_) => AutostartStatus::Unreadable,
        }
    }

    /// Fresh no-write plan for the running image (Settings Apply gate).
    pub fn plan_for_current(desired: bool) -> Result<AutostartPlan, AutostartError> {
        let exe = current_exe_path()?;
        plan_for(&mut RegistryRunStore, &exe, desired)
    }

    /// Execute for the running image (Settings Apply, post-save).
    pub fn apply_for_current(desired: bool) -> Result<AutostartOutcome, AutostartError> {
        let exe = current_exe_path()?;
        apply_autostart(&mut RegistryRunStore, &exe, desired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\OmniTiler\omnitiler.exe";
    const CMD: &str = r#""C:\Program Files\OmniTiler\omnitiler.exe""#;

    fn owned() -> ObservedRunValue {
        ObservedRunValue::Value {
            reg_type: REG_SZ_TYPE,
            data: encode_reg_sz(CMD),
        }
    }

    fn value(reg_type: u32, text: &str) -> ObservedRunValue {
        ObservedRunValue::Value {
            reg_type,
            data: encode_reg_sz(text),
        }
    }

    /// In-memory store: records every attempted write so refusal paths
    /// can prove zero writes without touching the live registry.
    struct FakeStore {
        observed: ObservedRunValue,
        writes: Vec<&'static str>,
        apply_writes: bool,
        race_to: Option<ObservedRunValue>,
        fail_read: bool,
    }

    impl FakeStore {
        fn new(observed: ObservedRunValue) -> Self {
            Self {
                observed,
                writes: Vec::new(),
                apply_writes: true,
                race_to: None,
                fail_read: false,
            }
        }
    }

    impl RunKeyStore for FakeStore {
        fn read(&mut self) -> Result<ObservedRunValue, AutostartError> {
            if self.fail_read {
                return Err(AutostartError::Unreadable("fake read failure".into()));
            }
            Ok(self.observed.clone())
        }

        fn set_owned_after_recheck(
            &mut self,
            expected: &ObservedRunValue,
            data: &[u8],
        ) -> Result<(), AutostartError> {
            if let Some(raced) = self.race_to.take() {
                self.observed = raced;
            }
            if *expected != self.observed {
                return Err(AutostartError::Stale);
            }
            self.writes.push("set");
            if self.apply_writes {
                self.observed = ObservedRunValue::Value {
                    reg_type: REG_SZ_TYPE,
                    data: data.to_vec(),
                };
            }
            Ok(())
        }

        fn delete_owned_after_recheck(
            &mut self,
            expected: &ObservedRunValue,
        ) -> Result<(), AutostartError> {
            if *expected != self.observed {
                return Err(AutostartError::Stale);
            }
            self.writes.push("delete");
            if self.apply_writes {
                self.observed = ObservedRunValue::MissingValue;
            }
            Ok(())
        }
    }

    #[test]
    fn quoting_is_exact_bare_product_command() {
        assert_eq!(quoted_command(EXE).expect("quoted"), CMD);
        assert_eq!(
            quoted_command(r"\\server\share\omnitiler.exe").expect("unc"),
            r#""\\server\share\omnitiler.exe""#
        );
        assert!(quoted_command(r"C:\apps\OMNITILER.EXE").is_ok());
        // No arguments are ever appended.
        assert_eq!(CMD.matches('"').count(), 2);
    }

    #[test]
    fn quoting_enforces_260_unit_limit_including_quotes() {
        // "C:\" + padding + "\omnitiler.exe" is 258 code units at
        // padding 241; the two surrounding quotes reach exactly 260.
        let at_limit = format!(r"C:\{}\omnitiler.exe", "a".repeat(241));
        let quoted = quoted_command(&at_limit).expect("at documented limit");
        assert_eq!(quoted.encode_utf16().count(), MAX_COMMAND_UNITS);
        let over_limit = format!(r"C:\{}\omnitiler.exe", "a".repeat(242));
        assert!(matches!(
            quoted_command(&over_limit),
            Err(AutostartError::InvalidExePath(_))
        ));
        // The apply route refuses over-limit images before any write.
        let mut store = FakeStore::new(ObservedRunValue::MissingValue);
        assert!(matches!(
            apply_autostart(&mut store, &over_limit, true),
            Err(AutostartError::InvalidExePath(_))
        ));
        assert!(store.writes.is_empty());
    }

    #[test]
    fn quoting_refuses_unqualified_or_foreign_images() {
        for bad in [
            "",
            "omnitiler.exe",
            r"apps\omnitiler.exe",
            r"C:omnitiler.exe",
            r"C:\apps\omnitiler-settings.exe",
            r"C:\apps\other.exe",
            r#"C:\apps\omni"tiler.exe"#,
            "C:\\apps\\omnitiler.exe\n",
        ] {
            assert!(
                matches!(quoted_command(bad), Err(AutostartError::InvalidExePath(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn status_classifies_missing_owned_and_drift() {
        let expected = encode_reg_sz(CMD);
        assert_eq!(
            classify(&ObservedRunValue::MissingKey, &expected),
            AutostartStatus::Disabled
        );
        assert_eq!(
            classify(&ObservedRunValue::MissingValue, &expected),
            AutostartStatus::Disabled
        );
        assert_eq!(classify(&owned(), &expected), AutostartStatus::Enabled);
        for drift in [
            value(REG_SZ_TYPE, EXE),                           // unquoted
            value(REG_SZ_TYPE, &format!("{CMD} --flag")),      // arguments
            value(REG_SZ_TYPE, r#""D:\other\omnitiler.exe""#), // other path
            value(REG_SZ_TYPE, r#""c:\program files\omnitiler\omnitiler.exe""#), // case drift
            value(2, CMD),                                     // REG_EXPAND_SZ
            value(4, CMD),                                     // REG_DWORD type
            value(REG_SZ_TYPE, ""),
        ] {
            assert_eq!(
                classify(&drift, &expected),
                AutostartStatus::Drift,
                "{drift:?}"
            );
        }
        // Malformed payloads are drift, never a partial byte match:
        // odd/truncated bytes, a lone surrogate unit, and the exact
        // command with its single terminating NUL removed or doubled.
        let mut no_nul = expected.clone();
        no_nul.truncate(no_nul.len() - 2);
        let mut double_nul = expected.clone();
        double_nul.extend([0, 0]);
        for malformed in [
            vec![0x22],
            vec![0x00, 0xD8], // lone high surrogate unit
            Vec::new(),
            no_nul,
            double_nul,
        ] {
            let observed = ObservedRunValue::Value {
                reg_type: REG_SZ_TYPE,
                data: malformed,
            };
            assert_eq!(
                classify(&observed, &expected),
                AutostartStatus::Drift,
                "{observed:?}"
            );
        }
    }

    #[test]
    fn plan_covers_both_directions_and_refuses_drift() {
        let expected = encode_reg_sz(CMD);
        assert!(matches!(
            plan_autostart(true, &ObservedRunValue::MissingKey, &expected),
            AutostartPlan::Enable { .. }
        ));
        assert!(matches!(
            plan_autostart(true, &owned(), &expected),
            AutostartPlan::NoOp {
                status: AutostartStatus::Enabled
            }
        ));
        assert!(matches!(
            plan_autostart(false, &owned(), &expected),
            AutostartPlan::Disable { .. }
        ));
        assert!(matches!(
            plan_autostart(false, &ObservedRunValue::MissingValue, &expected),
            AutostartPlan::NoOp {
                status: AutostartStatus::Disabled
            }
        ));
        let drift = value(REG_SZ_TYPE, EXE);
        for desired in [true, false] {
            assert!(matches!(
                plan_autostart(desired, &drift, &expected),
                AutostartPlan::Refuse {
                    reason: AutostartError::DriftPreserved
                }
            ));
        }
    }

    #[test]
    fn apply_enable_and_disable_round_trip_through_readback() {
        let mut store = FakeStore::new(ObservedRunValue::MissingKey);
        let outcome = apply_autostart(&mut store, EXE, true).expect("enable");
        assert_eq!(
            outcome,
            AutostartOutcome {
                status: AutostartStatus::Enabled,
                changed: true
            }
        );
        assert_eq!(store.observed, owned());
        assert_eq!(store.writes, ["set"]);

        // Idempotent re-enable is a no-write no-op.
        let outcome = apply_autostart(&mut store, EXE, true).expect("re-enable");
        assert!(!outcome.changed);
        assert_eq!(store.writes, ["set"]);

        let outcome = apply_autostart(&mut store, EXE, false).expect("disable");
        assert_eq!(outcome.status, AutostartStatus::Disabled);
        assert!(outcome.changed);
        assert_eq!(store.writes, ["set", "delete"]);

        let outcome = apply_autostart(&mut store, EXE, false).expect("re-disable");
        assert!(!outcome.changed);
        assert_eq!(store.writes, ["set", "delete"]);
    }

    #[test]
    fn apply_preserves_drift_with_zero_writes() {
        for desired in [true, false] {
            let mut store = FakeStore::new(value(REG_SZ_TYPE, EXE));
            let error = apply_autostart(&mut store, EXE, desired).expect_err("refused");
            assert_eq!(error, AutostartError::DriftPreserved);
            assert!(store.writes.is_empty());
        }
    }

    #[test]
    fn apply_detects_stale_snapshot_and_readback_mismatch() {
        // Entry races between plan read and the pre-write recheck: the
        // recheck refuses and zero writes reach the raced content.
        let mut store = FakeStore::new(ObservedRunValue::MissingValue);
        store.race_to = Some(value(REG_SZ_TYPE, r#""D:\other\omnitiler.exe""#));
        let error = apply_autostart(&mut store, EXE, true).expect_err("stale");
        assert_eq!(error, AutostartError::Stale);
        assert!(store.writes.is_empty());

        // Write reports success but readback disagrees.
        let mut store = FakeStore::new(ObservedRunValue::MissingValue);
        store.apply_writes = false;
        let error = apply_autostart(&mut store, EXE, true).expect_err("mismatch");
        assert!(matches!(
            error,
            AutostartError::ReadbackMismatch {
                expected: AutostartStatus::Enabled,
                actual: AutostartStatus::Disabled
            }
        ));
    }

    #[test]
    fn unreadable_and_invalid_image_fail_without_writes() {
        let mut store = FakeStore::new(ObservedRunValue::MissingValue);
        store.fail_read = true;
        assert!(matches!(
            apply_autostart(&mut store, EXE, true),
            Err(AutostartError::Unreadable(_))
        ));
        assert!(store.writes.is_empty());

        let mut store = FakeStore::new(ObservedRunValue::MissingValue);
        assert!(matches!(
            apply_autostart(&mut store, r"C:\apps\omnitiler-settings.exe", true),
            Err(AutostartError::InvalidExePath(_))
        ));
        assert!(store.writes.is_empty());
    }

    #[test]
    fn staged_change_only_fires_on_an_actual_flip() {
        assert_eq!(staged_change(true, AutostartStatus::Enabled), None);
        assert_eq!(staged_change(false, AutostartStatus::Disabled), None);
        assert_eq!(staged_change(true, AutostartStatus::Disabled), Some(true));
        assert_eq!(staged_change(false, AutostartStatus::Enabled), Some(false));
        // Untouched drift/unreadable never gates an unrelated Apply.
        assert_eq!(staged_change(false, AutostartStatus::Drift), None);
        assert_eq!(staged_change(false, AutostartStatus::Unreadable), None);
        assert_eq!(staged_change(true, AutostartStatus::Drift), Some(true));
    }

    /// Mirrors the Settings Apply route in `draft::do_apply`: a staged
    /// flip is plan-validated before anything is saved, and only a
    /// passable plan reaches the post-save execute. Proves the route
    /// writes nothing on drift and exactly one owned change otherwise.
    #[test]
    fn settings_apply_route_writes_only_after_plan_passes() {
        fn route<T: RunKeyStore>(
            store: &mut T,
            saved: AutostartStatus,
            desired_checked: bool,
        ) -> Result<Option<AutostartOutcome>, AutostartError> {
            let Some(desired) = staged_change(desired_checked, saved) else {
                return Ok(None);
            };
            match plan_for(store, EXE, desired)? {
                AutostartPlan::Refuse { reason } => Err(reason),
                _ => Ok(Some(apply_autostart(store, EXE, desired)?)),
            }
        }

        // Drift present, user flips on: refused, zero writes.
        let mut store = FakeStore::new(value(REG_SZ_TYPE, EXE));
        assert_eq!(
            route(&mut store, AutostartStatus::Drift, true),
            Err(AutostartError::DriftPreserved)
        );
        assert!(store.writes.is_empty());

        // Drift present, toggle untouched: route skipped entirely.
        let mut store = FakeStore::new(value(REG_SZ_TYPE, EXE));
        assert_eq!(route(&mut store, AutostartStatus::Drift, false), Ok(None));
        assert!(store.writes.is_empty());

        // Missing entry, user flips on: exactly one owned set.
        let mut store = FakeStore::new(ObservedRunValue::MissingKey);
        let outcome = route(&mut store, AutostartStatus::Disabled, true)
            .expect("route")
            .expect("changed");
        assert_eq!(outcome.status, AutostartStatus::Enabled);
        assert_eq!(store.writes, ["set"]);
        assert_eq!(store.observed, owned());

        // Owned entry, user flips off: exactly one owned delete.
        let mut store = FakeStore::new(owned());
        let outcome = route(&mut store, AutostartStatus::Enabled, false)
            .expect("route")
            .expect("changed");
        assert_eq!(outcome.status, AutostartStatus::Disabled);
        assert_eq!(store.writes, ["delete"]);
    }
}
