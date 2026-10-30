//! Dialogs must be reopenable after they are dismissed.
//!
//! macOS hides dialog windows (`orderOut:`) so the same window can be shown
//! again, but Windows and Linux destroy them on close. Reopening therefore has
//! to build a fresh window instead of trying to re-show the dead cached handle —
//! which is exactly what used to make Settings disappear for good after OK.

#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;

#[cfg(not(target_os = "macos"))]
use gpui::TestAppContext;
#[cfg(not(target_os = "macos"))]
use picviewer::app_state::AppState;

#[cfg(not(target_os = "macos"))]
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

#[cfg(not(target_os = "macos"))]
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

    // Dismiss it the way the OK button does on Windows/Linux.
    first
        .update(cx, |_, window, _| window.remove_window())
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
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().dialogs.options.view.is_some()),
        true,
        "the reopened dialog keeps a live view for Apply/OK"
    );

    let _ = std::fs::remove_dir_all(dir);
}
