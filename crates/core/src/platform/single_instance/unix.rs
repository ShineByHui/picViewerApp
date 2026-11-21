//! Unix-domain socket channel.
//!
//! The socket lives in `XDG_RUNTIME_DIR` (or the temp directory) and is scoped
//! to the user id, so two accounts never collide. A socket left behind by a
//! crash is removed before binding.

use std::{
    io::{Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    thread,
};

use super::{Instance, InstanceServer, decode, encode};

fn socket_path() -> PathBuf {
    let directory = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    directory.join(format!("picViewerApp-{uid}.sock"))
}

pub fn acquire(args: &[String]) -> Instance {
    let path = socket_path();
    if let Ok(mut stream) = UnixStream::connect(&path) {
        let payload = encode(args);
        if stream.write_all(payload.as_bytes()).is_ok() {
            return Instance::Secondary;
        }
    }
    // No live owner, or a socket left behind by a crash.
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else {
        return Instance::Disabled;
    };
    // Only this user may forward launches.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let server = InstanceServer::new();
    let thread_server = server.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut payload = String::new();
            if stream.read_to_string(&mut payload).is_ok() && !payload.is_empty() {
                thread_server.dispatch(decode(&payload));
            }
        }
    });
    Instance::Primary(server)
}
