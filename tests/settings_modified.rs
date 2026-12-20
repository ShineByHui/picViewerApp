//! Per-option restore buttons: a modified option shows one in the row and
//! activating it (keyboard focus + Space) puts that option back to default.

#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use gpui::{InputEvent as _, TestAppContext};
use gpui_kit::{AnyWindowHandle, AppContext, Entity};
use picviewer::app_state::AppState;
use picviewer::dialogs::options::OptionsDialog;
use picviewer::settings::Settings;

fn open_with(
    cx: &mut TestAppContext,
    tag: &str,
    options: Settings,
) -> (
    std::sync::MutexGuard<'static, ()>,
    std::path::PathBuf,
    AnyWindowHandle,
    Entity<OptionsDialog>,
) {
    let dir = temp_dir(tag);
    let serial = init_app(cx, &dir);
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options = options;
    });
    cx.update(picviewer::windows::open_options_window);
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
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    })
    .expect("draw the Settings window");
    (serial, dir, handle, view)
}

fn press(cx: &mut TestAppContext, handle: AnyWindowHandle, keys: &str) {
    for key in keys.split_whitespace() {
        let keystroke =
            cx.update(|cx| gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
        cx.update_window(handle, |_, window, cx| {
            let _ = window.draw(cx);
            window.dispatch_event(
                gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui::KeyUpEvent {
                    keystroke: keystroke.clone(),
                }
                .to_platform_input(),
                cx,
            );
            let _ = window.draw(cx);
        })
        .expect("dispatch keys to the Settings window");
        cx.run_until_parked();
    }
}

fn focus_next(cx: &mut TestAppContext, handle: AnyWindowHandle, count: usize) {
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
        for _ in 0..count {
            window.focus_next(cx);
        }
    })
    .expect("advance focus in the Settings window");
}

fn cleanup(cx: &mut TestAppContext, dir: &std::path::Path) {
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options = Settings::default();
        cx.global_mut::<AppState>().save();
    });
    picviewer::settings::Preferences::flush();
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn restore_button_resets_an_edited_choice_in_place(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_with(
        cx,
        "restore-choice",
        Settings {
            titlebar_mode: 2,
            ..Settings::default()
        },
    );
    view.update(cx, |dialog, cx| dialog.preview_tab(0, cx));
    // Window page: 4 tab pills, background switch, then the titlebar row's
    // restore button appears before its segmented control.
    focus_next(cx, handle, 6);
    press(cx, handle, "space");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let settings = cx.update(|cx| cx.global::<AppState>().settings().clone());
    assert_eq!(settings.titlebar_mode, Settings::default().titlebar_mode);
    cleanup(cx, &dir);
}

#[gpui::test]
async fn restore_button_resets_a_modified_switch(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_with(
        cx,
        "restore-switch",
        Settings {
            filtering_enabled: false,
            ..Settings::default()
        },
    );
    // Image page: 4 tab pills, then the filtering row's restore button before
    // its switch.
    focus_next(cx, handle, 5);
    press(cx, handle, "space");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let settings = cx.update(|cx| cx.global::<AppState>().settings().clone());
    assert!(settings.filtering_enabled);
    cleanup(cx, &dir);
}
