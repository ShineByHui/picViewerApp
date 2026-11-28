//! Named-pipe channel.
//!
//! `FILE_FLAG_FIRST_PIPE_INSTANCE` makes the first `CreateNamedPipeW` the
//! exclusive owner of the name, so no separate mutex is needed: Windows keeps
//! the name alive exactly as long as the owning handle. A later process fails
//! that call and forwards its command line over the same pipe.

use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr, thread};

use super::{Instance, InstanceServer, decode, encode};

type Handle = isize;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_buffer_size: u32,
        in_buffer_size: u32,
        default_timeout: u32,
        security_attributes: *const c_void,
    ) -> Handle;
    fn ConnectNamedPipe(pipe: Handle, overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(pipe: Handle) -> i32;
    fn ReadFile(
        handle: Handle,
        buffer: *mut c_void,
        to_read: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        handle: Handle,
        buffer: *const c_void,
        to_write: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        attributes: *const c_void,
        creation: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
    fn GetLastError() -> u32;
}

const INVALID_HANDLE_VALUE: Handle = -1;
const ERROR_PIPE_CONNECTED: u32 = 535;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const PIPE_TYPE_BYTE: u32 = 0;
const PIPE_READMODE_BYTE: u32 = 0;
const PIPE_WAIT: u32 = 0;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
/// Cap on one forwarded command line; a batch of paths is far smaller.
const MESSAGE_BYTES: usize = 64 * 1024;

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

/// Named pipes are global on Windows, so scope the name to the user profile;
/// otherwise two logged-in accounts would share one channel.
fn pipe_name() -> Vec<u16> {
    let key = std::env::var("USERPROFILE").unwrap_or_default();
    // FNV-1a, stable across processes and Rust versions.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    wide(&format!(r"\\.\pipe\picViewerApp-{hash:016x}"))
}

pub fn acquire(args: &[String]) -> Instance {
    let name = pipe_name();
    if let Some(pipe) = create_pipe(&name) {
        return Instance::Primary(serve(pipe));
    }
    if forward(&name, args) {
        return Instance::Secondary;
    }
    // Another process owns the name but could not accept the connection
    // (still starting up or shutting down). Run independently rather than risk
    // two primaries sharing one pipe name.
    Instance::Disabled
}

fn create_pipe(name: &[u16]) -> Option<Handle> {
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            MESSAGE_BYTES as u32,
            MESSAGE_BYTES as u32,
            0,
            ptr::null(),
        )
    };
    (pipe != INVALID_HANDLE_VALUE).then_some(pipe)
}

fn serve(pipe: Handle) -> InstanceServer {
    let server = InstanceServer::new();
    let thread_server = server.clone();
    thread::spawn(move || {
        let mut buffer = vec![0u8; MESSAGE_BYTES];
        loop {
            let connected = unsafe { ConnectNamedPipe(pipe, ptr::null_mut()) };
            if connected == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
                // The handle is gone; the process is shutting down. Close it so
                // the name is released: otherwise a later launch would write
                // into a pipe nobody reads and report success.
                unsafe {
                    CloseHandle(pipe);
                }
                break;
            }
            // A forwarded batch can exceed one buffer, so keep reading until the
            // sender closes the pipe and decode the whole payload at once.
            let mut payload = Vec::new();
            loop {
                let mut read = 0u32;
                let ok = unsafe {
                    ReadFile(
                        pipe,
                        buffer.as_mut_ptr() as *mut c_void,
                        buffer.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || read == 0 {
                    break;
                }
                payload.extend_from_slice(&buffer[..read as usize]);
            }
            if let Ok(text) = std::str::from_utf8(&payload) {
                // An empty payload is a bare relaunch (`picViewerApp` with no
                // arguments); still dispatch so the running window is raised.
                thread_server.dispatch(decode(text));
            }
            unsafe {
                DisconnectNamedPipe(pipe);
            }
        }
    });
    server
}

fn forward(name: &[u16], args: &[String]) -> bool {
    // The owner may still be inside CreateNamedPipeW; wait briefly for the
    // first instance to become connectable.
    if unsafe { WaitNamedPipeW(name.as_ptr(), 500) } == 0 {
        return false;
    }
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            0,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }
    let payload = encode(args);
    let bytes = payload.as_bytes();
    let mut written = 0u32;
    let ok = unsafe {
        WriteFile(
            handle,
            bytes.as_ptr() as *const c_void,
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && written as usize == bytes.len()
}
