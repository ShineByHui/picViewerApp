//! Typing into a Settings numeric field must reach the applied preferences.

use std::path::PathBuf;

use gpui::TestAppContext;
use gpui_kit::AppContext;
use picviewer::app_state::AppState;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-settings-edit-{tag}-{}-{}",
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

#[gpui::test]
async fn typed_timer_value_is_committed_by_apply(cx: &mut TestAppContext) {
    let dir = temp_dir("timer");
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

    let (handle, view) = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .options
                .window
                .expect("the Settings window should be created"),
            state
                .ui
                .dialogs
                .options
                .view
                .clone()
                .expect("the Settings view should be cached"),
        )
    });

    // The Miscellaneous tab owns the slideshow timer; render it before focusing.
    view.update(cx, |dialog, cx| dialog.preview_tab(2, cx));
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
    })
    .expect("draw the Settings window");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |dialog, cx| dialog.preview_focus_timer(window, cx));
    })
    .expect("focus the timer field");

    // A fresh focus selects "1.0", so these keys replace it with 12.
    cx.simulate_keystrokes(handle, "1 2");

    // Apply, not Enter: the pending buffer must still be folded into the draft.
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));

    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().settings().slideshow_timer),
        12.0
    );

    picviewer::settings::Preferences::flush();
    let _ = std::fs::remove_dir_all(dir);
}
