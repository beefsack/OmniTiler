#![forbid(unsafe_code)]
//! Process identity, integrity, and product directories.
//!
//! Safe orchestration only: every native call runs inside `crate::ffi`.

use std::path::PathBuf;

use crate::ffi::{self, OwnOpenError, ProcError, ProcessHandle};
use crate::model::ProcessIdentity;

pub use crate::ffi::OwnProcessHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityError {
    Absent,
    AccessDenied,
    Win32(u32),
    /// A live process reuses the expected PID under a different creation key.
    CreationMismatch,
    /// Verifiably live, but not this product's own process lifetime.
    NotOwn(&'static str),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("absent"),
            Self::AccessDenied => f.write_str("access-denied"),
            Self::Win32(code) => write!(f, "win32-{code}"),
            Self::CreationMismatch => f.write_str("creation-mismatch"),
            Self::NotOwn(what) => write!(f, "not-own:{what}"),
        }
    }
}

impl std::error::Error for IdentityError {}

fn map_error(err: ProcError) -> IdentityError {
    match err {
        ProcError::Absent => IdentityError::Absent,
        ProcError::AccessDenied => IdentityError::AccessDenied,
        ProcError::Code(code) => IdentityError::Win32(code),
    }
}

fn proc_error_code(err: ProcError) -> u32 {
    match err {
        ProcError::Absent => 87,
        ProcError::AccessDenied => 5,
        ProcError::Code(code) => code,
    }
}

pub fn query_identity(pid: u32) -> Result<ProcessIdentity, IdentityError> {
    // Single open+liveness path shared with HeldProcess.
    HeldProcess::open(pid)?.identity()
}

pub fn current_identity() -> Result<ProcessIdentity, IdentityError> {
    query_identity(ffi::current_process_id())
}

pub fn query_integrity_level(pid: u32) -> Result<u32, IdentityError> {
    HeldProcess::open(pid)?.integrity()
}

pub fn current_integrity_level() -> Result<u32, IdentityError> {
    ffi::integrity_rid_current().map_err(map_error)
}

pub fn ledger_directory() -> Result<PathBuf, IdentityError> {
    let session = ffi::session_of_pid(ffi::current_process_id()).map_err(map_error)?;
    Ok(local_app_data()?
        .join("omnitiler")
        .join(format!("session-{session}")))
}

/// Per-user settings directory (`%LOCALAPPDATA%\omnitiler`, no
/// session suffix): the product root proven by the known-folder path above.
/// The settings file lives here so every session owner shares one store.
pub fn settings_directory() -> Result<PathBuf, IdentityError> {
    Ok(local_app_data()?.join("omnitiler"))
}

fn local_app_data() -> Result<PathBuf, IdentityError> {
    ffi::local_app_data_dir().map_err(map_error)
}

pub struct HeldProcess {
    inner: ProcessHandle,
    pid: u32,
}

// Test-only proof that retirement never opens the target process: counts
// entries into `HeldProcess::open`, the single `OpenProcess` the recovery
// read performs. Production behavior is unchanged: the counter is never
// read outside tests.
#[cfg(test)]
thread_local! {
    static OPEN_ATTEMPTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reset the process-open attempt counter (test-only).
#[cfg(test)]
pub fn reset_open_attempts() {
    OPEN_ATTEMPTS.with(|slot| slot.set(0));
}

/// Read the process-open attempt counter (test-only).
#[cfg(test)]
#[must_use]
pub fn open_attempts() -> u64 {
    OPEN_ATTEMPTS.with(|slot| slot.get())
}

impl HeldProcess {
    /// Query-limited handle plus a `GetExitCodeProcess` liveness read: an
    /// exited process is [`IdentityError::Absent`], and a failed exit-code
    /// read is [`IdentityError::Win32`]. A running process and one that
    /// exited with status 259 are indistinguishable; callers pair this with
    /// window/PID proof, and own-process targets never exit with 259.
    pub fn open(pid: u32) -> Result<Self, IdentityError> {
        #[cfg(test)]
        OPEN_ATTEMPTS.with(|slot| slot.set(slot.get() + 1));
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::ProcOpen);
        let inner = ffi::open_process_query(pid).map_err(map_error)?;
        match ffi::process_liveness(&inner) {
            Ok(true) => Ok(Self { inner, pid }),
            Ok(false) => Err(IdentityError::Absent),
            Err(err) => Err(IdentityError::Win32(proc_error_code(err))),
        }
    }

    pub fn identity(&self) -> Result<ProcessIdentity, IdentityError> {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::ProcMeta);
        Ok(ProcessIdentity {
            pid: self.pid,
            process_creation: ffi::creation_key_of(&self.inner).map_err(map_error)?,
            user_sid: ffi::user_sid_of(&self.inner).map_err(map_error)?,
            session_id: ffi::session_of_pid(self.pid).map_err(map_error)?,
            exe_path: ffi::image_path_of(&self.inner).map_err(map_error)?,
        })
    }

    pub fn integrity(&self) -> Result<u32, IdentityError> {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::ProcMeta);
        ffi::integrity_rid_of(&self.inner).map_err(map_error)
    }

    /// Fail-closed write guard: an unreadable exit code counts as alive,
    /// never as death, so cleanup never skips a possibly-live target. The
    /// 259 caveat is documented on [`ffi::process_liveness`]; guards pair
    /// this with live HWND/PID verification.
    pub fn is_alive(&self) -> bool {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::ProcMeta);
        ffi::process_liveness(&self.inner).unwrap_or(true)
    }

    /// Strict liveness read: errors propagate, so death proofs never treat
    /// an unreadable exit code as dead or alive.
    pub fn liveness(&self) -> Result<bool, IdentityError> {
        let _cost_span =
            crate::tiling_sys::trace::cost_span(crate::tiling_sys::trace::CostBucket::ProcMeta);
        ffi::process_liveness(&self.inner).map_err(map_error)
    }
}

/// Open the privileged lifecycle handle using `held`'s existing query handle
/// as the PID pin. Absence and creation mismatch are distinct errors so
/// callers can treat both as gone; every check is read back inside
/// `ffi::open_own_lifecycle`.
pub fn open_own_lifecycle(
    held: &HeldProcess,
    creation: &str,
    terminate: bool,
) -> Result<OwnProcessHandle, IdentityError> {
    match ffi::open_own_lifecycle(&held.inner, creation, terminate) {
        Ok(handle) => Ok(handle),
        Err(OwnOpenError::Absent) => Err(IdentityError::Absent),
        Err(OwnOpenError::CreationMismatch) => Err(IdentityError::CreationMismatch),
        Err(OwnOpenError::NotOwn(what)) => Err(IdentityError::NotOwn(what)),
        Err(OwnOpenError::AccessDenied) => Err(IdentityError::AccessDenied),
        Err(OwnOpenError::Win32(code)) => Err(IdentityError::Win32(code)),
    }
}

pub fn current_exe_path() -> Result<String, IdentityError> {
    ffi::current_image_path().map_err(map_error)
}
