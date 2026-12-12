//! Choosing window-size percentages must reach the applied preferences and
//! respect the min/max bound.

// The serial guard from `init_app` deliberately spans the awaits below: it
// serialises GPUI's global app state between tests, and this file's tests are
// async because window creation is a task since gpui-kit 0.13.
#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use gpui::TestAppContext;
use picviewer::app_state::AppState;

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
    let _serial = init_app(cx, &dir);

    cx.update(picviewer::windows::open_options_window);
    // Window creation is a task since gpui-kit 0.13: let it register the slot.
    cx.run_until_parked();
    let view = cx.update(|cx| {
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
