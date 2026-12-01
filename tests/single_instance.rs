//! Cross-process coverage for the single-instance channel.
//!
//! The unit tests inside `single_instance` cover the wire format and the
//! pending queue in-process. The failure mode that keeps coming back is the
//! real launch sequence: a second process starts while the first is running,
//! hands over its arguments and exits. These tests spawn a real child process
//! (this test binary, filtered down to one ignored probe) so bind → connect →
//! forward → dispatch crosses a process boundary.

#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};

use picviewer_core::platform::single_instance::{self, Instance};

/// The ignored test the parent runs inside the child process.
const PROBE_TEST: &str = "secondary_launch_probe";

/// Socket path handed to the child; the only thing the two processes share.
const PROBE_SOCKET: &str = "PICVIEWER_INSTANCE_PROBE_SOCKET";

struct TempSocket(PathBuf);

impl TempSocket {
    /// Short name directly under the temp dir: `sun_path` is capped at 104
    /// bytes on macOS, and a nested directory burns most of that budget.
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_millis())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "pv{}-{stamp:03}-{sequence}.sock",
            std::process::id()
        ));
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Child half: forward one launch into the parent's channel and exit.
///
/// Returns quietly when run without the environment variable, so
/// `cargo test -- --ignored` on its own does not fail.
#[test]
#[ignore = "spawned by secondary_launch_forwards_its_arguments_to_the_primary"]
fn secondary_launch_probe() {
    let Ok(socket) = std::env::var(PROBE_SOCKET) else {
        return;
    };
    let args = vec!["photo one.jpg".to_string(), "--settings".to_string()];
    match single_instance::acquire_at(Path::new(&socket), &args) {
        Instance::Secondary => {}
        Instance::Primary(_) => {
            panic!("probe took the channel: it did not reuse the parent's socket")
        }
        Instance::Disabled => panic!("probe could not reach the parent's channel"),
    }
}

#[test]
fn secondary_launch_forwards_its_arguments_to_the_primary() {
    let socket = TempSocket::new();
    let path = socket.path();

    let Instance::Primary(server) = single_instance::acquire_at(path, &[]) else {
        panic!("the first acquire must own the channel");
    };
    let (forwarded, received) = mpsc::channel();
    server.set_handler(move |args| {
        let _ = forwarded.send(args);
    });

    let status = Command::new(std::env::current_exe().expect("path to the test binary"))
        .args(["--exact", PROBE_TEST, "--ignored", "--test-threads=1"])
        .env(PROBE_SOCKET, path)
        .status()
        .expect("spawn the probe process");
    assert!(status.success(), "probe process failed: {status}");

    let args = received
        .recv_timeout(Duration::from_secs(10))
        .expect("the primary never received the forwarded arguments");
    assert_eq!(
        args,
        vec!["photo one.jpg".to_string(), "--settings".to_string()]
    );
}

#[test]
fn a_socket_left_behind_by_a_crash_is_reclaimed() {
    let socket = TempSocket::new();
    let path = socket.path();

    // Bind and drop without unlinking: the file stays, nobody listens. That is
    // what a killed process leaves behind.
    drop(std::os::unix::net::UnixListener::bind(path).expect("bind the stale socket"));
    assert!(
        std::fs::symlink_metadata(path).is_ok(),
        "the stale socket file must still exist for this test to mean anything"
    );

    assert!(
        matches!(single_instance::acquire_at(path, &[]), Instance::Primary(_)),
        "a stale socket must be reclaimed instead of blocking startup"
    );
}

#[test]
fn a_plain_file_at_the_socket_path_is_never_deleted() {
    let socket = TempSocket::new();
    let path = socket.path();
    std::fs::write(path, b"not a socket").expect("write the decoy file");

    assert!(
        matches!(single_instance::acquire_at(path, &[]), Instance::Disabled),
        "a non-socket file must disable the channel instead of being replaced"
    );
    assert_eq!(
        std::fs::read(path).expect("the decoy file must survive"),
        b"not a socket"
    );
}
