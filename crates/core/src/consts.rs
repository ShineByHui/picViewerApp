//! Application constants shared by the core crate and the UI crate.

pub const APP_NAME: &str = "picViewerApp";
/// Single-sourced from the workspace `Cargo.toml`: `--version`, the About
/// dialog, the config version stamp and the packaging scripts all read this,
/// so bumping the workspace version is enough to move every one of them.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const VIEWER_BG: u32 = 0x212121;