//! Application constants shared by the core crate and the UI crate.

/// Identity name: binary / .app folder / desktop Exec / Open With self-exclusion
/// and packaging paths keep this spelling so upgrades and associations stay
/// stable. User-visible surfaces use [`APP_DISPLAY_NAME`] instead.
pub const APP_NAME: &str = "picViewerApp";
/// User-visible spelling (titles, About, menu, installer, bundle display name).
pub const APP_DISPLAY_NAME: &str = "PicViewerApp";
/// Single-sourced from the workspace `Cargo.toml`: `--version`, the About
/// dialog, the config version stamp and the packaging scripts all read this,
/// so bumping the workspace version is enough to move every one of them.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const VIEWER_BG: u32 = 0x212121;
