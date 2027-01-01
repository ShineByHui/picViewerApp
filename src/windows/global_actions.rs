//! Global action registration and keyboard bindings.

use super::dialogs::{open_about_window, open_options_window, open_welcome_window};
use super::file_ops::open_file_dialog;
use super::main_windows::{
    active_main_window_handle, bring_all_main_windows_to_front, focus_main_window, is_main_window,
    open_main_window, open_recent, open_recent_folder, refresh_menus, save_active_window_geometry,
};
use crate::app_state::AppState;
use crate::{actions, app_state};
use gpui_kit::App;

pub fn rebind_keys(cx: &mut App) {
    let shortcut_map = app_state::state(cx).prefs.shortcuts.clone();
    cx.clear_key_bindings();
    cx.bind_keys(actions::build_key_bindings(&shortcut_map, cx));
}
fn active_window(cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    cx.active_window()
}
fn close_window(cx: &mut App) {
    let Some(handle) = active_window(cx) else {
        return;
    };
    let is_crop = cx
        .global::<AppState>()
        .ui
        .dialogs
        .crop
        .window
        .map(|crop| crop.window_id() == handle.window_id())
        .unwrap_or(false);
    if is_crop {
        if close_crop_window(cx, handle) {
            return;
        }
        crate::windows::set_crop_active(cx, false);
    }
    if is_main_window(handle, cx) {
        let _ = handle.update(cx, |_, window, cx| {
            crate::ui::window::close_main_window(window, cx);
        });
    } else {
        crate::windows::mark_dialog_blocker(cx, handle.window_id(), false);
        let _ = handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
    }
}
/// Close the crop window through its own handler so pending overwrite
/// confirmations are dropped and the viewer menu state is restored.
fn close_crop_window(cx: &mut App, handle: gpui_kit::AnyWindowHandle) -> bool {
    let Some(view) = cx.global::<AppState>().ui.dialogs.crop.view.clone() else {
        return false;
    };
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| this.close(window, cx));
        })
        .is_ok()
}
fn close_all_windows(cx: &mut App) {
    crate::windows::set_crop_active(cx, false);
    crate::windows::clear_dialog_blockers(cx);
    // Close All hides every window at once, so the usual save in
    // `close_main_window` never runs; persist the frame here instead of losing
    // whatever the user resized during this session.
    save_active_window_geometry(cx);
    let windows = cx.windows();
    let crop_handle = cx.global::<AppState>().ui.dialogs.crop.window;
    for handle in windows {
        if crop_handle.map(|crop| crop.window_id() == handle.window_id()) == Some(true)
            && close_crop_window(cx, handle)
        {
            continue;
        }
        let _ = handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
    }
}
fn clear_recents(cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    state.prefs.clear_recents();
    state.save();
    crate::platform::current().clear_recent_documents();
    refresh_menus(cx);
}
pub fn register_global_actions(cx: &mut App) {
    cx.on_action(|_: &actions::Quit, cx| {
        save_active_window_geometry(cx);
        cx.global_mut::<AppState>().save();
        crate::settings::Preferences::flush();
        cx.quit();
    });
    cx.on_action(|_: &actions::NewWindow, cx| {
        open_main_window(cx, None);
    });
    cx.on_action(|_: &actions::CloseWindow, cx| {
        close_window(cx);
    });
    cx.on_action(|_: &actions::CloseAll, cx| {
        close_all_windows(cx);
    });
    cx.on_action(|_: &actions::ClearRecents, cx| {
        clear_recents(cx);
    });
    cx.on_action(|_: &actions::MinimizeWindow, cx| {
        if let Some(handle) = active_main_window_handle(cx) {
            // The active window is leased while the action runs; defer until
            // GPUI restores it.
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.minimize_window());
            });
        }
    });
    cx.on_action(|_: &actions::ZoomWindow, cx| {
        if let Some(handle) = active_main_window_handle(cx) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.zoom_window());
            });
        }
    });
    cx.on_action(move |_: &actions::FocusWindow0, cx| {
        focus_main_window(cx, 0);
    });
    cx.on_action(move |_: &actions::FocusWindow1, cx| {
        focus_main_window(cx, 1);
    });
    cx.on_action(move |_: &actions::FocusWindow2, cx| {
        focus_main_window(cx, 2);
    });
    cx.on_action(move |_: &actions::FocusWindow3, cx| {
        focus_main_window(cx, 3);
    });
    cx.on_action(move |_: &actions::FocusWindow4, cx| {
        focus_main_window(cx, 4);
    });
    cx.on_action(move |_: &actions::FocusWindow5, cx| {
        focus_main_window(cx, 5);
    });
    cx.on_action(move |_: &actions::FocusWindow6, cx| {
        focus_main_window(cx, 6);
    });
    cx.on_action(move |_: &actions::FocusWindow7, cx| {
        focus_main_window(cx, 7);
    });
    cx.on_action(move |_: &actions::FocusWindow8, cx| {
        focus_main_window(cx, 8);
    });
    cx.on_action(move |_: &actions::FocusWindow9, cx| {
        focus_main_window(cx, 9);
    });
    cx.on_action(move |_: &actions::FocusWindow10, cx| {
        focus_main_window(cx, 10);
    });
    cx.on_action(move |_: &actions::FocusWindow11, cx| {
        focus_main_window(cx, 11);
    });
    cx.on_action(move |_: &actions::FocusWindow12, cx| {
        focus_main_window(cx, 12);
    });
    cx.on_action(move |_: &actions::FocusWindow13, cx| {
        focus_main_window(cx, 13);
    });
    cx.on_action(move |_: &actions::FocusWindow14, cx| {
        focus_main_window(cx, 14);
    });
    cx.on_action(move |_: &actions::FocusWindow15, cx| {
        focus_main_window(cx, 15);
    });
    cx.on_action(|_: &actions::BringAllToFront, cx| {
        bring_all_main_windows_to_front(cx);
    });
    cx.on_action(|_: &actions::Open, cx| {
        open_file_dialog(cx);
    });
    cx.on_action(move |_: &actions::Recent1, cx| {
        open_recent(cx, 0);
    });
    cx.on_action(move |_: &actions::Recent2, cx| {
        open_recent(cx, 1);
    });
    cx.on_action(move |_: &actions::Recent3, cx| {
        open_recent(cx, 2);
    });
    cx.on_action(move |_: &actions::Recent4, cx| {
        open_recent(cx, 3);
    });
    cx.on_action(move |_: &actions::Recent5, cx| {
        open_recent(cx, 4);
    });
    cx.on_action(move |_: &actions::Recent6, cx| {
        open_recent(cx, 5);
    });
    cx.on_action(move |_: &actions::Recent7, cx| {
        open_recent(cx, 6);
    });
    cx.on_action(move |_: &actions::Recent8, cx| {
        open_recent(cx, 7);
    });
    cx.on_action(move |_: &actions::Recent9, cx| {
        open_recent(cx, 8);
    });
    cx.on_action(move |_: &actions::Recent10, cx| {
        open_recent(cx, 9);
    });
    cx.on_action(move |_: &actions::RecentFolder1, cx| {
        open_recent_folder(cx, 0);
    });
    cx.on_action(move |_: &actions::RecentFolder2, cx| {
        open_recent_folder(cx, 1);
    });
    cx.on_action(move |_: &actions::RecentFolder3, cx| {
        open_recent_folder(cx, 2);
    });
    cx.on_action(move |_: &actions::RecentFolder4, cx| {
        open_recent_folder(cx, 3);
    });
    cx.on_action(move |_: &actions::RecentFolder5, cx| {
        open_recent_folder(cx, 4);
    });
    cx.on_action(move |_: &actions::RecentFolder6, cx| {
        open_recent_folder(cx, 5);
    });
    cx.on_action(move |_: &actions::RecentFolder7, cx| {
        open_recent_folder(cx, 6);
    });
    cx.on_action(move |_: &actions::RecentFolder8, cx| {
        open_recent_folder(cx, 7);
    });
    cx.on_action(move |_: &actions::RecentFolder9, cx| {
        open_recent_folder(cx, 8);
    });
    cx.on_action(move |_: &actions::RecentFolder10, cx| {
        open_recent_folder(cx, 9);
    });

    cx.on_action(|_: &actions::Settings, cx| {
        open_options_window(cx);
    });
    cx.on_action(|_: &actions::About, cx| {
        open_about_window(cx);
    });
    cx.on_action(|_: &actions::Welcome, cx| {
        open_welcome_window(cx);
    });
    cx.on_action(|_: &actions::OpenLogFolder, _cx| {
        if let Some(dir) = crate::crash::log_dir() {
            let _ = std::fs::create_dir_all(&dir);
            crate::windows::reveal_in_file_manager(dir);
        }
    });
    cx.on_action(|_: &actions::OpenCrashReports, cx| {
        let platform = crate::platform::current();
        match platform.crash_reports_dir() {
            Some(dir) if dir.is_dir() => crate::windows::reveal_in_file_manager(dir),
            // Linux keeps coredumps in a system directory the user usually
            // cannot read, and Windows only writes dumps when LocalDumps is
            // enabled; say so instead of opening a path that is not there.
            _ => crate::windows::open_alert(cx, "No crash reports found."),
        }
    });
    cx.on_action(|_: &actions::HideApp, cx| {
        cx.hide();
    });
    cx.on_action(|_: &actions::HideOthers, cx| {
        cx.hide_other_apps();
    });
    cx.on_action(|_: &actions::ShowAll, cx| {
        cx.unhide_other_apps();
    });
    cx.on_action(|_: &actions::Noop, _cx| {});
}
