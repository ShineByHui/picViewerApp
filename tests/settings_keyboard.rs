//! Keyboard and focus reachability in the Settings dialog: Tab moves through
//! every control, Enter/Space press switches and buttons, segmented controls
//! step with the arrow keys and combo popups pick with the keyboard.

#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use gpui::{InputEvent as _, TestAppContext};
use gpui_kit::AppContext;
use picviewer::app_state::AppState;

/// Open the Settings dialog, let its window register and draw one frame so
/// the initial focus and the tab-stop list exist.
fn open_settings(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    std::sync::MutexGuard<'static, ()>,
    std::path::PathBuf,
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<picviewer::dialogs::options::OptionsDialog>,
) {
    let dir = temp_dir(tag);
    let serial = init_app(cx, &dir);
    // A fresh config directory triggers the one-time qView import on machines
    // that have qView settings; start every test from this app's own defaults.
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options = picviewer::settings::Settings::default();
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
        // Key bindings (Tab traversal) only dispatch to the active window.
        window.activate_window();
        let _ = window.draw(cx);
    })
    .expect("draw the Settings window");
    (serial, dir, handle, view)
}

fn press(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, keys: &str) {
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

fn cleanup(cx: &mut TestAppContext, dir: &std::path::Path) {
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options = picviewer::settings::Settings::default();
        cx.global_mut::<AppState>().save();
    });
    picviewer::settings::Preferences::flush();
    let _ = std::fs::remove_dir_all(dir);
}

/// Move focus `count` tab stops forward, the same call GPUI's Root makes
/// when Tab is pressed.
fn focus_next(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, count: usize) {
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
        for _ in 0..count {
            window.focus_next(cx);
        }
    })
    .expect("advance focus in the Settings window");
}

#[gpui::test]
async fn tab_stops_reach_switches_and_space_toggles_them(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-switch");
    // The dialog opens on the Image tab. The first four tab stops are the
    // four tab pills, so the fifth lands on "Bilinear filtering" and the
    // sixth on "Image scaling".
    focus_next(cx, handle, 5);
    press(cx, handle, "space");
    focus_next(cx, handle, 1);
    press(cx, handle, "space");

    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let settings = cx.update(|cx| cx.global::<AppState>().settings().clone());
    assert!(!settings.filtering_enabled);
    assert!(!settings.scaling_enabled);

    cleanup(cx, &dir);
}

#[gpui::test]
async fn the_tab_key_itself_walks_the_tab_stops(cx: &mut TestAppContext) {
    // The other tests call `window.focus_next` directly, which says nothing
    // about the key binding. This one presses Tab (and Shift+Tab) for real.
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-tab-key");
    // Four tab pills, then "Bilinear filtering".
    for _ in 0..5 {
        press(cx, handle, "tab");
    }
    press(cx, handle, "space");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let settings = cx.update(|cx| cx.global::<AppState>().settings().clone());
    assert!(
        !settings.filtering_enabled,
        "Tab must walk focus out of the tab bar and into the page"
    );

    // Shift+Tab steps back to the fourth pill, so Tab lands on the switch again.
    press(cx, handle, "shift-tab");
    press(cx, handle, "tab");
    press(cx, handle, "space");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let settings = cx.update(|cx| cx.global::<AppState>().settings().clone());
    assert!(
        settings.filtering_enabled,
        "Shift+Tab must walk focus back out of the page"
    );

    cleanup(cx, &dir);
}

#[gpui::test]
async fn tabbing_to_a_control_below_the_fold_scrolls_it_into_view(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-reveal");
    // The Misc page is taller than the dialog, so its lower controls start
    // outside the viewport.
    view.update(cx, |dialog, cx| dialog.preview_tab(2, cx));
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
    })
    .expect("draw the Misc page");

    let mut scrolled = false;
    for _ in 0..40 {
        press(cx, handle, "tab");
        if view.update(cx, |dialog, _| dialog.preview_page_scroll_offset()) < 0. {
            scrolled = true;
            break;
        }
    }
    assert!(
        scrolled,
        "Tab must scroll the page when focus leaves the visible area"
    );

    cleanup(cx, &dir);
}

#[gpui::test]
async fn tabbing_through_a_page_that_fits_never_scrolls(cx: &mut TestAppContext) {
    // The Image page fits in one screen, so revealing must stay minimal and
    // leave the page alone instead of snapping every stop to the top.
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-no-scroll");
    for _ in 0..12 {
        press(cx, handle, "tab");
    }
    let offset = view.update(cx, |dialog, _| dialog.preview_page_scroll_offset());
    assert_eq!(offset, 0., "a page that fits must not scroll on Tab");

    cleanup(cx, &dir);
}

#[gpui::test]
async fn tabbing_to_the_last_row_of_the_window_page_reaches_the_end(cx: &mut TestAppContext) {
    // The Window page's last rows sit below the fold. Tab has to bring them
    // into view: a stop that is still off-screen when it takes focus is
    // invisible to the user, which reads as "Tab skipped it".
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-window-end");
    view.update(cx, |dialog, cx| dialog.preview_tab(0, cx));
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
    })
    .expect("draw the Window page");

    let mut deepest = 0_f32;
    for _ in 0..40 {
        press(cx, handle, "tab");
        let offset = view.update(cx, |dialog, _| dialog.preview_page_scroll_offset());
        deepest = deepest.min(offset);
    }
    let max = view.update(cx, |dialog, _| dialog.preview_page_scroll_max());

    assert!(
        deepest <= -(max - 8.),
        "Tab must scroll the Window page to its end (deepest {deepest}, max {max})"
    );

    cleanup(cx, &dir);
}

#[gpui::test]
async fn a_pointer_move_does_not_take_the_focus_ring_away(cx: &mut TestAppContext) {
    // The ring used to follow GPUI's `last_input_was_keyboard()`, which flips
    // to `Mouse` on a mere pointer move. With the cursor resting over the
    // dialog the ring vanished while focus had not moved, so Tab then appeared
    // to jump to an invisible control. Only a pointer press may hide it.
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-pointer-move");
    for _ in 0..5 {
        press(cx, handle, "tab");
    }
    let ring = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |dialog, cx| {
                dialog.preview_focus_ring_visible(window, cx)
            })
        })
        .expect("read the focus ring")
    };
    assert!(ring(cx), "Tab must leave a visible focus ring");

    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui::MouseMoveEvent {
                position: gpui::point(gpui::px(340.), gpui::px(600.)),
                pressed_button: None,
                modifiers: gpui::Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        let _ = window.draw(cx);
    })
    .expect("move the pointer over the dialog");
    cx.run_until_parked();

    assert!(ring(cx), "a pointer move must not hide the focus ring");

    // A real press hands navigation back to the pointer.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui::MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: gpui::point(gpui::px(340.), gpui::px(600.)),
                modifiers: gpui::Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        let _ = window.draw(cx);
    })
    .expect("press the pointer on the dialog");
    cx.run_until_parked();

    assert!(!ring(cx), "a pointer press must hide the focus ring");

    cleanup(cx, &dir);
}

#[gpui::test]
async fn arrow_keys_step_a_focused_segmented_control(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-segmented");
    view.update(cx, |dialog, cx| dialog.preview_tab(0, cx));
    // Tabs (4 stops) → background-color switch (5) → titlebar-text segmented
    // control (6). The control is one tab stop; Left/Right step the choice.
    focus_next(cx, handle, 6);
    let before = cx.update(|cx| cx.global::<AppState>().settings().titlebar_mode);
    press(cx, handle, "left");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let after_left = cx.update(|cx| cx.global::<AppState>().settings().titlebar_mode);
    assert_ne!(after_left, before, "Left must step the titlebar choice");
    press(cx, handle, "right");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let after_right = cx.update(|cx| cx.global::<AppState>().settings().titlebar_mode);
    assert_eq!(after_right, before, "Right must step back");

    cleanup(cx, &dir);
}

/// Press a key with a redraw between key-down and key-up, matching real event
/// timing where the re-rendered closure sees the post-key-down state.
fn press_across_redraw(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, key: &str) {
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
        let _ = window.draw(cx);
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

#[gpui::test]
async fn combo_popup_picks_with_arrow_keys_and_enter(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-combo");
    // Image tab stops: 4 tab pills, filtering, scaling, scaling-above-window,
    // zoom spin box, then the scrolling-behavior combo (9th).
    focus_next(cx, handle, 9);
    let before = cx.update(|cx| cx.global::<AppState>().settings().scroll_zoom);
    press(cx, handle, "enter");
    press(cx, handle, "down");
    press(cx, handle, "enter");
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let after = cx.update(|cx| cx.global::<AppState>().settings().scroll_zoom);
    assert_eq!(after, (before + 1) % 3, "Down + Enter picks the next mode");

    cleanup(cx, &dir);
}

#[gpui::test]
async fn combo_enter_pick_with_a_redraw_does_not_reopen_the_popup(cx: &mut TestAppContext) {
    let (_serial, dir, handle, view) = open_settings(cx, "kbd-combo-redraw");
    focus_next(cx, handle, 9);
    let before = cx.update(|cx| cx.global::<AppState>().settings().scroll_zoom);
    press(cx, handle, "enter");
    press(cx, handle, "down");
    // The popup closes on key-down; the key-up synthesized click lands on the
    // redrawn (closed) combo and used to reopen it.
    press_across_redraw(cx, handle, "enter");
    assert!(
        !cx.update(|cx| view.read(cx).select_popup_open_for_test()),
        "the key-up synthesized click must not reopen the combo popup"
    );
    view.update(cx, |dialog, cx| dialog.apply_for_test(cx));
    let after_pick = cx.update(|cx| cx.global::<AppState>().settings().scroll_zoom);
    assert_eq!(after_pick, (before + 1) % 3);

    cleanup(cx, &dir);
}
