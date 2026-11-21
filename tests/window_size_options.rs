//! Choosing window-size percentages must reach the applied preferences and
//! respect the min/max bound.

use std::path::PathBuf;

use gpui::TestAppContext;
use picviewer::app_state::AppState;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-window-size-{tag}-{}-{}",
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

fn settings(cx: &mut TestAppContext) -> (i32, i32) {
    cx.update(|cx| {
        let options = cx.global::<AppState>().settings();
        (
            options.min_window_resized_percentage,
            options.max_window_resized_percentage,
        )
    })
}

#[gpui::test]
async fn chosen_window_sizes_are_applied_and_keep_min_below_max(cx: &mut TestAppContext) {
    let dir = temp_dir("apply");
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

    let view = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        cx.global::<AppState>()
            .ui
            .dialogs
            .options
            .view
            .clone()
            .expect("the Settings view should be cached")
    });

    // The default is 20/70. Lower the maximum first, then try to choose a
    // minimum above it: that row is not offered, so the minimum must not move.
    view.update(cx, |dialog, cx| {
        dialog.preview_choose_max_size(40, cx);
        dialog.preview_choose_min_size(60, cx);
    });
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    assert_eq!(settings(cx), (20, 40));

    // A value inside the range applies normally.
    view.update(cx, |dialog, cx| dialog.preview_choose_min_size(30, cx));
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    assert_eq!(settings(cx), (30, 40));

    picviewer::settings::Preferences::flush();
    let _ = std::fs::remove_dir_all(dir);
}
