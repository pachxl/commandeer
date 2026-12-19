//! Windows named-mutex/named-pipe implementation for single-instance
//! acquisition and authenticated same-user forwarding.

use std::ffi::c_void;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, bounded};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA,
    ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, HLOCAL, LocalFree, SetLastError, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows::core::{PCWSTR, PWSTR};

use super::InstanceError;
use super::wire::{IPC_HEADER_BYTES, IPC_MAGIC, MAX_IPC_PAYLOAD_BYTES, decode_frame, encode_frame};
use crate::identity::{InstanceNames, ProfileIdentity, instance_names, namespace_key};
use crate::intent::ActivationIntent;

const PIPE_BUFFER_BYTES: u32 = 4096;
const MAX_PENDING_INTENTS: usize = 64;
const SERVER_READ_TIMEOUT_MS: u64 = 1500;
const SERVER_ACK_TIMEOUT_MS: u64 = 1000;
const SERVER_RECEIPT_TIMEOUT_MS: u64 = 500;
const CLIENT_CONNECT_TIMEOUT_MS: u64 = 2000;
const CLIENT_PIPE_APPEAR_GRACE_MS: u64 = 200;
const CLIENT_IO_TIMEOUT_MS: u64 = 2000;
const CLIENT_RECEIPT_TIMEOUT_MS: u64 = 500;

const ACK_ACCEPTED: u8 = 0;
const ACK_REJECTED: u8 = 1;
const ACK_STARTING: u8 = 2;

pub(crate) enum AcquireOutcome {
    Primary(Backend),
    Secondary(Forwarder),
}

#[derive(Clone)]
struct UserScope {
    sid: String,
    session_id: u32,
    scope_key: String,
}

#[derive(Clone)]
struct Endpoint {
    identity: ProfileIdentity,
    scope: UserScope,
    names: InstanceNames,
}

impl Endpoint {
    fn for_identity(identity: &ProfileIdentity) -> Result<Self, InstanceError> {
        let scope = current_user_scope()?;
        let names = instance_names(identity, &scope.scope_key)?;
        Ok(Self {
            identity: identity.clone(),
            scope,
            names,
        })
    }
}

pub(crate) struct Backend {
    endpoint: Endpoint,
    _mutex: OwnedHandle,
    stop_event: OwnedHandle,
    ready: Arc<AtomicBool>,
    receiver: Receiver<ActivationIntent>,
    thread: Option<JoinHandle<()>>,
}

impl Backend {
    pub(crate) fn mark_ready(&self) {
        self.ready.store(true, Ordering::Release);
    }

    pub(crate) fn identity(&self) -> &ProfileIdentity {
        &self.endpoint.identity
    }

    pub(crate) fn pipe_name(&self) -> &str {
        &self.endpoint.names.pipe_name
    }

    pub(crate) fn try_recv(&self) -> Option<ActivationIntent> {
        self.receiver.try_recv().ok()
    }

    pub(crate) fn drain(&self) -> Vec<ActivationIntent> {
        let mut intents = Vec::new();
        while let Ok(intent) = self.receiver.try_recv() {
            intents.push(intent);
        }
        intents
    }

    pub(crate) fn receiver(&self) -> &Receiver<ActivationIntent> {
        &self.receiver
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(self.stop_event.raw());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct Forwarder {
    endpoint: Endpoint,
}

impl Forwarder {
    pub(crate) fn identity(&self) -> &ProfileIdentity {
        &self.endpoint.identity
    }

    pub(crate) fn pipe_name(&self) -> &str {
        &self.endpoint.names.pipe_name
    }

    pub(crate) fn forward(&self, intent: &ActivationIntent) -> Result<(), InstanceError> {
        let frame = encode_frame(intent).map_err(InstanceError::InvalidFrame)?;
        let pipe = connect_client(&self.endpoint.names.pipe_name)?;
        let mut server_pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.raw(), &mut server_pid) }.is_err()
            || !process_matches_scope(server_pid, &self.endpoint.scope)
        {
            return Err(InstanceError::Rejected);
        }
        // Transfer the secondary's foreground right to the primary for every
        // activation, including screenshot capture, whose overlay needs focus.
        // A shell-started secondary can transfer it; background launches may
        // have no right to transfer, so this stays best-effort.
        let _ = unsafe { AllowSetForegroundWindow(server_pid) };

        let deadline = Instant::now() + Duration::from_millis(CLIENT_IO_TIMEOUT_MS);
        write_all_pipe(pipe.raw(), &frame, deadline, None, "WriteFile")
            .map_err(|failure| map_client_failure("WriteFile", failure))?;

        let mut ack = [0u8; 1];
        let deadline = Instant::now() + Duration::from_millis(CLIENT_IO_TIMEOUT_MS);
        read_exact_pipe(pipe.raw(), &mut ack, deadline, None, "ReadFile")
            .map_err(|failure| map_client_failure("ReadFile", failure))?;

        if !matches!(ack[0], ACK_ACCEPTED | ACK_REJECTED | ACK_STARTING) {
            return Err(InstanceError::InvalidData {
                operation: "ReadFile",
            });
        }

        // Best-effort receipt so the server does not discard the ack before it
        // is read; delivery success was already determined by the ack byte.
        let receipt_deadline = Instant::now() + Duration::from_millis(CLIENT_RECEIPT_TIMEOUT_MS);
        let _ = write_all_pipe(pipe.raw(), &[0u8], receipt_deadline, None, "WriteFile");

        match ack[0] {
            ACK_ACCEPTED => Ok(()),
            ACK_STARTING => Err(InstanceError::PrimaryStarting),
            _ => Err(InstanceError::Rejected),
        }
    }
}

pub(crate) fn acquire(
    identity: &ProfileIdentity,
    ready: bool,
) -> Result<AcquireOutcome, InstanceError> {
    let endpoint = Endpoint::for_identity(identity)?;
    let security = SecurityDescriptor::for_user(&endpoint.scope.sid)?;
    let attributes = security.attributes();
    let mutex_wide = to_wide(&endpoint.names.mutex_name)?;
    let pipe_wide = to_wide(&endpoint.names.pipe_name)?;

    unsafe {
        SetLastError(ERROR_SUCCESS);
    }
    let raw_mutex = unsafe { CreateMutexW(Some(&attributes), false, PCWSTR(mutex_wide.as_ptr())) }
        .map_err(|error| windows_error("CreateMutexW", &error))?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = OwnedHandle::from_raw(raw_mutex);
    if already_exists {
        drop(mutex);
        return Ok(AcquireOutcome::Secondary(Forwarder { endpoint }));
    }

    let stop_event = OwnedHandle::from_result(
        unsafe { CreateEventW(None, true, false, PCWSTR::null()) },
        "CreateEventW",
    )?;
    let raw_pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(pipe_wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            Some(&attributes),
        )
    };
    if raw_pipe.is_invalid() {
        let code = unsafe { GetLastError().0 };
        return Err(InstanceError::Os {
            operation: "CreateNamedPipeW",
            code,
        });
    }
    let pipe = OwnedHandle::from_raw(raw_pipe);

    // HANDLE is not Send in the windows crate; pass its bits into the listener
    // while the owning OwnedHandle keeps the event alive for Backend's drop.
    let stop_bits = stop_event.raw().0 as usize;
    let server_endpoint = endpoint.clone();
    let (sender, receiver) = bounded(MAX_PENDING_INTENTS);
    let ready = Arc::new(AtomicBool::new(ready));
    let listener_ready = ready.clone();
    let thread = thread::Builder::new()
        .name("commandeer-single-instance".to_owned())
        .spawn(move || {
            server_loop(
                pipe,
                HANDLE(stop_bits as *mut c_void),
                server_endpoint,
                listener_ready,
                sender,
            )
        })
        .map_err(|error| InstanceError::Thread {
            message: error.to_string(),
        })?;

    Ok(AcquireOutcome::Primary(Backend {
        endpoint,
        _mutex: mutex,
        stop_event,
        ready,
        receiver,
        thread: Some(thread),
    }))
}

fn server_loop(
    pipe: OwnedHandle,
    stop: HANDLE,
    endpoint: Endpoint,
    ready: Arc<AtomicBool>,
    sender: Sender<ActivationIntent>,
) {
    loop {
        if is_stopped(stop) {
            break;
        }
        match connect_server_pipe(pipe.raw(), stop) {
            Ok(()) => {
                serve_connection(pipe.raw(), stop, &endpoint, &ready, &sender);
                unsafe {
                    let _ = DisconnectNamedPipe(pipe.raw());
                }
            }
            Err(PipeFailure::Stopped) => break,
            Err(PipeFailure::Closed) => {
                let _ = unsafe { DisconnectNamedPipe(pipe.raw()) };
            }
            Err(_) => {
                // Fatal pipe/listener error: stop rather than spin. The mutex
                // remains held until the owning PrimaryInstance drops.
                break;
            }
        }
    }
}

fn serve_connection(
    pipe: HANDLE,
    stop: HANDLE,
    endpoint: &Endpoint,
    ready: &AtomicBool,
    sender: &Sender<ActivationIntent>,
) {
    if !client_matches_scope(pipe, &endpoint.scope) {
        return;
    }

    let deadline = Instant::now() + Duration::from_millis(SERVER_READ_TIMEOUT_MS);
    let mut header = [0u8; IPC_HEADER_BYTES];
    if read_exact_pipe(pipe, &mut header, deadline, Some(stop), "ReadFile").is_err() {
        return;
    }
    if header[..4] != IPC_MAGIC {
        send_response(pipe, stop, ACK_REJECTED);
        return;
    }
    let payload_len = u16::from_be_bytes([header[4], header[5]]) as usize;
    if payload_len > MAX_IPC_PAYLOAD_BYTES {
        send_response(pipe, stop, ACK_REJECTED);
        return;
    }
    let mut frame = Vec::with_capacity(IPC_HEADER_BYTES + payload_len);
    frame.extend_from_slice(&header);
    frame.resize(IPC_HEADER_BYTES + payload_len, 0);
    if read_exact_pipe(
        pipe,
        &mut frame[IPC_HEADER_BYTES..],
        deadline,
        Some(stop),
        "ReadFile",
    )
    .is_err()
    {
        return;
    }
    let intent = match decode_frame(&frame) {
        Ok(intent) => intent,
        Err(_) => {
            send_response(pipe, stop, ACK_REJECTED);
            return;
        }
    };
    if !ready.load(Ordering::Acquire) {
        send_response(pipe, stop, ACK_STARTING);
        return;
    }
    let advanced = sender.try_send(intent).is_ok();
    send_response(
        pipe,
        stop,
        if advanced { ACK_ACCEPTED } else { ACK_REJECTED },
    );
}

fn send_response(pipe: HANDLE, stop: HANDLE, ack: u8) {
    let deadline = Instant::now() + Duration::from_millis(SERVER_ACK_TIMEOUT_MS);
    if write_all_pipe(pipe, &[ack], deadline, Some(stop), "WriteFile").is_err() {
        return;
    }
    // Wait briefly for the client's receipt so DisconnectNamedPipe does not
    // discard the ack before the client reads it. A stalled/malicious client is
    // bounded by the receipt timeout and can never hold the listener forever.
    let receipt_deadline = Instant::now() + Duration::from_millis(SERVER_RECEIPT_TIMEOUT_MS);
    let mut receipt = [0u8; 1];
    let _ = read_exact_pipe(pipe, &mut receipt, receipt_deadline, Some(stop), "ReadFile");
}

fn client_matches_scope(pipe: HANDLE, scope: &UserScope) -> bool {
    let mut client_pid = 0u32;
    unsafe { GetNamedPipeClientProcessId(pipe, &mut client_pid) }.is_ok()
        && process_matches_scope(client_pid, scope)
}

fn process_matches_scope(pid: u32, scope: &UserScope) -> bool {
    pid != 0
        && process_session_id(pid).ok() == Some(scope.session_id)
        && process_user_sid(pid).is_ok_and(|sid| sid == scope.sid)
}

fn is_stopped(stop: HANDLE) -> bool {
    unsafe { WaitForSingleObject(stop, 0) == WAIT_OBJECT_0 }
}

fn connect_client(pipe_name: &str) -> Result<OwnedHandle, InstanceError> {
    let wide = to_wide(pipe_name)?;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(CLIENT_CONNECT_TIMEOUT_MS);
    loop {
        let result = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
                None,
            )
        };
        match result {
            Ok(handle) => return Ok(OwnedHandle::from_raw(handle)),
            Err(error) => {
                let code = win32_code(&error);
                if code == ERROR_PIPE_BUSY.0 {
                    let Some(remaining) = remaining_ms(deadline) else {
                        return Err(InstanceError::TimedOut {
                            operation: "connect",
                        });
                    };
                    let waited = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), remaining) };
                    if !waited.as_bool() {
                        let remaining_after = remaining_ms(deadline);
                        if remaining_after.is_none() {
                            return Err(InstanceError::TimedOut {
                                operation: "connect",
                            });
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    continue;
                }
                if code == ERROR_FILE_NOT_FOUND.0 {
                    // The primary creates its mutex before the pipe instance;
                    // a very early secondary launch can briefly observe the
                    // lock before the listener exists. Give that startup
                    // window a short bounded grace period, then report that no
                    // primary is reachable.
                    if started.elapsed() < Duration::from_millis(CLIENT_PIPE_APPEAR_GRACE_MS)
                        && remaining_ms(deadline).is_some()
                    {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    return Err(InstanceError::NoPrimaryInstance);
                }
                return Err(InstanceError::Os {
                    operation: "CreateFileW",
                    code,
                });
            }
        }
    }
}

fn current_user_scope() -> Result<UserScope, InstanceError> {
    let sid = user_sid_for_process(unsafe { GetCurrentProcess() })?;
    let session_id = process_session_id(std::process::id())?;
    let scope_key = scope_key_for(&sid, session_id);
    Ok(UserScope {
        sid,
        session_id,
        scope_key,
    })
}

fn scope_key_for(sid: &str, session_id: u32) -> String {
    namespace_key(&format!("{sid}:{session_id}"))
}

fn process_session_id(process_id: u32) -> Result<u32, InstanceError> {
    let mut session_id = 0u32;
    unsafe { ProcessIdToSessionId(process_id, &mut session_id) }
        .map_err(|error| windows_error("ProcessIdToSessionId", &error))?;
    Ok(session_id)
}

fn process_user_sid(process_id: u32) -> Result<String, InstanceError> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }
        .map_err(|error| windows_error("OpenProcess", &error))?;
    let process = OwnedHandle::from_raw(process);
    user_sid_for_process(process.raw())
}

fn user_sid_for_process(process: HANDLE) -> Result<String, InstanceError> {
    let mut token_raw = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token_raw) }
        .map_err(|error| windows_error("OpenProcessToken", &error))?;
    let token = OwnedHandle::from_raw(token_raw);

    let mut needed = 0u32;
    let _ = unsafe { GetTokenInformation(token.raw(), TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err(InstanceError::InvalidData {
            operation: "GetTokenInformation",
        });
    }
    let mut buffer = vec![0u8; needed as usize];
    unsafe {
        GetTokenInformation(
            token.raw(),
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            needed,
            &mut needed,
        )
    }
    .map_err(|error| windows_error("GetTokenInformation", &error))?;
    let token_user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_string = PWSTR::null();
    unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_string) }
        .map_err(|error| windows_error("ConvertSidToStringSidW", &error))?;
    let result = unsafe { sid_string.to_string() }.map_err(|_| InstanceError::InvalidData {
        operation: "ConvertSidToStringSidW",
    });
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sid_string.0.cast::<c_void>())));
    }
    let sid = result?;
    if sid.is_empty() {
        return Err(InstanceError::InvalidData {
            operation: "ConvertSidToStringSidW",
        });
    }
    Ok(sid)
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn for_user(sid: &str) -> Result<Self, InstanceError> {
        let sddl = format!("O:{sid}G:{sid}D:P(A;;GA;;;{sid})");
        let wide = to_wide(&sddl)?;
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(|error| {
            windows_error(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
                &error,
            )
        })?;
        Ok(Self(descriptor))
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: windows::core::BOOL(0),
        }
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

struct OwnedHandle(usize);

impl OwnedHandle {
    fn from_raw(handle: HANDLE) -> Self {
        Self(handle.0 as usize)
    }

    fn from_result(
        result: windows::core::Result<HANDLE>,
        operation: &'static str,
    ) -> Result<Self, InstanceError> {
        result
            .map(Self::from_raw)
            .map_err(|error| windows_error(operation, &error))
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let handle = self.raw();
        if !handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

fn to_wide(value: &str) -> Result<Vec<u16>, InstanceError> {
    if value.contains('\0') {
        return Err(InstanceError::InvalidData {
            operation: "wide string",
        });
    }
    Ok(value.encode_utf16().chain(std::iter::once(0)).collect())
}

fn windows_error(operation: &'static str, error: &windows::core::Error) -> InstanceError {
    InstanceError::Os {
        operation,
        code: win32_code(error),
    }
}

fn win32_code(error: &windows::core::Error) -> u32 {
    let raw = error.code().0 as u32;
    if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0xFFFF
    } else {
        raw
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PipeFailure {
    TimedOut,
    Stopped,
    Closed,
    Os { operation: &'static str, code: u32 },
}

fn map_pipe_error(operation: &'static str, error: &windows::core::Error) -> PipeFailure {
    let code = win32_code(error);
    if is_closed_code(code) {
        PipeFailure::Closed
    } else {
        PipeFailure::Os { operation, code }
    }
}

fn is_closed_code(code: u32) -> bool {
    code == ERROR_BROKEN_PIPE.0
        || code == ERROR_PIPE_NOT_CONNECTED.0
        || code == ERROR_NO_DATA.0
        || code == ERROR_OPERATION_ABORTED.0
        || code == ERROR_INVALID_DATA.0
}

fn map_client_failure(operation: &'static str, failure: PipeFailure) -> InstanceError {
    match failure {
        PipeFailure::TimedOut => InstanceError::TimedOut { operation },
        PipeFailure::Stopped => InstanceError::ConnectionClosed { operation },
        PipeFailure::Closed => InstanceError::ConnectionClosed { operation },
        PipeFailure::Os { operation, code } => InstanceError::Os { operation, code },
    }
}

fn remaining_ms(deadline: Instant) -> Option<u32> {
    let now = Instant::now();
    if now >= deadline {
        return None;
    }
    let millis = deadline.duration_since(now).as_millis();
    Some(millis.clamp(1, u32::MAX as u128 - 1) as u32)
}

fn create_io_event() -> Result<OwnedHandle, PipeFailure> {
    let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|error| map_pipe_error("CreateEventW", &error))?;
    Ok(OwnedHandle::from_raw(handle))
}

fn cancel_and_reap(handle: HANDLE, overlapped: &mut OVERLAPPED) {
    unsafe {
        let _ = CancelIoEx(handle, Some(overlapped as *const OVERLAPPED));
        let mut bytes = 0u32;
        let _ = GetOverlappedResult(handle, overlapped, &mut bytes, true);
    }
}

fn wait_overlapped(
    handle: HANDLE,
    overlapped: &mut OVERLAPPED,
    event: HANDLE,
    timeout_ms: u32,
    stop: Option<HANDLE>,
) -> Result<u32, PipeFailure> {
    let wait = if let Some(stop) = stop {
        unsafe { WaitForMultipleObjects(&[event, stop], false, timeout_ms) }
    } else {
        unsafe { WaitForSingleObject(event, timeout_ms) }
    };
    if wait == WAIT_OBJECT_0 {
        let mut bytes = 0u32;
        return unsafe { GetOverlappedResult(handle, overlapped, &mut bytes, false) }
            .map(|()| bytes)
            .map_err(|error| map_pipe_error("GetOverlappedResult", &error));
    }
    if stop.is_some() && wait.0 == WAIT_EVENT(WAIT_OBJECT_0.0 + 1).0 {
        cancel_and_reap(handle, overlapped);
        return Err(PipeFailure::Stopped);
    }
    if wait == WAIT_TIMEOUT {
        cancel_and_reap(handle, overlapped);
        return Err(PipeFailure::TimedOut);
    }
    let code = unsafe { GetLastError().0 };
    cancel_and_reap(handle, overlapped);
    Err(PipeFailure::Os {
        operation: "WaitForSingleObject",
        code,
    })
}

fn connect_server_pipe(handle: HANDLE, stop: HANDLE) -> Result<(), PipeFailure> {
    let event = create_io_event()?;
    let mut overlapped = OVERLAPPED {
        hEvent: event.raw(),
        ..Default::default()
    };
    let result = unsafe { ConnectNamedPipe(handle, Some(&mut overlapped)) };
    match result {
        Ok(()) => Ok(()),
        Err(error) => {
            let code = win32_code(&error);
            if code == ERROR_PIPE_CONNECTED.0 {
                Ok(())
            } else if code == ERROR_IO_PENDING.0 {
                let _ =
                    wait_overlapped(handle, &mut overlapped, event.raw(), u32::MAX, Some(stop))?;
                Ok(())
            } else {
                Err(map_pipe_error("ConnectNamedPipe", &error))
            }
        }
    }
}

fn read_exact_pipe(
    handle: HANDLE,
    mut buffer: &mut [u8],
    deadline: Instant,
    stop: Option<HANDLE>,
    operation: &'static str,
) -> Result<(), PipeFailure> {
    while !buffer.is_empty() {
        let timeout_ms = remaining_ms(deadline).ok_or(PipeFailure::TimedOut)?;
        let event = create_io_event()?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.raw(),
            ..Default::default()
        };
        let mut bytes = 0u32;
        let result = unsafe {
            ReadFile(
                handle,
                Some(buffer),
                Some(&mut bytes),
                Some(&mut overlapped),
            )
        };
        let transferred = match result {
            Ok(()) => bytes as usize,
            Err(error) => {
                let code = win32_code(&error);
                if code == ERROR_IO_PENDING.0 {
                    wait_overlapped(handle, &mut overlapped, event.raw(), timeout_ms, stop)?
                        as usize
                } else {
                    return Err(map_pipe_error(operation, &error));
                }
            }
        };
        if transferred == 0 {
            return Err(PipeFailure::Closed);
        }
        if transferred > buffer.len() {
            return Err(PipeFailure::Os {
                operation,
                code: ERROR_INVALID_DATA.0,
            });
        }
        buffer = &mut buffer[transferred..];
    }
    Ok(())
}

fn write_all_pipe(
    handle: HANDLE,
    mut buffer: &[u8],
    deadline: Instant,
    stop: Option<HANDLE>,
    operation: &'static str,
) -> Result<(), PipeFailure> {
    while !buffer.is_empty() {
        let timeout_ms = remaining_ms(deadline).ok_or(PipeFailure::TimedOut)?;
        let event = create_io_event()?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.raw(),
            ..Default::default()
        };
        let mut bytes = 0u32;
        let result = unsafe {
            WriteFile(
                handle,
                Some(buffer),
                Some(&mut bytes),
                Some(&mut overlapped),
            )
        };
        let transferred = match result {
            Ok(()) => bytes as usize,
            Err(error) => {
                let code = win32_code(&error);
                if code == ERROR_IO_PENDING.0 {
                    wait_overlapped(handle, &mut overlapped, event.raw(), timeout_ms, stop)?
                        as usize
                } else {
                    return Err(map_pipe_error(operation, &error));
                }
            }
        };
        if transferred == 0 {
            return Err(PipeFailure::Closed);
        }
        if transferred > buffer.len() {
            return Err(PipeFailure::Os {
                operation,
                code: ERROR_INVALID_DATA.0,
            });
        }
        buffer = &buffer[transferred..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::single_instance::WireError;

    #[test]
    fn current_user_scope_is_resolved_and_deterministic() {
        let first = current_user_scope().unwrap();
        let second = current_user_scope().unwrap();
        assert!(first.sid.starts_with("S-1-"));
        assert_eq!(first.sid, second.sid);
        assert_eq!(first.session_id, second.session_id);
        assert_eq!(first.scope_key, second.scope_key);
        assert_eq!(first.scope_key.len(), 16);
        assert!(first.scope_key.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn same_user_security_descriptor_is_accepted_by_windows() {
        let scope = current_user_scope().unwrap();
        let descriptor = SecurityDescriptor::for_user(&scope.sid).unwrap();
        let attributes = descriptor.attributes();
        assert_eq!(
            attributes.nLength as usize,
            std::mem::size_of::<SECURITY_ATTRIBUTES>()
        );
        assert!(!attributes.lpSecurityDescriptor.is_null());
        assert!(client_matches_scope_for_current_process_sid_helper(&scope));
    }

    fn client_matches_scope_for_current_process_sid_helper(scope: &UserScope) -> bool {
        // Pure identity sanity check without opening a pipe.
        process_user_sid(std::process::id()).is_ok_and(|sid| sid == scope.sid)
            && process_session_id(std::process::id()).ok() == Some(scope.session_id)
    }

    #[test]
    fn scope_key_changes_with_user_or_session() {
        let base = scope_key_for("S-1-5-21-1000", 1);
        assert_ne!(base, scope_key_for("S-1-5-21-1001", 1));
        assert_ne!(base, scope_key_for("S-1-5-21-1000", 2));
        assert_eq!(base.len(), 16);
    }

    #[test]
    fn wire_errors_are_typed_for_invalid_forward() {
        let identity = ProfileIdentity::isolated(format!(
            "test-wire-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
        .unwrap();
        let primary = match acquire(&identity, true).unwrap() {
            AcquireOutcome::Primary(backend) => backend,
            AcquireOutcome::Secondary(_) => panic!("fresh identity must become primary"),
        };
        let forwarder = match acquire(&identity, true).unwrap() {
            AcquireOutcome::Secondary(forwarder) => forwarder,
            AcquireOutcome::Primary(_) => panic!("second acquire must be secondary"),
        };
        let invalid = ActivationIntent::NavigateCommand {
            command_id: "a".repeat(crate::intent::MAX_COMMAND_ID_BYTES + 1),
        };
        assert!(matches!(
            forwarder.forward(&invalid),
            Err(InstanceError::InvalidFrame(WireError::InvalidIntent(_)))
        ));
        assert!(primary.try_recv().is_none());
    }
}
