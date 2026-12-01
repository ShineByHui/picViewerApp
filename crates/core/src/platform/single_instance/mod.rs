//! Single-instance guard and command-line forwarding.
//!
//! Finder launches are routed to the running bundle by LaunchServices, but a
//! direct CLI launch (`cargo run`, the executable inside the .app, or any
//! launcher that spawns the binary itself) would otherwise start a second
//! process with its own decoder cache and settings snapshot. Every platform
//! owns an explicit channel: a named pipe on Windows, a Unix-domain socket on
//! macOS and Linux. The first process owns it; later launches forward their
//! arguments and exit.

#[cfg(unix)]
mod unix;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::{Arc, Mutex};

/// What the caller should do after asking for the primary slot.
pub enum Instance {
    /// This process owns the channel and keeps running.
    Primary(InstanceServer),
    /// Another process received the arguments; exit quietly.
    Secondary,
    /// The channel could not be taken (or the platform has none); keep running
    /// as an independent process rather than blocking startup.
    Disabled,
}

/// Callback that turns forwarded arguments into windows.
type InstanceHandler = Box<dyn Fn(Vec<String>) + Send + 'static>;

/// Cap on batches buffered before the handler is installed. Startup should
/// install it within a frame or two; the cap only stops a launch storm (or a
/// startup that never finishes) from growing without bound.
const MAX_PENDING: usize = 32;

#[derive(Default)]
struct InstanceState {
    handler: Option<InstanceHandler>,
    /// Batches that arrived before `set_handler` ran.
    pending: Vec<Vec<String>>,
}

/// Receives forwarded command lines on a background thread.
pub struct InstanceServer {
    state: Arc<Mutex<InstanceState>>,
}

impl InstanceServer {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(InstanceState::default())),
        }
    }

    /// Install the callback that turns forwarded arguments into windows.
    ///
    /// The server starts listening as soon as the instance is acquired, but the
    /// window system is not ready until later. Arguments forwarded in between
    /// are queued and replayed here: the sending process has already exited, so
    /// dropping them would make the launch disappear without a trace.
    pub fn set_handler(&self, handler: impl Fn(Vec<String>) + Send + 'static) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.handler = Some(Box::new(handler));
        let queued = std::mem::take(&mut state.pending);
        if let Some(handler) = state.handler.as_ref() {
            for args in queued {
                handler(args);
            }
        }
    }

    fn dispatch(&self, args: Vec<String>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(handler) = state.handler.as_ref() {
            handler(args);
            return;
        }
        if state.pending.len() < MAX_PENDING {
            state.pending.push(args);
        }
    }
}

impl Clone for InstanceServer {
    fn clone(&self) -> Self {
        Self {
            state: self.state.clone(),
        }
    }
}

/// NUL never appears in a path or an option, so this round-trips exactly.
const SEPARATOR: char = '\0';

fn encode(args: &[String]) -> String {
    args.join(&SEPARATOR.to_string())
}

fn decode(payload: &str) -> Vec<String> {
    payload
        .split(SEPARATOR)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
pub use unix::{acquire, acquire_at};
#[cfg(target_os = "windows")]
pub use windows::acquire;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_round_trip_through_the_wire_format() {
        let args = vec![
            "C:\\Photos\\a b.jpg".to_string(),
            "--settings".to_string(),
            "/home/用户/图片.png".to_string(),
        ];
        assert_eq!(decode(&encode(&args)), args);
    }

    #[test]
    fn empty_arguments_do_not_create_phantom_entries() {
        assert!(decode(&encode(&[])).is_empty());
        assert!(decode("").is_empty());
    }

    #[test]
    fn arguments_forwarded_before_the_handler_are_replayed() {
        let server = InstanceServer::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        server.dispatch(vec!["b.png".to_string()]);
        let sink = seen.clone();
        server.set_handler(move |args| {
            if let Ok(mut seen) = sink.lock() {
                seen.push(args);
            }
        });
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0], vec!["b.png".to_string()]);
    }

    #[test]
    fn buffered_batches_are_capped() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = InstanceServer::new();
        for index in 0..MAX_PENDING + 3 {
            server.dispatch(vec![format!("{index}.png")]);
        }
        let count = Arc::new(AtomicUsize::new(0));
        let sink = count.clone();
        server.set_handler(move |_| {
            sink.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(count.load(Ordering::SeqCst), MAX_PENDING);
    }
}
