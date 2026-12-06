//! Shared setup for the integration tests.
//!
//! Each test binary compiles its own copy of this module, so `dead_code` is
//! allowed: not every file uses every helper.

#![allow(dead_code)]

use std::path::PathBuf;

/// Point the app at a per-test config directory, then boot GPUI, fonts, the
/// process-wide state and the action keymap.
///
/// Returns the process-wide guard: `PICVIEWER_CONFIG_DIR` is shared by every
/// test in this binary, so the caller must keep the guard alive for the whole
/// test body (`let _serial = init_app(cx, &dir);`). Tests in other binaries are
/// separate processes and cannot interfere.
pub fn init_app(
    cx: &mut gpui::TestAppContext,
    dir: &std::path::Path,
) -> std::sync::MutexGuard<'static, ()> {
    let guard = picviewer::settings::config_env_guard();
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
    guard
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
