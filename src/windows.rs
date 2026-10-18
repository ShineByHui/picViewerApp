//! Window lifecycle and application wiring.

use std::path::PathBuf;

use gpui_kit::{
    App, AppContext, Bounds, PathPromptOptions, TitlebarOptions, WindowBounds, WindowKind,
    WindowOptions, px, size,
};

use crate::{
    actions, app_menu,
    app_state::{self, AppState},
    dialogs::{
        about::AboutDialog,
        info::{FileInfo, InfoDialog},
        message::MessageDialog,
        open_with::OpenWithDialog,
        options::OptionsDialog,
        prompt::PromptDialog,
        welcome::WelcomeDialog,
    },
    main_window::MainWindow,
};

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let open_settings = args.iter().any(|arg| arg == "--settings");
    let open_welcome = args.iter().any(|arg| arg == "--welcome");
    let open_about = args.iter().any(|arg| arg == "--about");
    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        crate::load_fonts(cx);
        app_state::init(cx);

        register_global_actions(cx);
        rebind_keys(cx);
        cx.set_menus(app_menu::build(cx));

        let initial_file = std::env::args()
            .skip(1)
            .find(|arg| !arg.starts_with('-'))
            .map(PathBuf::from);
        open_main_window(cx, initial_file);

        if !app_state::state(cx).prefs.first_launch {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.first_launch = true;
                state.prefs.config_version = crate::theme::APP_VERSION.to_string();
                state.save();
            }
            open_welcome_window(cx);
        }

        if open_settings {
            open_options_window(cx);
        }
        if open_welcome {
            open_welcome_window(cx);
        }
        if open_about {
            open_about_window(cx);
        }

        cx.activate(true);
    });
}

pub fn rebind_keys(cx: &mut App) {
    let shortcut_map = app_state::state(cx).prefs.shortcuts.clone();
    cx.clear_key_bindings();
    cx.bind_keys(actions::build_key_bindings(&shortcut_map));
}

pub fn refresh_menus(cx: &mut App) {
    cx.global_mut::<AppState>().prefs.audit_recents();
    cx.set_menus(app_menu::build(cx));
}

pub fn open_main_window(cx: &mut App, file: Option<PathBuf>) -> gpui_kit::Entity<MainWindow> {
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(640.), px(480.)), cx));
    let has_file = file.is_some();
    let recent_path = file.as_ref().map(|path| path.display().to_string());
    let (_handle, view) = gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(TitlebarOptions {
                title: Some(crate::theme::APP_NAME.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            focus: true,
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(size(px(160.), px(120.))),
            ..Default::default()
        },
        cx,
        |_, cx| match file {
            Some(path) => cx.new(|cx| MainWindow::with_image(path, cx)),
            None => cx.new(MainWindow::new),
        },
    )
    .expect("could not open picViewerApp window");

    {
        let state = cx.global_mut::<AppState>();
        state.main_view = Some(view.clone());
        if has_file {
            state.has_image = true;
        }
    }
    if has_file {
        if let Some(path) = recent_path {
            let state = cx.global_mut::<AppState>();
            state.prefs.add_recent(&path);
            state.save();
        }
        refresh_menus(cx);
    }
    view
}

pub fn open_options_window(cx: &mut App) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.options_window, state.options_view.clone())
    };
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
            state.options_window = Some(handle);
            state.options_view = Some(view);
            defer_show(handle, cx);
        }
        Err(error) => eprintln!("picViewerApp: could not open Settings window: {error:?}"),
    }
}

fn dialog_options(title: &'static str, width: f32, height: f32, cx: &mut App) -> WindowOptions {
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx));
    WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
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

fn raise_existing(
    cx: &mut App,
    slot: impl Fn(&mut AppState) -> &mut Option<gpui_kit::AnyWindowHandle>,
) -> bool {
    if let Some(any) = *slot(cx.global_mut::<AppState>()) {
        if any.update(cx, |_, _, _| {}).is_ok() {
            defer_show(any, cx);
            return true;
        }
        *slot(cx.global_mut::<AppState>()) = None;
    }
    false
}

pub fn open_welcome_window(cx: &mut App) {
    if raise_existing(cx, |state| &mut state.welcome_window) {
        return;
    }
    let options = dialog_options("Welcome", 432., 392., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(WelcomeDialog::new));
    if let Ok((handle, _)) = opened {
        cx.global_mut::<AppState>().welcome_window = Some(handle);
        defer_show(handle, cx);
    }
}

pub fn open_about_window(cx: &mut App) {
    if raise_existing(cx, |state| &mut state.about_window) {
        return;
    }
    let options = dialog_options("About picViewerApp", 380., 370., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(AboutDialog::new));
    if let Ok((handle, _)) = opened {
        cx.global_mut::<AppState>().about_window = Some(handle);
        defer_show(handle, cx);
    }
}

pub fn open_info_window(cx: &mut App, info: FileInfo) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.info_window, state.info_view.clone())
    };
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
        state.info_window = Some(handle);
        state.info_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_rename_window(cx: &mut App, path: PathBuf, file_name: String) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.prompt_window, state.prompt_view.clone())
    };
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
        state.prompt_window = Some(handle);
        state.prompt_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_open_url_window(cx: &mut App) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.prompt_window, state.prompt_view.clone())
    };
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
        state.prompt_window = Some(handle);
        state.prompt_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_open_with_window(cx: &mut App) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.open_with_window, state.open_with_view.clone())
    };
    if let (Some(window), Some(view)) = (window, view) {
        let visible = window
            .update(cx, |_, window, _| window.is_visible())
            .unwrap_or(false);
        if visible {
            defer_show(window, cx);
            return;
        }
        view.update(cx, |this, cx| this.reset(cx));
        defer_show(window, cx);
        return;
    }
    let options = dialog_options("Open With", 460., 330., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| cx.new(OpenWithDialog::new));
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.open_with_window = Some(handle);
        state.open_with_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_delete_confirmation(cx: &mut App, path: PathBuf, file_name: String, permanent: bool) {
    let platform = crate::platform::current();
    let show_checkbox = !permanent && app_state::state(cx).settings().ask_delete;
    let message = if permanent {
        format!("Are you sure you want to delete {file_name} permanently? This can't be undone.")
    } else {
        format!(
            "Are you sure you want to move {file_name} to the {}?",
            platform.trash_name()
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
        (state.message_window, state.message_view.clone())
    };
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
        let _ = window.update(cx, |_, window, _| window.set_window_title("Delete"));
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
        state.message_window = Some(handle);
        state.message_view = Some(view);
        defer_show(handle, cx);
    }
}

/// Execute a confirmed delete against the current main window.
pub fn perform_delete(cx: &mut App, path: PathBuf, permanent: bool, remember: bool) {
    if remember && !permanent {
        let state = cx.global_mut::<AppState>();
        state.prefs.options.ask_delete = false;
        state.save();
    }
    if let Some(view) = cx.global::<AppState>().main_view.clone() {
        view.update(cx, |main, cx| main.perform_delete(path, permanent, cx));
    }
}

/// Rename the current file and update the viewer.
pub fn perform_rename(cx: &mut App, path: PathBuf, new_name: String) {
    let Some(parent) = path.parent() else {
        open_alert(cx, "Could not determine the file's folder.".to_string());
        return;
    };
    if !crate::platform::current().is_valid_file_name(&new_name) {
        open_alert(
            cx,
            "The file name is not valid on this platform.".to_string(),
        );
        return;
    }
    let target = parent.join(&new_name);
    if target == path {
        return;
    }
    if target.exists() && !same_file(&path, &target) {
        open_alert(
            cx,
            format!("A file named {} already exists.", target.display()),
        );
        return;
    }
    if let Err(error) = crate::platform::current().rename(&path, &target) {
        open_alert(cx, error);
        return;
    }
    if let Some(view) = cx.global::<AppState>().main_view.clone() {
        view.update(cx, |main, cx| main.perform_rename(path, target, cx));
    }
}

fn same_file(left: &std::path::Path, right: &std::path::Path) -> bool {
    match (
        std::fs::canonicalize(left).ok(),
        std::fs::canonicalize(right).ok(),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Show a simple OK-only error dialog, reusing the message window slot.
pub fn open_alert(cx: &mut App, message: String) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.message_window, state.message_view.clone())
    };
    if let (Some(window), Some(view)) = (window, view) {
        let _ = window.update(cx, |_, window, _| window.set_window_title("Error"));
        view.update(cx, |this, cx| this.reset_alert(message, cx));
        defer_show(window, cx);
        return;
    }

    let options = dialog_options("Error", 460., 170., cx);
    let opened = gpui_kit::open_window(options, cx, |_, cx| {
        cx.new(move |cx| MessageDialog::new_alert(message, cx))
    });
    if let Ok((handle, view)) = opened {
        let state = cx.global_mut::<AppState>();
        state.message_window = Some(handle);
        state.message_view = Some(view);
        defer_show(handle, cx);
    }
}

/// Show the native multi-file picker and route the selection into windows.
pub fn open_file_dialog(cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Open Images".into()),
    });

    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            let mut paths = paths;
            if paths.is_empty() {
                return;
            }
            let first = paths.remove(0);
            let main_view = cx.update(|cx| cx.global::<AppState>().main_view.clone());
            if let Some(view) = main_view {
                let _ = view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
            } else {
                cx.update(|cx| {
                    open_main_window(cx, Some(first));
                });
            }
            for path in paths {
                cx.update(|cx| {
                    open_main_window(cx, Some(path));
                });
            }
        }
        Ok(Ok(None)) => {}
        Ok(Err(error)) => {
            cx.update(|cx| open_alert(cx, format!("Could not open file dialog: {error}")));
        }
        Err(_) => {}
    })
    .detach();
}

fn active_window(cx: &mut App) -> Option<gpui_kit::AnyWindowHandle> {
    cx.active_window()
}

fn close_window(cx: &mut App) {
    if let Some(handle) = active_window(cx) {
        let _ = handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
    }
}

fn close_all_windows(cx: &mut App) {
    let windows = cx.windows();
    for handle in windows {
        let _ = handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
    }
}

fn clear_recents(cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    state.prefs.recents.clear();
    state.save();
    refresh_menus(cx);
}

pub fn register_global_actions(cx: &mut App) {
    cx.on_action(|_: &actions::Quit, cx| {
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
        if let Some(handle) = cx.active_window() {
            let _ = handle.update(cx, |_, window, _| window.minimize_window());
        }
    });
    cx.on_action(|_: &actions::ZoomWindow, cx| {
        if let Some(handle) = cx.active_window() {
            let _ = handle.update(cx, |_, window, _| window.zoom_window());
        }
    });
    cx.on_action(|_: &actions::BringAllToFront, cx| {
        cx.activate(true);
    });
    cx.on_action(|_: &actions::Open, cx| {
        open_file_dialog(cx);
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
