//! Unix-domain socket channel.
//!
//! The socket lives in `XDG_RUNTIME_DIR` on Linux and in the per-user temp
//! directory on macOS (ignoring `XDG_RUNTIME_DIR` there: a Finder launch gets
//! launchd's environment while a shell launch may carry a different value, and
//! a split channel would start a second instance). The name is scoped to the
//! user id, so two accounts never collide. A socket left behind by a crash is
//! removed before binding.

use std::{
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
};

use super::{Instance, InstanceServer, decode, encode};

fn socket_path() -> PathBuf {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    socket_path_for(runtime_dir, std::env::temp_dir(), uid)
}

fn socket_path_for(
    runtime_dir: Option<std::ffi::OsString>,
    temp_dir: PathBuf,
    uid: u32,
) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let _ = runtime_dir;
        temp_dir.join(format!("picViewerApp-{uid}.sock"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        runtime_dir
            .map(PathBuf::from)
            .unwrap_or(temp_dir)
            .join(format!("picViewerApp-{uid}.sock"))
    }
}

pub fn acquire(args: &[String]) -> Instance {
    acquire_at(&socket_path(), args)
}

/// Channel logic with the socket path supplied by the caller.
///
/// Split out from [`acquire`] so tests can point the channel at a temporary
/// path instead of the per-user socket. The application always calls
/// [`acquire`]; nothing else should reach for this.
#[doc(hidden)]
pub fn acquire_at(path: &Path, args: &[String]) -> Instance {
    match UnixStream::connect(path) {
        Ok(mut stream) => {
            // A live owner answered. Forward and exit even when the write
            // fails: replacing its socket here would start a second primary
            // and hijack the channel from the process that already owns it.
            let _ = stream.write_all(encode(args).as_bytes());
            return Instance::Secondary;
        }
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            // The socket file survived a crash but nobody is listening, so it
            // is safe to replace — but only if the path really is a socket.
            // Anything else (a plain file someone put there, a permissions
            // problem) must not be deleted.
            let is_socket = std::fs::symlink_metadata(&path)
                .map(|meta| meta.file_type().is_socket())
                .unwrap_or(false);
            if !is_socket {
                return Instance::Disabled;
            }
            let _ = std::fs::remove_file(&path);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Instance::Disabled,
    }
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
            if stream.read_to_string(&mut payload).is_ok() {
                // An empty payload is a bare relaunch (`picViewerApp` with no
                // arguments); still dispatch so the running window is raised.
                thread_server.dispatch(decode(&payload));
            }
        }
    });
    Instance::Primary(server)
}

#[cfg(test)]
mod tests {
    use super::socket_path_for;
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[test]
    fn socket_name_is_user_scoped() {
        let path = socket_path_for(None, PathBuf::from("/tmp"), 501);
        assert_eq!(path, PathBuf::from("/tmp/picViewerApp-501.sock"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_ignores_xdg_runtime_dir() {
        let path = socket_path_for(
            Some(OsString::from("/run/user/501")),
            PathBuf::from("/var/folders/xx/T"),
            501,
        );
        assert_eq!(
            path,
            PathBuf::from("/var/folders/xx/T/picViewerApp-501.sock")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_prefers_xdg_runtime_dir() {
        let path = socket_path_for(
            Some(OsString::from("/run/user/501")),
            PathBuf::from("/tmp"),
            501,
        );
        assert_eq!(path, PathBuf::from("/run/user/501/picViewerApp-501.sock"));
    }
}
