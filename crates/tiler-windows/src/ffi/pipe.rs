//! Windows named-pipe handles for the daemon control transport.
//!
//! Sole `unsafe` owner for pipe creation, overlapped I/O, and connected-peer
//! identity in this crate. Safe callers pass one [`PipeStop`] per connection
//! (or one per server) and plain buffers; raw handles, overlapped structs,
//! security descriptors, and impersonation never leave this file. Every
//! fallible step returns the OS error; identity reads fail closed.
//!
//! Owner semantics mirror `tiler-live-fixture/src/pipe_win.rs`: the DACL
//! names the literal current-user SID plus `SYSTEM`, never the `OW`
//! (Owner Rights) pseudo-SID, with the descriptor owner field set to the
//! same SID and a protected DACL. Remote clients are rejected
//! (`PIPE_REJECT_REMOTE_CLIENTS`), so only local clients can connect.
//!
//! All pipe I/O is overlapped and waits on `[operation event, stop
//! events…]`: signalling any listed stop event (from any thread) cancels
//! the pending operation and reaps it before returning, so a blocked
//! accept/read/write is always stoppable without closing a handle under a
//! pending operation or polling. The multi-stop waits
//! ([`PipeHandle::read_chunk_until`], [`PipeHandle::write_all_until`]) let
//! a caller wait on a connection/server stop and a narrower stop (for
//! example one per-capture token) in the same kernel wait, with no
//! polling, timer, or capacity added. Callers must hold their
//! `Arc<PipeHandle>` across each call (the safe transport does);
//! cancelling reaps the operation before the caller's buffers and stack
//! overlapped become invalid.

use std::ffi::c_void;
use std::io;
use std::marker::PhantomData;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::rc::Rc;
use std::time::Instant;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{RevertToSelf, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeClientSessionId,
    GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, ImpersonateNamedPipeClient,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::process;

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

fn wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn io_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// Manual-reset stop event shared by one server or connection. Signalling
/// it wakes every overlapped wait using it; the signal is sticky, so late
/// operations on a stopped handle report `Stopped` instead of blocking.
pub struct PipeStop {
    handle: OwnedHandle,
}

impl PipeStop {
    pub fn new() -> io::Result<Self> {
        // SAFETY: unnamed manual-reset event initially nonsignaled; the
        // returned handle is owned by `OwnedHandle` on success.
        let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(raw) },
        })
    }

    /// Signal the stop event. Never blocks the caller on pipe I/O.
    pub fn signal(&self) {
        // SAFETY: `self.handle` is a live event for the receiver's lifetime.
        unsafe {
            SetEvent(self.raw());
        }
    }

    pub fn is_signaled(&self) -> bool {
        // SAFETY: scalar handle read; a zero timeout only probes.
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_handle().as_raw_handle()
    }
}

/// Owned absolute-format security descriptor: owner-only DACL.
/// Thread-confined like `named_mutex::Guard`: created, used, and dropped
/// on one thread (`!Send`/`!Sync` via `PhantomData<Rc<()>>`; no
/// `unsafe impl Send`/`Sync`, per the Rust unsafe guardrail).
pub struct PipeSecurity {
    sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR,
    _confined: PhantomData<Rc<()>>,
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: `sd` came from the converter and is freed exactly once here.
        unsafe {
            windows_sys::Win32::Foundation::LocalFree(self.sd.cast::<c_void>());
        }
    }
}

impl PipeSecurity {
    /// Descriptor with owner field = current user and protected DACL
    /// granting generic-all to exactly the current-user SID and `SYSTEM`.
    /// Everyone else is denied by omission; nothing is inherited. The SID
    /// string is used only to build the descriptor and never surfaces here.
    pub fn owner_only() -> io::Result<Self> {
        let sid = process::user_sid_current()
            .map_err(|_| io::Error::other("current user SID unavailable"))?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
        let wide = wide_nul(&sddl);
        // SAFETY: `wide` is NUL-terminated and lives for the call; `sd`/`len`
        // are valid out-slots. On success `sd` owns a heap blob transferred
        // to `Self` (freed in `Drop`); on failure nothing is owned.
        unsafe {
            let mut sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let mut len: u32 = 0;
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                &mut len,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if sd.is_null() {
                return Err(io::Error::other("security descriptor list unavailable"));
            }
            Ok(Self {
                sd,
                _confined: PhantomData,
            })
        }
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd,
            bInheritHandle: 0,
        }
    }
}

/// Outcome of one overlapped pipe read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeRead {
    Bytes(usize),
    Eof,
    Stopped,
}

/// Outcome of one overlapped pipe write loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeWrite {
    Done,
    Stopped,
}

/// Outcome of waiting for one client on a server instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeConnect {
    Connected,
    Stopped,
}

/// One owned pipe handle (server instance or client endpoint). Concurrent
/// reads and writes on the same handle are independent overlapped
/// operations; the handle itself is never closed under a pending operation
/// because every operation reaps its own completion before returning.
pub struct PipeHandle {
    handle: OwnedHandle,
}

enum Issue {
    Done(u32),
    Pending,
    Failed(u32),
}

enum Completion {
    Done(u32),
    Stopped,
    Failed(u32),
}

/// One manual-reset event owning an operation's completion signal.
struct OpEvent(OwnedHandle);

impl OpEvent {
    fn new() -> io::Result<Self> {
        // SAFETY: unnamed manual-reset event initially nonsignaled.
        let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(raw) }))
    }

    fn raw(&self) -> HANDLE {
        self.0.as_handle().as_raw_handle()
    }
}

fn issue(ok: i32, transferred: u32) -> Issue {
    if ok != 0 {
        Issue::Done(transferred)
    } else {
        // SAFETY: thread-local last-error read; no pointer arguments.
        let code = unsafe { GetLastError() };
        if code == ERROR_IO_PENDING {
            Issue::Pending
        } else {
            Issue::Failed(code)
        }
    }
}

/// Wait for one pending operation or any of the stop events. On stop (or
/// wait failure) the operation is cancelled and reaped, so the caller's
/// stack overlapped and buffers are safe to drop on every return path.
/// The operation event is handle 0, so a completion that races a stop
/// wins over the stop.
fn complete_multi(
    handle: HANDLE,
    overlapped: *const OVERLAPPED,
    event: &OpEvent,
    stops: &[&PipeStop],
) -> Completion {
    complete_multi_until(handle, overlapped, event, stops, None)
}

/// [`complete_multi`] with an absolute deadline: the wait itself is
/// timed (`WAIT_TIMEOUT` on the kernel wait, no polling), and an
/// expired deadline cancels and reaps the operation exactly like a
/// signaled stop, reporting [`Completion::Stopped`].
fn complete_multi_until(
    handle: HANDLE,
    overlapped: *const OVERLAPPED,
    event: &OpEvent,
    stops: &[&PipeStop],
    deadline: Option<Instant>,
) -> Completion {
    // `WaitForMultipleObjects` accepts at most 64 handles; the stack
    // buffer covers that ceiling, so no allocation is needed on the wait
    // path (every caller here lists at most three stops).
    let mut handles: [HANDLE; 64] = [std::ptr::null_mut(); 64];
    handles[0] = event.raw();
    debug_assert!(
        stops.len() < handles.len(),
        "stop list exceeds wait ceiling"
    );
    let listed = stops.len().min(handles.len() - 1);
    for (slot, stop) in handles[1..=listed].iter_mut().zip(stops.iter()) {
        *slot = stop.raw();
    }
    let count = listed as u32 + 1;
    let timeout_ms = match deadline {
        None => u32::MAX,
        Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
            // Ceil so a sub-millisecond remainder still waits once
            // instead of reporting an already-expired deadline.
            Some(remaining) => remaining
                .as_millis()
                .saturating_add(1)
                .min(u128::from(u32::MAX - 1)) as u32,
            None => 0,
        },
    };
    // SAFETY: `handles` holds `count` live events for the wait;
    // `overlapped` points at the caller's live overlapped struct for
    // this operation.
    let waited = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, timeout_ms) };
    // Deadline expiry and a signaled stop take the same path.
    if waited == WAIT_TIMEOUT || (WAIT_OBJECT_0 + 1..WAIT_OBJECT_0 + count).contains(&waited) {
        // SAFETY: cancelling our own pending operation; reaped just below
        // before the overlapped struct goes out of scope.
        unsafe {
            CancelIoEx(handle, overlapped);
        }
        reap(handle, overlapped);
        return Completion::Stopped;
    }
    if waited != WAIT_OBJECT_0 {
        // SAFETY: as above; never abandon a pending operation.
        unsafe {
            CancelIoEx(handle, overlapped);
        }
        reap(handle, overlapped);
        // SAFETY: thread-local last-error read.
        let code = unsafe { GetLastError() };
        return Completion::Failed(if code == 0 { 6 } else { code });
    }
    let mut transferred: u32 = 0;
    // SAFETY: the event signaled completion; `transferred` is a valid
    // out-slot and the overlapped struct is live.
    let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
    if ok == 0 {
        // SAFETY: thread-local last-error read.
        Completion::Failed(unsafe { GetLastError() })
    } else {
        Completion::Done(transferred)
    }
}

fn reap(handle: HANDLE, overlapped: *const OVERLAPPED) {
    let mut transferred: u32 = 0;
    // SAFETY: waits for the (cancelled) operation to finish so its
    // completion cannot touch the caller's overlapped struct afterwards.
    unsafe {
        GetOverlappedResult(handle, overlapped, &mut transferred, 1);
    }
}

fn overlapped_for(event: &OpEvent) -> OVERLAPPED {
    OVERLAPPED {
        hEvent: event.raw(),
        ..OVERLAPPED::default()
    }
}

fn is_eof_code(code: u32) -> bool {
    // 233 is ERROR_PIPE_NOT_CONNECTED, folded in here because a peer that
    // vanishes mid-operation reports either code depending on timing.
    code == ERROR_BROKEN_PIPE || code == ERROR_NO_DATA || code == 233
}

impl PipeHandle {
    fn raw(&self) -> HANDLE {
        self.handle.as_handle().as_raw_handle()
    }

    /// Wait (stoppably) for one client to connect to this server instance.
    pub fn connect(&self, stop: &PipeStop) -> io::Result<PipeConnect> {
        if stop.is_signaled() {
            return Ok(PipeConnect::Stopped);
        }
        let event = OpEvent::new()?;
        let mut overlapped = overlapped_for(&event);
        // SAFETY: a live instance handle and a live overlapped struct whose
        // event is owned here; completion is reaped on every path below.
        let ok = unsafe { ConnectNamedPipe(self.raw(), &mut overlapped) };
        match issue(ok, 0) {
            Issue::Done(_) => Ok(PipeConnect::Connected),
            Issue::Failed(code) if code == ERROR_PIPE_CONNECTED => Ok(PipeConnect::Connected),
            Issue::Failed(code) => Err(io_error(code)),
            Issue::Pending => match complete_multi(self.raw(), &overlapped, &event, &[stop]) {
                Completion::Done(_) => Ok(PipeConnect::Connected),
                Completion::Stopped => Ok(PipeConnect::Stopped),
                Completion::Failed(code) if code == ERROR_PIPE_CONNECTED => {
                    Ok(PipeConnect::Connected)
                }
                Completion::Failed(code) => Err(io_error(code)),
            },
        }
    }

    /// Read one chunk (at most `buf.len()` bytes) waiting on the single
    /// `stop` event; see [`PipeHandle::read_chunk_until`].
    pub fn read_chunk(&self, buf: &mut [u8], stop: &PipeStop) -> io::Result<PipeRead> {
        self.read_chunk_until(buf, &[stop])
    }

    /// Read one chunk (at most `buf.len()` bytes). `Eof` is a clean peer
    /// close; `Stopped` means any listed stop was signaled and any
    /// partial chunk was discarded by the kernel cancel, never
    /// delivered. At most 63 stops may be listed (the
    /// `WaitForMultipleObjects` ceiling); naming more is an error before
    /// anything is submitted.
    pub fn read_chunk_until(&self, buf: &mut [u8], stops: &[&PipeStop]) -> io::Result<PipeRead> {
        if buf.is_empty() {
            return Ok(PipeRead::Bytes(0));
        }
        if stops.len() >= 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many pipe stop events",
            ));
        }
        if stops.iter().any(|stop| stop.is_signaled()) {
            return Ok(PipeRead::Stopped);
        }
        let event = OpEvent::new()?;
        let mut overlapped = overlapped_for(&event);
        let mut transferred: u32 = 0;
        // SAFETY: `buf` is live and writable for the call; the overlapped
        // event is owned here and completion is reaped on every path.
        let ok = unsafe {
            ReadFile(
                self.raw(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut transferred,
                &mut overlapped,
            )
        };
        match issue(ok, transferred) {
            Issue::Done(0) => Ok(PipeRead::Eof),
            Issue::Done(n) => Ok(PipeRead::Bytes(n as usize)),
            Issue::Failed(code) if is_eof_code(code) => Ok(PipeRead::Eof),
            Issue::Failed(code) => Err(io_error(code)),
            Issue::Pending => match complete_multi(self.raw(), &overlapped, &event, stops) {
                Completion::Done(0) => Ok(PipeRead::Eof),
                Completion::Done(n) => Ok(PipeRead::Bytes(n as usize)),
                Completion::Stopped => Ok(PipeRead::Stopped),
                Completion::Failed(code) if is_eof_code(code) => Ok(PipeRead::Eof),
                Completion::Failed(code) => Err(io_error(code)),
            },
        }
    }

    /// Write all of `data` waiting on the single `stop` event; see
    /// [`PipeHandle::write_all_until`].
    pub fn write_all(&self, data: &[u8], stop: &PipeStop) -> io::Result<PipeWrite> {
        self.write_all_until(data, &[stop])
    }

    /// Write all of `data`, looping over partial overlapped writes and
    /// waiting on the operation plus every listed stop. `Stopped` means
    /// a listed stop was signaled before all bytes were written: the
    /// pending chunk was cancelled and reaped, but bytes already
    /// transferred (an earlier chunk, or part of the cancelled chunk
    /// that reached the peer before the cancel took effect) cannot be
    /// retracted, so a caller framing records must treat `Stopped` from
    /// a submitted write as a possibly-partial frame. At most 63 stops
    /// may be listed; naming more is an error before anything is
    /// submitted.
    pub fn write_all_until(&self, data: &[u8], stops: &[&PipeStop]) -> io::Result<PipeWrite> {
        self.write_all_until_inner(data, stops, None)
    }

    /// [`Self::write_all_until`] bounded by an absolute deadline
    /// propagated from the caller: each chunk's overlapped wait times
    /// out at the deadline (kernel wait, no polling) and reports
    /// `Stopped` with the pending chunk cancelled and reaped, exactly
    /// like a signaled stop, so a peer that stops reading cannot park
    /// the writer past the deadline. Bytes already transferred cannot
    /// be retracted, so `Stopped` still means possibly-partial.
    pub fn write_all_until_deadline(
        &self,
        data: &[u8],
        stops: &[&PipeStop],
        deadline: Instant,
    ) -> io::Result<PipeWrite> {
        self.write_all_until_inner(data, stops, Some(deadline))
    }

    fn write_all_until_inner(
        &self,
        data: &[u8],
        stops: &[&PipeStop],
        deadline: Option<Instant>,
    ) -> io::Result<PipeWrite> {
        if stops.len() >= 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many pipe stop events",
            ));
        }
        let mut written: usize = 0;
        while written < data.len() {
            if stops.iter().any(|stop| stop.is_signaled()) {
                return Ok(PipeWrite::Stopped);
            }
            if deadline.is_some_and(|deadline| deadline <= Instant::now()) {
                return Ok(PipeWrite::Stopped);
            }
            let event = OpEvent::new()?;
            let mut overlapped = overlapped_for(&event);
            let mut transferred: u32 = 0;
            let chunk = &data[written..];
            // SAFETY: `chunk` is live and readable for the call; completion
            // is reaped on every path before `chunk` can move on.
            let ok = unsafe {
                WriteFile(
                    self.raw(),
                    chunk.as_ptr(),
                    chunk.len() as u32,
                    &mut transferred,
                    &mut overlapped,
                )
            };
            match issue(ok, transferred) {
                Issue::Done(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "pipe write transferred zero bytes",
                    ));
                }
                Issue::Done(n) => written += n as usize,
                Issue::Failed(code) => return Err(io_error(code)),
                Issue::Pending => {
                    match complete_multi_until(self.raw(), &overlapped, &event, stops, deadline) {
                        Completion::Done(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::WriteZero,
                                "pipe write transferred zero bytes",
                            ));
                        }
                        Completion::Done(n) => written += n as usize,
                        Completion::Stopped => return Ok(PipeWrite::Stopped),
                        Completion::Failed(code) => return Err(io_error(code)),
                    }
                }
            }
        }
        Ok(PipeWrite::Done)
    }

    /// Process id of the connected client, from the pipe itself (never a
    /// caller-supplied value or a process scan).
    pub fn client_process_id(&self) -> io::Result<u32> {
        let mut pid: u32 = 0;
        // SAFETY: `pid` is a valid out-slot for a live connected handle.
        let ok = unsafe { GetNamedPipeClientProcessId(self.raw(), &mut pid) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            return Err(io::Error::other("connected client has no process id"));
        }
        Ok(pid)
    }

    /// Session id of the connected client, from the pipe itself.
    pub fn client_session_id(&self) -> io::Result<u32> {
        let mut session: u32 = 0;
        // SAFETY: `session` is a valid out-slot for a live connected handle.
        let ok = unsafe { GetNamedPipeClientSessionId(self.raw(), &mut session) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(session)
    }

    /// Process id of the server holding this client handle, from the pipe.
    pub fn server_process_id(&self) -> io::Result<u32> {
        let mut pid: u32 = 0;
        // SAFETY: `pid` is a valid out-slot for a live connected handle.
        let ok = unsafe { GetNamedPipeServerProcessId(self.raw(), &mut pid) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 {
            return Err(io::Error::other("connected server has no process id"));
        }
        Ok(pid)
    }

    /// Session id of the connected server, from the pipe itself.
    pub fn server_session_id(&self) -> io::Result<u32> {
        let mut session: u32 = 0;
        // SAFETY: `session` is a valid out-slot for a live connected handle.
        let ok = unsafe { GetNamedPipeServerSessionId(self.raw(), &mut session) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(session)
    }

    /// `(user SID, session)` of the connected client, read from the
    /// impersonated client token bound to this connection. The thread is
    /// reverted on every path; the SID string is returned only for the
    /// caller's in-memory comparison and is never logged by this layer.
    pub fn impersonated_client_identity(&self) -> io::Result<(String, u32)> {
        // SAFETY: `self` is a live connected server handle. Impersonation
        // is per-thread and reverted below on every path.
        let ok = unsafe { ImpersonateNamedPipeClient(self.raw()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (
            process::user_sid_of_current_thread(),
            process::session_of_current_thread(),
        );
        // SAFETY: reverting our own impersonation; a failure leaves the
        // thread impersonated, so it is reported as an error and the
        // caller must drop the connection (its thread exits right after).
        let reverted = unsafe { RevertToSelf() };
        if reverted == 0 {
            return Err(io::Error::other("client impersonation revert failed"));
        }
        match result {
            (Ok(sid), Ok(session)) => Ok((sid, session)),
            (Err(e), _) => Err(io::Error::other(format!(
                "impersonated client SID unavailable ({e})"
            ))),
            (_, Err(e)) => Err(io::Error::other(format!(
                "impersonated client session unavailable ({e})"
            ))),
        }
    }
}

/// Create one server pipe instance with the owner-only descriptor.
///
/// `first` selects `FILE_FLAG_FIRST_PIPE_INSTANCE`: the very first create
/// fails when another server already holds the name (exclusive bind);
/// later instances for concurrent clients omit it. Byte mode, local-only
/// (`PIPE_REJECT_REMOTE_CLIENTS`), overlapped.
pub fn create_server_instance(
    pipe_name: &str,
    first: bool,
    security: &PipeSecurity,
) -> io::Result<PipeHandle> {
    let wide = wide_nul(pipe_name);
    let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let attrs = security.attributes();
    // SAFETY: `wide` is NUL-terminated and lives for the call; `attrs`
    // points at a valid `SECURITY_ATTRIBUTES` whose descriptor outlives
    // the call (the kernel copies it during creation).
    let raw = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            open_mode,
            pipe_mode,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            &attrs,
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(PipeHandle {
        handle: unsafe { OwnedHandle::from_raw_handle(raw) },
    })
}

/// Open one client endpoint. Overlapped, duplex. The raw OS error is
/// preserved (`ERROR_FILE_NOT_FOUND` / `ERROR_PIPE_BUSY` included) so the
/// caller can bound retries with [`wait_for_pipe`].
pub fn connect_pipe_client(pipe_name: &str) -> io::Result<PipeHandle> {
    let wide = wide_nul(pipe_name);
    // SAFETY: `wide` is NUL-terminated and lives for the call.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(PipeHandle {
        handle: unsafe { OwnedHandle::from_raw_handle(raw) },
    })
}

/// Block (kernel wait, no polling) until a pipe instance is available or
/// `timeout_ms` passes. Used to bound client connects.
pub fn wait_for_pipe(pipe_name: &str, timeout_ms: u32) -> io::Result<()> {
    let wide = wide_nul(pipe_name);
    // SAFETY: `wide` is NUL-terminated and lives for the call.
    unsafe {
        if WaitNamedPipeW(wide.as_ptr(), timeout_ms) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
