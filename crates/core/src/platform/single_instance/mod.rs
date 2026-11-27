//! Single-instance guard and command-line forwarding.
//!
//! macOS routes Finder launches to the running app through LaunchServices, so
//! the guard is a no-op there. Windows and Linux need an explicit channel: the
//! first process owns it, later launches forward their arguments and exit.
//! Without this, opening five files from Explorer starts five processes, each
//! with its own decoder cache and its own copy of the settings snapshot.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
    /// The platform routes launches itself (macOS), or the channel could not
    /// be taken; keep running as an independent process.
    Disabled,
}

/// Callback that turns forwarded arguments into windows.
type InstanceHandler = Box<dyn Fn(Vec<String>) + Send + 'static>;

/// Receives forwarded command lines on a background thread.
pub struct InstanceServer {
    handler: Arc<Mutex<Option<InstanceHandler>>>,
}

impl InstanceServer {
    #[cfg(not(target_os = "macos"))]
    fn new() -> Self {
        Self {
            handler: Arc::new(Mutex::new(None)),
        }
    }

    /// Install the callback that turns forwarded arguments into windows.
    pub fn set_handler(&self, handler: impl Fn(Vec<String>) + Send + 'static) {
        if let Ok(mut slot) = self.handler.lock() {
            *slot = Some(Box::new(handler));
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn dispatch(&self, args: Vec<String>) {
        if let Ok(slot) = self.handler.lock()
            && let Some(handler) = slot.as_ref()
        {
            handler(args);
        }
    }
}

impl Clone for InstanceServer {
    fn clone(&self) -> Self {
        Self {
            handler: self.handler.clone(),
        }
    }
}

/// NUL never appears in a path or an option, so this round-trips exactly.
#[cfg(any(not(target_os = "macos"), test))]
const SEPARATOR: char = '\0';

#[cfg(any(not(target_os = "macos"), test))]
fn encode(args: &[String]) -> String {
    args.join(&SEPARATOR.to_string())
}

#[cfg(any(not(target_os = "macos"), test))]
fn decode(payload: &str) -> Vec<String> {
    payload
        .split(SEPARATOR)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "macos")]
pub use macos::acquire;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub use unix::acquire;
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
}
