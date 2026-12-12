//! Typing into a Settings numeric field must reach the applied preferences.

// The serial guard from `init_app` deliberately spans the awaits below: it
// serialises GPUI's global app state between tests, and this file's tests are
// async because window creation is a task since gpui-kit 0.13.
#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use gpui::TestAppContext;
use gpui_kit::AppContext;
use picviewer::app_state::AppState;

#[gpui::test]
async fn typed_timer_value_is_committed_by_apply(cx: &mut TestAppContext) {
    let dir = temp_dir("timer");
    let _serial = init_app(cx, &dir);

    cx.update(picviewer::windows::open_options_window);
    // Window creation is a task since gpui-kit 0.13: let it register the slot.
    cx.run_until_parked();
    let (handle, view) = cx.update(|cx| {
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
