//! dialogs for windows.

use super::*;

pub fn open_options_window(cx: &mut App) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.options.window,
            state.dialogs.options.view.clone(),
        )
    };
    // Dismissed dialogs leave a dead handle behind on Windows/Linux; forget it
    // so the window is rebuilt below instead of silently failing to show.
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.options.window = None;
        state.dialogs.options.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if visible {
            defer_show(window, cx);
            return;
        }
        view.update(cx, |this, cx| this.reload(cx));
        defer_show(window, cx);
        return;
    }

    let options = dialog_options("Settings", 640., 530., cx);
    match gpui_kit::open_window(options, cx, |_, cx| cx.new(OptionsDialog::new)) {
        Ok((handle, view)) => {
            let state = cx.global_mut::<AppState>();
            state.dialogs.options.window = Some(handle);
            state.dialogs.options.view = Some(view);
            defer_show(handle, cx);
        }
        Err(error) => crate::log_error!("could not open Settings window: {error:?}"),
    }
}
/// Show the "Save Image As" options dialog for `document`.
pub fn open_export_window(
    cx: &mut App,
    document: crate::image_document::ImageDocument,
    source: Option<PathBuf>,
    frame: usize,
) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.export.window,
            state.dialogs.export.view.clone(),
        )
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.export.window = None;
        state.dialogs.export.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        view.update(cx, |this, cx| this.reset(document, source, frame, cx));
        defer_show(window, cx);
        return;
    }

    let options = dialog_options("Export Image", 400., 260., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(move |cx| {
            let mut dialog = ExportDialog::new(cx);
            dialog.reset(document, source, frame, cx);
            dialog
        })
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.export.window = Some(handle);
        state.dialogs.export.view = Some(view);
        defer_show(handle, cx);
    }
}

pub(super) fn dialog_options(
    title: &'static str,
    width: f32,
    height: f32,
    cx: &mut App,
) -> WindowOptions {
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx));
    WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(crate::i18n::t(title)),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        kind: WindowKind::Normal,
        focus: true,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    }
}
fn defer_show(handle: gpui_kit::AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| {
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::show_window(window);
            crate::ui::window::configure_dialog_window(window);
            window.activate_window();
        });
    });
}
pub(super) fn show_progress_when_ready(
    window: AnyWindowHandle,
    view: Entity<ProgressDialog>,
    generation: u64,
    cx: &mut App,
) {
    cx.defer(move |cx| {
        let active = view.read_with(cx, |dialog, _| {
            dialog.owns(generation) && !dialog.is_finished()
        });
        if !active {
            return;
        }
        let _ = window.update(cx, |_, window, _| {
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::show_window(window);
            crate::ui::window::configure_dialog_window(window);
            window.activate_window();
        });
    });
}
fn raise_existing(
    cx: &mut App,
    slot: impl Fn(&mut AppState) -> &mut Option<gpui_kit::AnyWindowHandle>,
) -> bool {
    if let Some(any) = *slot(cx.global_mut::<AppState>()) {
        if dialog_window_alive(any, cx) {
            defer_show(any, cx);
            return true;
        }
        *slot(cx.global_mut::<AppState>()) = None;
    }
    false
}
/// Whether a cached dialog window can still be shown.
///
/// macOS hides dialogs with `orderOut:` instead of closing them, so the stored
/// handle stays valid and can be re-shown. Windows and Linux really destroy the
/// window when a dialog is dismissed, which leaves the cached handle — and the
/// view inside it — dangling; those have to be replaced by a fresh window
/// rather than "shown" again (which used to make the dialog vanish for good).
fn dialog_window_alive(handle: gpui_kit::AnyWindowHandle, cx: &mut App) -> bool {
    handle.update(cx, |_, _, _| {}).is_ok()
}
pub fn open_welcome_window(cx: &mut App) {
    if raise_existing(cx, |state| &mut state.dialogs.welcome.window) {
        return;
    }
    let options = dialog_options("Welcome", 432., 392., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(WelcomeDialog::new));
    if let Ok((handle, _)) = opened {
        cx.global_mut::<AppState>().dialogs.welcome.window = Some(handle);
        defer_show(handle, cx);
    }
}
pub fn open_about_window(cx: &mut App) {
    if raise_existing(cx, |state| &mut state.dialogs.about.window) {
        return;
    }
    let options = dialog_options("About picViewerApp", 380., 370., cx);
    let latest = cx.global::<AppState>().latest_update_version.clone();
    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
        cx.new(move |cx| {
            let mut dialog = AboutDialog::new(cx);
            dialog.set_latest_version(latest.clone(), cx);
            dialog
        })
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.about.window = Some(handle);
        state.dialogs.about.view = Some(view);
        defer_show(handle, cx);
    }
}
pub fn open_info_window(cx: &mut App, info: FileInfo) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.dialogs.info.window, state.dialogs.info.view.clone())
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.info.window = None;
        state.dialogs.info.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let info = info.clone();
        view.update(cx, |this, cx| this.set_info(info, cx));
        defer_show(window, cx);
        return;
    }
    let options = dialog_options("File Info", 420., 252., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(|cx| InfoDialog::new(info, cx)));
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.info.window = Some(handle);
        state.dialogs.info.view = Some(view);
        defer_show(handle, cx);
    }
}
pub fn open_rename_window(cx: &mut App, path: PathBuf, file_name: String) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.prompt.window,
            state.dialogs.prompt.view.clone(),
        )
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.prompt.window = None;
        state.dialogs.prompt.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if visible {
            defer_show(window, cx);
            return;
        }
        let file_name = file_name.clone();
        let path = path.clone();
        view.update(cx, |this, cx| this.reset_rename(path, file_name, cx));
        defer_show(window, cx);
        return;
    }
    let options = dialog_options("Rename...", 380., 140., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(move |cx| PromptDialog::rename(path, file_name, cx))
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.prompt.window = Some(handle);
        state.dialogs.prompt.view = Some(view);
        defer_show(handle, cx);
    }
}
pub fn open_open_url_window(cx: &mut App) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.prompt.window,
            state.dialogs.prompt.view.clone(),
        )
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.prompt.window = None;
        state.dialogs.prompt.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if visible {
            defer_show(window, cx);
            return;
        }
        view.update(cx, |this, cx| this.reset_open_url(cx));
        defer_show(window, cx);
        return;
    }
    let options = dialog_options("Open URL...", 430., 140., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(PromptDialog::open_url));
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.prompt.window = Some(handle);
        state.dialogs.prompt.view = Some(view);
        defer_show(handle, cx);
    }
}
pub fn open_open_with_window(cx: &mut App, path: PathBuf) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.open_with.window,
            state.dialogs.open_with.view.clone(),
        )
    };
    let apps = crate::platform::current().list_open_with_apps(&path, None);
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.open_with.window = None;
        state.dialogs.open_with.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        let apps = apps.clone();
        let path = path.clone();
        view.update(cx, |this, cx| this.reset(apps, path, cx));
        if visible {
            defer_show(window, cx);
            return;
        }
        defer_show(window, cx);
        return;
    }
    let options = dialog_options("Open With", 460., 380., cx);
    let apps_for_new = apps.clone();
    let path_for_new = path.clone();
    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
        cx.new(move |cx| OpenWithDialog::new(apps_for_new.clone(), path_for_new.clone(), cx))
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.open_with.window = Some(handle);
        state.dialogs.open_with.view = Some(view);
        defer_show(handle, cx);
    }
}
pub fn open_delete_confirmation(cx: &mut App, path: PathBuf, file_name: String, permanent: bool) {
    let platform = crate::platform::current();
    let show_checkbox = !permanent && app_state::state(cx).settings().ask_delete;
    let message = if permanent {
        crate::i18n::tf(
            "Are you sure you want to delete {} permanently? This can't be undone.",
            &[&file_name],
        )
    } else {
        crate::i18n::tf(
            "Are you sure you want to move {} to the {}?",
            &[&file_name, &crate::i18n::t(platform.trash_name())],
        )
    };
    let checkbox = show_checkbox.then(|| "Do not ask again".to_string());
    let confirm = if permanent {
        "Delete"
    } else {
        platform.move_to_trash_label()
    };

    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.message.window,
            state.dialogs.message.view.clone(),
        )
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.message.window = None;
        state.dialogs.message.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if visible {
            defer_show(window, cx);
            return;
        }
        let message = message.clone();
        let checkbox = checkbox.clone();
        let path = path.clone();
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Delete"))
        });
        view.update(cx, |this, cx| {
            this.reset(message, checkbox, confirm, cx);
            this.set_delete_action(path, permanent);
        });
        defer_show(window, cx);
        return;
    }

    let options = dialog_options("Delete", 430., 162., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(move |cx| {
            let mut dialog = MessageDialog::new(message, checkbox, confirm, cx);
            dialog.set_delete_action(path, permanent);
            dialog
        })
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.message.window = Some(handle);
        state.dialogs.message.view = Some(view);
        defer_show(handle, cx);
    }
}
/// Show a simple OK-only error dialog, reusing the message window slot.
pub fn open_alert(cx: &mut App, message: impl ToString) {
    open_alert_with_link(cx, message, None);
}

/// Like [`open_alert`], with an optional "Download" button that opens `link`
/// in the browser (used by the update check).
pub fn open_alert_with_link(cx: &mut App, message: impl ToString, link: Option<String>) {
    let message = message.to_string();
    let (window, view) = {
        let state = cx.global::<AppState>();
        (
            state.dialogs.message.window,
            state.dialogs.message.view.clone(),
        )
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.dialogs.message.window = None;
        state.dialogs.message.view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Error"))
        });
        view.update(cx, |this, cx| {
            this.reset_alert_with_link(message.clone(), link.clone(), cx)
        });
        defer_show(window, cx);
        return;
    }

    let options = dialog_options("Error", 460., 170., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(move |cx| MessageDialog::new_alert_with_link(message, link, cx))
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.dialogs.message.window = Some(handle);
        state.dialogs.message.view = Some(view);
        defer_show(handle, cx);
    }
}
