//! Dialogs must be reopenable after they are dismissed.
//!
//! macOS hides dialog windows (`orderOut:`) so the same window can be shown
//! again, but Windows and Linux destroy them on close. Reopening therefore has
//! to reuse the live handle on macOS and build a fresh window instead of trying
//! to re-show a dead cached handle on the other platforms — the latter is what
//! used to make Settings disappear for good after OK.

use std::path::PathBuf;

use gpui::{TestAppContext, Window};
use picviewer::app_state::AppState;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-dialogs-{tag}-{}-{}",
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

/// Dismiss a dialog the way its own close path does on this platform.
fn dismiss(window: &mut Window) {
    #[cfg(target_os = "macos")]
    picviewer::ui::window::hide_window(window);
    #[cfg(not(target_os = "macos"))]
    window.remove_window();
}

#[gpui::test]
async fn settings_window_reopens_after_being_dismissed(cx: &mut TestAppContext) {
    let dir = temp_dir("settings");
    // Keep the global preferences away from the real user config.
    // SAFETY: this test binary runs a single test, so nothing else reads the
    // environment while it is being mutated.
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

    let first = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        cx.global::<AppState>().dialogs.options.window
    });
    cx.run_until_parked();
    let first = first.expect("the first Settings window should be created");
    assert!(
        first.update(cx, |_, _, _| ()).is_ok(),
        "the first Settings window should be alive"
    );

    first
        .update(cx, |_, window, _| dismiss(window))
        .expect("dismissing the window");

    let second = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        cx.global::<AppState>().dialogs.options.window
    });
    cx.run_until_parked();
    let second = second.expect("Settings should open again after being dismissed");
    assert!(
        second.update(cx, |_, _, _| ()).is_ok(),
        "the reopened Settings window must not be the dead cached handle"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        second, first,
        "macOS keeps the dialog window alive and reuses the same handle"
    );
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().dialogs.options.view.is_some()),
        true,
        "the reopened dialog keeps a live view for Apply/OK"
    );

    let _ = std::fs::remove_dir_all(dir);
}
