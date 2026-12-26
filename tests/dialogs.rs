//! Dialogs must be reopenable after they are dismissed.
//!
//! macOS hides dialog windows (`orderOut:`) so the same window can be shown
//! again, but Windows and Linux destroy them on close. Reopening therefore has
//! to reuse the live handle on macOS and build a fresh window instead of trying
//! to re-show a dead cached handle on the other platforms — the latter is what
//! used to make Settings disappear for good after OK.

// The serial guard from `init_app` deliberately spans the awaits below: it
// serialises GPUI's global app state between tests, and this file's tests are
// async because window creation is a task since gpui-kit 0.13.
#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use gpui::{TestAppContext, Window};
use picviewer::app_state::AppState;

/// Dismiss a dialog the way its own close path does on this platform.
fn dismiss(window: &mut Window) {
    #[cfg(target_os = "macos")]
    picviewer::ui::window::hide_window(window);
    #[cfg(not(target_os = "macos"))]
    window.remove_window();
}

/// Two requests in the same tick must share one window: dialog creation is a
/// task since gpui-kit 0.13, so the slot is still empty when the second caller
/// looks at it.
#[gpui::test]
async fn opening_settings_twice_in_one_tick_opens_one_window(cx: &mut TestAppContext) {
    let dir = temp_dir("settings-double");
    let _serial = init_app(cx, &dir);

    cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        picviewer::windows::open_options_window(cx);
    });
    cx.run_until_parked();

    let windows = cx.update(|cx| cx.windows().len());
    assert_eq!(
        windows, 1,
        "the pending dialog must be reused, not duplicated"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn settings_window_reopens_after_being_dismissed(cx: &mut TestAppContext) {
    let dir = temp_dir("settings");
    // Keep the global preferences away from the real user config.
    let _serial = init_app(cx, &dir);

    cx.update(picviewer::windows::open_options_window);
    // Window creation is a task since gpui-kit 0.13: register the slot before
    // reading it.
    cx.run_until_parked();
    let first = cx
        .update(|cx| cx.global::<AppState>().ui.dialogs.options.window)
        .expect("the first Settings window should be created");
    assert!(
        first.update(cx, |_, _, _| ()).is_ok(),
        "the first Settings window should be alive"
    );

    first
        .update(cx, |_, window, _| dismiss(window))
        .expect("dismissing the window");

    cx.update(picviewer::windows::open_options_window);
    cx.run_until_parked();
    let second = cx
        .update(|cx| cx.global::<AppState>().ui.dialogs.options.window)
        .expect("Settings should open again after being dismissed");
    assert!(
        second.update(cx, |_, _, _| ()).is_ok(),
        "the reopened Settings window must not be the dead cached handle"
    );
    #[cfg(target_os = "macos")]
    assert_eq!(
        second, first,
        "macOS keeps the dialog window alive and reuses the same handle"
    );
    assert!(
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.options.view.is_some()),
        "the reopened dialog keeps a live view for Apply/OK"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn shared_dialogs_retarget_when_already_visible(cx: &mut TestAppContext) {
    use picviewer::dialogs::prompt::PromptKind;

    let dir = temp_dir("dialog-retarget");
    let _serial = init_app(cx, &dir);
    let a = dir.join("a.png");
    let b = dir.join("b.png");

    cx.update(|cx| picviewer::windows::open_rename_window(cx, a.clone(), "a.png".into()));
    cx.run_until_parked();
    let (window, view) = cx.update(|cx| {
        let slot = &cx.global::<AppState>().ui.dialogs.prompt;
        (
            slot.window.expect("rename window"),
            slot.view.clone().expect("rename view"),
        )
    });
    assert!(
        window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap(),
        "the test harness must report the opened dialog as visible"
    );

    cx.update(|cx| picviewer::windows::open_rename_window(cx, b.clone(), "b.png".into()));
    cx.run_until_parked();
    assert!(matches!(
        cx.update(|cx| view.read(cx).kind_for_test().clone()),
        PromptKind::Rename { path, .. } if path == b
    ));

    cx.update(picviewer::windows::open_open_url_window);
    cx.run_until_parked();
    assert!(matches!(
        cx.update(|cx| view.read(cx).kind_for_test().clone()),
        PromptKind::OpenUrl
    ));

    cx.update(|cx| {
        picviewer::windows::open_delete_confirmation(cx, a.clone(), "a.png".into(), false)
    });
    cx.run_until_parked();
    let message = cx
        .update(|cx| cx.global::<AppState>().ui.dialogs.message.view.clone())
        .expect("delete confirmation view");
    cx.update(|cx| {
        picviewer::windows::open_delete_confirmation(cx, b.clone(), "b.png".into(), false)
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| message
            .read(cx)
            .delete_target_for_test()
            .map(|(path, _)| path.to_path_buf())),
        Some(b),
        "a second delete request must retarget the shared confirmation"
    );

    let _ = std::fs::remove_dir_all(dir);
}
