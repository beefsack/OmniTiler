//! Process, token, and known-folder primitives backing `native.rs`.
//!
//! Handles are RAII-owned here (`ProcessHandle`, `OwnProcessHandle`,
//! `TokenHandle`); token buffers, SID strings, and wide-string scratch never
//! leave this file. Errors mirror the previous mapping vocabulary so
//! `native.rs` keeps its exact public errors.

use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenSessionId, TokenUser,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetExitCodeProcess, GetProcessTimes,
    OpenProcess, OpenProcessToken, OpenThreadToken, PROCESS_NAME_WIN32, QueryFullProcessImageNameW,
    TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Windows, SHGetKnownFolderPath,
};
use windows_sys::core::GUID;
use windows_sys::core::PWSTR;

/// Process-query failure in the previous mapping vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcError {
    Absent,
    AccessDenied,
    Code(u32),
}

impl std::fmt::Display for ProcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("absent"),
            Self::AccessDenied => f.write_str("access-denied"),
            Self::Code(code) => write!(f, "win32-{code}"),
        }
    }
}

/// Owned process handle; closing is automatic and the raw value never
/// leaves this module.
pub struct ProcessHandle {
    raw: HANDLE,
    /// PID captured at open time; privileged opens reuse it so they can
    /// never verify one process and then open another.
    pid: u32,
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                CloseHandle(self.raw);
            }
        }
    }
}

struct TokenHandle {
    raw: HANDLE,
}

impl Drop for TokenHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                CloseHandle(self.raw);
            }
        }
    }
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

fn map_open_error(code: u32) -> ProcError {
    match code {
        5 => ProcError::AccessDenied,
        // OpenProcess reports a bad/nonexistent pid as invalid parameter.
        2 | 87 => ProcError::Absent,
        other => ProcError::Code(other),
    }
}

/// The only foreign-process open: query-limited access is hardcoded here,
/// so no caller can forward additional access bits.
pub fn open_process_query(pid: u32) -> Result<ProcessHandle, ProcError> {
    let raw = unsafe {
        OpenProcess(
            windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if raw.is_null() {
        return Err(map_open_error(last_error()));
    }
    Ok(ProcessHandle { raw, pid })
}

fn process_liveness_raw(raw: HANDLE) -> Result<bool, ProcError> {
    const STILL_ACTIVE: u32 = 259;
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(raw, &mut exit_code) };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        return Err(ProcError::Code(code));
    }
    Ok(exit_code == STILL_ACTIVE)
}

/// `GetExitCodeProcess` liveness read; query-limited process access is
/// sufficient.
///
/// Windows returns `STILL_ACTIVE` (259) both for a running process and for a
/// process that exited with status 259, so the two are indistinguishable.
/// Foreign-window write guards pair this with live HWND/PID verification
/// (Windows destroys a process's windows on exit); own-process lifecycles
/// target this binary, which never exits with 259.
pub fn process_liveness(handle: &ProcessHandle) -> Result<bool, ProcError> {
    process_liveness_raw(handle.raw)
}

/// Why an own-process lifecycle handle was not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnOpenError {
    /// The process is absent or already exited.
    Absent,
    /// A live process owns this PID, but its creation key is different (PID
    /// reuse after the expected owner exited).
    CreationMismatch,
    /// Verifiably live, but not this product's process (`self`, executable,
    /// user, session, or integrity).
    NotOwn(&'static str),
    AccessDenied,
    Win32(u32),
}

impl From<ProcError> for OwnOpenError {
    fn from(err: ProcError) -> Self {
        match err {
            ProcError::Absent => Self::Absent,
            ProcError::AccessDenied => Self::AccessDenied,
            ProcError::Code(code) => Self::Win32(code),
        }
    }
}

/// Privileged own-process lifecycle handle (synchronize access, plus
/// terminate access when requested). Only [`open_own_lifecycle`] constructs
/// this type, and the raw value never leaves this module.
pub struct OwnProcessHandle {
    raw: HANDLE,
}

impl Drop for OwnProcessHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                CloseHandle(self.raw);
            }
        }
    }
}

fn wait_signaled(raw: HANDLE, timeout_ms: u32) -> bool {
    const WAIT_OBJECT_0: u32 = 0;
    unsafe { WaitForSingleObject(raw, timeout_ms) == WAIT_OBJECT_0 }
}

/// Wait up to `timeout_ms` for `child` to exit, on the child's own
/// borrowed process handle. No PID lookup and no handle is opened,
/// closed, or consumed here: the caller keeps ownership and reaps
/// with `try_wait` afterwards. `true` only when the process signaled
/// (a process that already exited signals immediately, so an exit
/// before this wait is never missed).
pub fn wait_for_child_exit(child: &std::process::Child, timeout_ms: u32) -> bool {
    wait_signaled(child.as_handle().as_raw_handle(), timeout_ms)
}

impl OwnProcessHandle {
    /// Event-driven exit wait; `true` only when the process signaled.
    pub fn wait(&self, timeout_ms: u32) -> bool {
        wait_signaled(self.raw, timeout_ms)
    }

    pub fn terminate(&self) -> Result<(), ProcError> {
        let ok = unsafe { TerminateProcess(self.raw, 1) };
        if ok == 0 {
            let code = last_error();
            if code == 5 {
                return Err(ProcError::AccessDenied);
            }
            return Err(ProcError::Code(code));
        }
        Ok(())
    }
}

/// Read one identity fact from the held query handle. A read failure on an
/// already-exited target is absence, never a foreign-identity barrier.
fn own_query<T>(
    query: &ProcessHandle,
    read: impl FnOnce() -> Result<T, ProcError>,
) -> Result<T, OwnOpenError> {
    match read() {
        Ok(value) => Ok(value),
        Err(err) => match process_liveness_raw(query.raw) {
            Ok(false) => Err(OwnOpenError::Absent),
            _ => Err(err.into()),
        },
    }
}

/// Open a privileged lifecycle handle to this product's own process, using
/// the caller's existing query-limited handle as the pin.
///
/// The expected `creation` key binds the exact owner lifetime. The query
/// handle stays open across the privileged open and the creation-key recheck,
/// so Windows cannot recycle the PID into a foreign process during that
/// window. Every identity check reads back from that held handle (never from
/// caller assertions): same executable, user SID, session, and medium
/// integrity, and never this process itself. An exited target is
/// [`OwnOpenError::Absent`], distinct from a live PID reuse
/// ([`OwnOpenError::CreationMismatch`]).
pub fn open_own_lifecycle(
    query: &ProcessHandle,
    creation: &str,
    terminate: bool,
) -> Result<OwnProcessHandle, OwnOpenError> {
    if query.pid == current_process_id() {
        return Err(OwnOpenError::NotOwn("self"));
    }
    if !process_liveness_raw(query.raw)? {
        return Err(OwnOpenError::Absent);
    }
    if own_query(query, || creation_key_of(query))? != creation {
        return Err(OwnOpenError::CreationMismatch);
    }
    let exe = own_query(query, || image_path_of(query))?;
    if !crate::lifecycle::exe_paths_equal(&exe, &current_image_path()?) {
        return Err(OwnOpenError::NotOwn("executable"));
    }
    if own_query(query, || user_sid_of(query))? != user_sid_current()? {
        return Err(OwnOpenError::NotOwn("user"));
    }
    if own_query(query, || session_of_pid(query.pid))? != session_of_pid(current_process_id())? {
        return Err(OwnOpenError::NotOwn("session"));
    }
    let rid = own_query(query, || integrity_rid_of(query))?;
    if !crate::lifecycle::is_medium_rid(rid) {
        return Err(OwnOpenError::NotOwn("integrity"));
    }
    if !process_liveness_raw(query.raw)? {
        return Err(OwnOpenError::Absent);
    }
    // Privileged access is two fixed constant expressions; nothing forwards
    // an access mask. The caller's query handle stays alive across both
    // opens and the recheck below.
    let raw = if terminate {
        unsafe {
            OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION
                    | windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE
                    | windows_sys::Win32::System::Threading::PROCESS_TERMINATE,
                0,
                query.pid,
            )
        }
    } else {
        unsafe {
            OpenProcess(
                windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION
                    | windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                0,
                query.pid,
            )
        }
    };
    if raw.is_null() {
        return Err(map_open_error(last_error()).into());
    }
    let own = OwnProcessHandle { raw };
    // Defense in depth: the privileged handle must still be the same process
    // lifetime (GetProcessTimes needs the query right included above). An
    // exit observed here is absence, not a foreign-identity barrier.
    if creation_key_raw(own.raw)? != creation {
        return Err(OwnOpenError::CreationMismatch);
    }
    if !process_liveness_raw(own.raw)? {
        return Err(OwnOpenError::Absent);
    }
    Ok(own)
}

pub fn current_process_id() -> u32 {
    unsafe { GetCurrentProcessId() }
}

fn open_process_token_raw(process: HANDLE) -> Result<TokenHandle, ProcError> {
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        return Err(ProcError::Code(code));
    }
    Ok(TokenHandle { raw: token })
}

fn token_bytes(token: &TokenHandle, class: i32) -> Result<Vec<u8>, ProcError> {
    let mut needed: u32 = 0;
    unsafe {
        GetTokenInformation(token.raw, class, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(ProcError::Code(last_error()));
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned: u32 = 0;
    let ok = unsafe {
        GetTokenInformation(
            token.raw,
            class,
            buf.as_mut_ptr().cast(),
            needed,
            &mut returned,
        )
    };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        return Err(ProcError::Code(code));
    }
    Ok(buf)
}

fn wide_len(ptr: PWSTR) -> usize {
    let mut len = 0;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
    }
    len
}

fn sid_to_string(sid: *mut std::ffi::c_void) -> Result<String, ProcError> {
    let mut out: PWSTR = std::ptr::null_mut();
    let ok = unsafe { ConvertSidToStringSidW(sid, &mut out) };
    if ok == 0 || out.is_null() {
        return Err(ProcError::Code(last_error()));
    }
    let len = wide_len(out);
    let text = unsafe { std::slice::from_raw_parts(out, len) };
    let sid = String::from_utf16_lossy(text);
    unsafe {
        LocalFree(out.cast());
    }
    Ok(sid)
}

fn user_sid_of_token(token: &TokenHandle) -> Result<String, ProcError> {
    let buf = token_bytes(token, TokenUser)?;
    if buf.len() < std::mem::size_of::<TOKEN_USER>() {
        return Err(ProcError::Code(24));
    }
    let user = unsafe { buf.as_ptr().cast::<TOKEN_USER>().read_unaligned() };
    sid_to_string(user.User.Sid)
}

pub fn user_sid_of(handle: &ProcessHandle) -> Result<String, ProcError> {
    let token = open_process_token_raw(handle.raw)?;
    user_sid_of_token(&token)
}

/// Current-process user SID via the current-process token (no `OpenProcess`
/// on self), mirroring [`integrity_rid_current`].
pub fn user_sid_current() -> Result<String, ProcError> {
    let token = open_current_process_token().map_err(ProcError::Code)?;
    user_sid_of_token(&token)
}

/// Open the calling thread's token. After a successful named-pipe client
/// impersonation this is the client's token; callers must only use it
/// between impersonation and revert. Token buffers never leave this file.
fn open_current_thread_token() -> Result<TokenHandle, ProcError> {
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 0, &mut token) };
    if ok == 0 || token.is_null() {
        return Err(ProcError::Code(last_error()));
    }
    Ok(TokenHandle { raw: token })
}

/// User SID of the calling thread's (possibly impersonated) token.
pub(super) fn user_sid_of_current_thread() -> Result<String, ProcError> {
    let token = open_current_thread_token()?;
    user_sid_of_token(&token)
}

/// Session id of the calling thread's (possibly impersonated) token.
pub(super) fn session_of_current_thread() -> Result<u32, ProcError> {
    let token = open_current_thread_token()?;
    let buf = token_bytes(&token, TokenSessionId)?;
    let bytes: [u8; 4] = buf
        .get(..4)
        .and_then(|head| head.try_into().ok())
        .ok_or(ProcError::Code(24))?;
    Ok(u32::from_ne_bytes(bytes))
}

pub fn integrity_rid_of(handle: &ProcessHandle) -> Result<u32, ProcError> {
    let token = open_process_token_raw(handle.raw)?;
    integrity_rid_of_token(&token)
}

fn integrity_rid_of_token(token: &TokenHandle) -> Result<u32, ProcError> {
    let buf = token_bytes(token, TokenIntegrityLevel)?;
    if buf.len() < std::mem::size_of::<TOKEN_MANDATORY_LABEL>() {
        return Err(ProcError::Code(24));
    }
    let label = unsafe {
        buf.as_ptr()
            .cast::<TOKEN_MANDATORY_LABEL>()
            .read_unaligned()
    };
    let sid = label.Label.Sid;
    if sid.is_null() {
        return Err(ProcError::Code(87));
    }
    let count = unsafe { *GetSidSubAuthorityCount(sid) };
    if count == 0 {
        return Err(ProcError::Code(87));
    }
    let rid = unsafe { *GetSidSubAuthority(sid, u32::from(count) - 1) };
    Ok(rid)
}

/// Current-process integrity level; open failures report the raw code
/// (no access-denied special case, as before).
pub fn integrity_rid_current() -> Result<u32, ProcError> {
    let token = open_current_process_token().map_err(ProcError::Code)?;
    integrity_rid_of_token(&token)
}

/// Current-process token; open failures report the raw code.
fn open_current_process_token() -> Result<TokenHandle, u32> {
    let mut token: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(TokenHandle { raw: token })
}

fn creation_key_raw(raw: HANDLE) -> Result<String, ProcError> {
    let mut creation = std::mem::MaybeUninit::zeroed();
    let mut exit = std::mem::MaybeUninit::zeroed();
    let mut kernel = std::mem::MaybeUninit::zeroed();
    let mut user = std::mem::MaybeUninit::zeroed();
    let ok = unsafe {
        GetProcessTimes(
            raw,
            creation.as_mut_ptr(),
            exit.as_mut_ptr(),
            kernel.as_mut_ptr(),
            user.as_mut_ptr(),
        )
    };
    if ok == 0 {
        return Err(ProcError::Code(last_error()));
    }
    let creation = unsafe { creation.assume_init() };
    let combined = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    Ok(format!("{combined:016x}"))
}

pub fn creation_key_of(handle: &ProcessHandle) -> Result<String, ProcError> {
    creation_key_raw(handle.raw)
}

pub fn image_path_of(handle: &ProcessHandle) -> Result<String, ProcError> {
    let mut buf = vec![0u16; 32_768];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle.raw, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size)
    };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        return Err(ProcError::Code(code));
    }
    Ok(String::from_utf16_lossy(&buf[..size as usize]))
}

pub fn current_image_path() -> Result<String, ProcError> {
    let mut buf = vec![0u16; 32_768];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            GetCurrentProcess(),
            PROCESS_NAME_WIN32,
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        return Err(ProcError::Code(code));
    }
    Ok(String::from_utf16_lossy(&buf[..size as usize]))
}

pub fn session_of_pid(pid: u32) -> Result<u32, ProcError> {
    let mut session: u32 = 0;
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
    if ok == 0 {
        let code = last_error();
        if code == 5 {
            return Err(ProcError::AccessDenied);
        }
        // Nonexistent pid surfaces as invalid parameter here as well.
        if code == 87 {
            return Err(ProcError::Absent);
        }
        return Err(ProcError::Code(code));
    }
    Ok(session)
}

pub fn local_app_data_dir() -> Result<PathBuf, ProcError> {
    known_folder_path(&FOLDERID_LocalAppData)
}

/// Trusted system Windows directory (`FOLDERID_Windows` known folder, never
/// the `WINDIR` environment value): the authority for the expected system
/// shell executable path. Fails closed like every other query here.
pub fn windows_directory() -> Option<PathBuf> {
    known_folder_path(&FOLDERID_Windows).ok()
}

fn known_folder_path(id: *const GUID) -> Result<PathBuf, ProcError> {
    let mut out: PWSTR = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut out) };
    if hr != 0 || out.is_null() {
        return Err(ProcError::Code(hr as u32));
    }
    let len = wide_len(out);
    let text = unsafe { std::slice::from_raw_parts(out, len) };
    let base = std::ffi::OsString::from_wide(text);
    unsafe {
        CoTaskMemFree(out.cast());
    }
    Ok(PathBuf::from(base))
}
