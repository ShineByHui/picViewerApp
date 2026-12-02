//! Shared setup for the integration tests.
//!
//! Each test binary compiles its own copy of this module, so `dead_code` is
//! allowed: not every file uses every helper.

#![allow(dead_code)]

use std::path::PathBuf;

/// Point the app at a per-test config directory, then boot GPUI, fonts, the
/// process-wide state and the action keymap.
///
/// SAFETY: the directory is set before any app state reads it, and the test
/// binaries are serialized by `RUST_TEST_THREADS = 1` in `.cargo/config.toml`,
/// so nothing else observes the environment while it is mutated.
pub fn init_app(cx: &mut gpui::TestAppContext, dir: &std::path::Path) {
    unsafe {
        std::env::set_var("PICVIEWER_CONFIG_DIR", dir.join("config"));
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        picviewer::load_fonts(cx);
        picviewer::app_state::init(cx);
        picviewer::windows::register_global_actions(cx);
        picviewer::windows::rebind_keys(cx);
    });
}

/// A fresh temporary directory, removed first in case a previous run left one
/// behind. The process id and timestamp keep parallel test binaries apart.
pub fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-it-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}
