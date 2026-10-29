//! Window lifecycle and application wiring.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, PathPromptOptions, TitlebarOptions,
    WindowBounds, WindowKind, WindowOptions, http_client::AsyncBody, point, px, size,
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
        progress::ProgressDialog,
        prompt::PromptDialog,
        welcome::WelcomeDialog,
    },
    main_window::MainWindow,
};

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        show_cli_text(&format!(
            "picViewerApp {}\n\nUsage: picViewerApp [options] [file ...]\n\nOptions:\n  -h, --help       Show this help\n  -V, --version    Show the version\n      --settings   Open Settings on launch\n      --welcome    Open Welcome on launch\n      --about      Open About on launch",
            crate::theme::APP_VERSION
        ));
        return;
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        show_cli_text(&format!("picViewerApp {}", crate::theme::APP_VERSION));
        return;
    }
    crate::log_info!("starting picViewerApp {}", crate::theme::APP_VERSION);
    cleanup_stale_temp_files();
    let open_settings = args.iter().any(|arg| arg == "--settings");
    let open_welcome = args.iter().any(|arg| arg == "--welcome");
    let open_about = args.iter().any(|arg| arg == "--about");
    let (open_tx, mut open_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let application = gpui_kit::application();
    application.on_open_urls(move |urls| {
        let _ = open_tx.unbounded_send(urls);
    });
    application.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        crate::load_fonts(cx);
        app_state::init(cx);
        crate::i18n::init(&app_state::state(cx).prefs.options.language);

        register_global_actions(cx);
        let quit_subscription = cx.on_app_quit(|cx| {
            save_active_window_geometry(cx);
            async {}
        });
        cx.global_mut::<AppState>().quit_subscription = Some(quit_subscription);
        rebind_keys(cx);
        cx.spawn(async move |cx| {
            use futures::StreamExt as _;
            while let Some(urls) = open_rx.next().await {
                cx.update(move |cx| handle_open_urls(cx, urls));
            }
        })
        .detach();
        cx.set_menus(app_menu::build(cx));
        install_dock_menu(cx);

        let initial_files: Vec<PathBuf> = std::env::args()
            .skip(1)
            .filter(|arg| !arg.starts_with('-'))
            .map(PathBuf::from)
            .collect();
        let mut files = initial_files.into_iter();
        let first = files.next();
        open_main_window(cx, first);
        for path in files {
            open_main_window(cx, Some(path));
        }

        if !app_state::state(cx).prefs.first_launch {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.first_launch = true;
                state.prefs.config_version = crate::theme::APP_VERSION.to_string();
                state.save();
            }
            open_welcome_window(cx);
        }

        if app_state::state(cx).settings().update_notifications {
            check_updates(cx, true);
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

fn handle_open_urls(cx: &mut App, urls: Vec<String>) {
    let mut paths = Vec::new();
    for url in urls {
        if url.starts_with("file://") {
            if let Ok(parsed) = url::Url::parse(&url)
                && let Ok(path) = parsed.to_file_path()
            {
                paths.push(path);
            }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            open_url(cx, url);
        }
    }
    let mut paths = paths.into_iter();
    if let Some(first) = paths.next() {
        // Finder opens a file into a window; qView only reuses an empty one
        // when the launch came from a "new document" style entry point.
        if let Some(view) = active_main_view(cx) {
            view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
        } else {
            open_main_window(cx, Some(first));
        }
    }
    for path in paths {
        open_main_window(cx, Some(path));
    }
}

/// Dock menu, mirroring qView's New Window + Open entries.
fn install_dock_menu(cx: &mut App) {
    use gpui_kit::MenuItem;

    cx.set_dock_menu(vec![
        MenuItem::action(crate::i18n::t("New Window"), actions::NewWindow),
        MenuItem::action(crate::i18n::t("Open..."), actions::Open),
    ]);
}

pub fn rebind_keys(cx: &mut App) {
    let shortcut_map = app_state::state(cx).prefs.shortcuts.clone();
    cx.clear_key_bindings();
    cx.bind_keys(actions::build_key_bindings(&shortcut_map));
}

/// The window currently showing `path`, if any. This keeps dialogs and
/// background operations attached to the window that opened them even when
/// another main window becomes active.
pub fn view_for_image_path(cx: &App, path: &std::path::Path) -> Option<Entity<MainWindow>> {
    cx.global::<AppState>()
        .main_windows
        .clone()
        .into_iter()
        .find(|view| {
            view.downgrade()
                .read_with(cx, |main, _| main.image_path_ref() == Some(path))
                .unwrap_or(false)
        })
}

/// Split selected paths into images and everything else (directories included).
fn filter_selected_images(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut images = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        if path.is_dir() || crate::image_document::is_image_path(&path) {
            images.push(path);
        } else {
            skipped.push(path);
        }
    }
    (images, skipped)
}

/// Directory to start file dialogs in: the last used one, else the current
/// image's folder, else the home directory.
pub fn dialog_directory(cx: &App, fallback: Option<&std::path::Path>) -> PathBuf {
    let state = cx.global::<AppState>();
    if let Some(dir) = state.prefs.last_file_dialog_dir.as_ref()
        && std::path::Path::new(dir).is_dir()
    {
        return PathBuf::from(dir);
    }
    if let Some(dir) = fallback
        && let Some(parent) = dir.parent()
    {
        return parent.to_path_buf();
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Remember the folder a save/open dialog ended in.
pub fn remember_dialog_directory(cx: &mut App, path: &std::path::Path) {
    let directory = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_default()
    };
    if directory.as_os_str().is_empty() {
        return;
    }
    let state = cx.global_mut::<AppState>();
    let value = directory.display().to_string();
    if state.prefs.last_file_dialog_dir.as_ref() != Some(&value) {
        state.prefs.last_file_dialog_dir = Some(value);
        state.save();
    }
}

/// The main window that actions should target. Prefer the window that most
/// recently rendered while active, then the most recently opened one.
pub fn active_main_view(cx: &App) -> Option<Entity<MainWindow>> {
    let state = cx.global::<AppState>();
    if let Some(view) = state.active_main.clone()
        && entity_is_alive(&view, cx)
    {
        return Some(view);
    }
    state
        .main_windows
        .iter()
        .rev()
        .find(|view| entity_is_alive(view, cx))
        .cloned()
}

/// Open a recent file in a window that has no image yet, matching qView's
/// `getMainWindow(shouldBeEmpty)` behavior.
pub fn open_recent(cx: &mut App, index: usize) {
    let path = cx
        .global::<AppState>()
        .prefs
        .recents
        .get(index)
        .map(|recent| PathBuf::from(&recent.path));
    let Some(path) = path else {
        return;
    };
    if let Some(view) = aim_main_view(cx) {
        view.update(cx, |main, cx| main.open_path_from_dialog(path, cx));
    } else {
        open_main_window(cx, Some(path));
    }
}

/// A main window that is not currently showing an image. qView prefers such a
/// window for Open URL / Open Recent so an existing image is not replaced.
pub fn empty_main_view(cx: &App) -> Option<Entity<MainWindow>> {
    cx.global::<AppState>()
        .main_windows
        .clone()
        .into_iter()
        .filter(|view| entity_is_alive(view, cx))
        .find(|view| {
            view.downgrade()
                .read_with(cx, |main, _| !main.has_image())
                .unwrap_or(false)
        })
}

/// Prefer an empty window, then the active one.
pub fn aim_main_view(cx: &App) -> Option<Entity<MainWindow>> {
    empty_main_view(cx).or_else(|| active_main_view(cx))
}

pub fn entity_is_alive(view: &Entity<MainWindow>, cx: &App) -> bool {
    view.downgrade().read_with(cx, |_, _| ()).is_ok()
}

/// Drop references to closed main windows and repair `active_main`.
pub fn prune_main_windows(cx: &mut App) {
    let windows = cx.global::<AppState>().main_windows.clone();
    let alive: Vec<Entity<MainWindow>> = windows
        .into_iter()
        .filter(|view| view.downgrade().read_with(cx, |_, _| ()).is_ok())
        .collect();
    let alive_ids: Vec<_> = alive.iter().map(|view| view.entity_id()).collect();
    let state = cx.global_mut::<AppState>();
    state.window_titles.retain(|id, _| alive_ids.contains(id));
    state.main_windows = alive.clone();
    let active_alive = state
        .active_main
        .as_ref()
        .map(|view| {
            alive
                .iter()
                .any(|candidate| candidate.entity_id() == view.entity_id())
        })
        .unwrap_or(false);
    if !active_alive {
        state.active_main = alive.last().cloned();
    }
}

/// Raise the Nth main window, mirroring AppKit's Window menu entries.
pub fn focus_main_window(cx: &mut App, index: usize) {
    let target = cx
        .global::<AppState>()
        .main_windows
        .get(index)
        .cloned()
        .filter(|view| entity_is_alive(view, cx));
    let Some(target) = target else {
        return;
    };
    cx.global_mut::<AppState>().active_main = Some(target.clone());
    // No `Window` handle is available from an app-level action, so fall back to
    // the App-level update that only re-renders; AppKit already knows the window
    // from the menu item's target.
    target.update(cx, |_, cx| cx.notify());
}

/// Persist the active main window's frame. Used by Cmd+Q/AppleScript quit,
/// where no window-close callback runs.
pub fn save_active_window_geometry(cx: &mut App) {
    let handles = cx.windows();
    let handle = cx
        .active_window()
        .filter(|handle| handle.root_entity_type_name().contains("MainWindow"))
        .or_else(|| {
            handles
                .into_iter()
                .find(|handle| handle.root_entity_type_name().contains("MainWindow"))
        });
    let Some(handle) = handle else {
        return;
    };
    let Ok(bounds) = handle.update(cx, |_, window, _| window.bounds()) else {
        return;
    };
    let state = cx.global_mut::<AppState>();
    state.prefs.window_geometry = Some(crate::settings::WindowGeometry {
        x: bounds.origin.x.as_f32(),
        y: bounds.origin.y.as_f32(),
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
    });
    state.save();
}

pub fn refresh_menus(cx: &mut App) {
    prune_main_windows(cx);
    cx.global_mut::<AppState>().prefs.audit_recents();
    cx.set_menus(app_menu::build(cx));
}

/// Let every other main window release cache entries when the process-wide
/// budget is exceeded. The caller has already trimmed its own cache.
pub(crate) fn trim_other_window_caches(cx: &mut App, except: gpui_kit::EntityId) {
    let views = cx.global::<AppState>().main_windows.clone();
    for view in views {
        if view.entity_id() == except {
            continue;
        }
        view.update(cx, |window, _| window.trim_cache());
    }
}

pub fn open_main_window(cx: &mut App, file: Option<PathBuf>) -> gpui_kit::Entity<MainWindow> {
    prune_main_windows(cx);
    let geometry = cx
        .global::<AppState>()
        .prefs
        .window_geometry
        .clone()
        .filter(|geometry| geometry.width >= 160. && geometry.height >= 120.);
    let bounds = geometry
        .map(|geometry| {
            WindowBounds::Windowed(Bounds::new(
                point(px(geometry.x), px(geometry.y)),
                size(px(geometry.width), px(geometry.height)),
            ))
        })
        .unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(None, size(px(640.), px(480.)), cx))
        });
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
        state.active_main = Some(view.clone());
        if !state
            .main_windows
            .iter()
            .any(|existing| existing.entity_id() == view.entity_id())
        {
            state.main_windows.push(view.clone());
        }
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
    // Dismissed dialogs leave a dead handle behind on Windows/Linux; forget it
    // so the window is rebuilt below instead of silently failing to show.
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.options_window = None;
        state.options_view = None;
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
            state.options_window = Some(handle);
            state.options_view = Some(view);
            defer_show(handle, cx);
        }
        Err(error) => crate::log_error!("could not open Settings window: {error:?}"),
    }
}

fn dialog_options(title: &'static str, width: f32, height: f32, cx: &mut App) -> WindowOptions {
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx));
    WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(crate::i18n::t(title).into()),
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

/// Remove `picviewer-url-*` files left behind by a crash. Only files older than
/// a day are removed, so a concurrently running instance is not disturbed.
fn cleanup_stale_temp_files() {
    const MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with("picviewer-url-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if now
            .duration_since(modified)
            .map(|age| age > MAX_AGE)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Where `--help` / `--version` text goes.
///
/// Released Windows builds use the GUI subsystem and therefore have no console,
/// so the text has to come back as a dialog; everywhere else it stays on stdout.
fn show_cli_text(text: &str) {
    #[cfg(all(windows, not(debug_assertions)))]
    crate::platform::message_box("picViewerApp", text);
    #[cfg(not(all(windows, not(debug_assertions))))]
    println!("{text}");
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

/// Show the progress window on the next tick, unless the transfer finished (a
/// very fast download) or a newer transfer took the window over.
fn show_progress_when_ready(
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
        state.about_window = Some(handle);
        state.about_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_info_window(cx: &mut App, info: FileInfo) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.info_window, state.info_view.clone())
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.info_window = None;
        state.info_view = None;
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
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.prompt_window = None;
        state.prompt_view = None;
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
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.prompt_window = None;
        state.prompt_view = None;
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
        state.prompt_window = Some(handle);
        state.prompt_view = Some(view);
        defer_show(handle, cx);
    }
}

pub fn open_open_with_window(cx: &mut App, path: PathBuf) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.open_with_window, state.open_with_view.clone())
    };
    let apps = crate::platform::current().list_open_with_apps(&path, None);
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.open_with_window = None;
        state.open_with_view = None;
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
        state.open_with_window = Some(handle);
        state.open_with_view = Some(view);
        defer_show(handle, cx);
    }
}

/// Pick an arbitrary application bundle for "Other…".
pub fn choose_open_with_app(cx: &mut App, target: PathBuf) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: true,
        multiple: false,
        prompt: Some(crate::i18n::t("Choose an application").into()),
    });
    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            let Some(app) = paths.first() else {
                return;
            };
            let app = app.clone();
            let target = target.clone();
            cx.update(move |cx| {
                if let Err(error) = crate::platform::current().open_with(&target, &app) {
                    open_alert(cx, error);
                }
            });
        }
        Ok(Err(error)) => {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not open app picker: {}", &[&error.to_string()]),
                )
            });
        }
        _ => {}
    })
    .detach();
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
        (state.message_window, state.message_view.clone())
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.message_window = None;
        state.message_view = None;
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
    if let Some(view) = view_for_image_path(cx, &path).or_else(|| active_main_view(cx)) {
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
            crate::i18n::tf(
                "A file named {} already exists.",
                &[&target.display().to_string()],
            ),
        );
        return;
    }
    if let Err(error) = crate::platform::current().rename(&path, &target) {
        open_alert(cx, error);
        return;
    }
    if let Some(view) = view_for_image_path(cx, &path).or_else(|| active_main_view(cx)) {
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

/// Download an image URL to a temporary file and open it.
///
/// Mirrors qView's Open URL flow: a cancellable progress window, a size cap, and
/// validation of the downloaded bytes before they reach the viewer.
pub fn open_url(cx: &mut App, url: String) {
    const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
    const CHUNK: usize = 64 * 1024;

    if !url.starts_with("http://") && !url.starts_with("https://") {
        open_alert(
            cx,
            "Only http:// and https:// URLs are supported.".to_string(),
        );
        return;
    }

    let (progress_window, progress_view, cancelled, generation) = open_download_progress(cx);
    let request = cx.http_client().get(&url, AsyncBody::empty(), true);
    cx.spawn(async move |cx| {
        use futures::AsyncReadExt;

        let outcome: Result<Option<PathBuf>, String> = async {
            let mut response = request.await.map_err(|error| {
                crate::i18n::tf("Could not download image: {}", &[&error.to_string()])
            })?;
            if !response.status().is_success() {
                return Err(crate::i18n::tf(
                    "Download failed with HTTP {}.",
                    &[&response.status().to_string()],
                ));
            }
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            let total = response
                .headers()
                .get("content-length")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            // Fail before downloading anything when the server already says the
            // body is too large.
            if total.is_some_and(|total| total > MAX_DOWNLOAD) {
                return Err("Image download exceeded 64 MB.".to_string());
            }

            let body = response.body_mut();
            let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(MAX_DOWNLOAD) as usize);
            let mut buffer = vec![0u8; CHUNK];
            let mut received = 0u64;
            loop {
                if cancelled.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                let read = body.read(&mut buffer).await.map_err(|error| {
                    crate::i18n::tf("Could not read image: {}", &[&error.to_string()])
                })?;
                if read == 0 {
                    break;
                }
                received = received.saturating_add(read as u64);
                if received > MAX_DOWNLOAD {
                    return Err("Image download exceeded 64 MB.".to_string());
                }
                bytes.extend_from_slice(&buffer[..read]);
                if let Some(view) = &progress_view {
                    view.update(cx, |dialog, cx| {
                        dialog.set_progress(generation, received, total, cx);
                    });
                }
            }
            if cancelled.load(Ordering::SeqCst) {
                return Ok(None);
            }

            // Trust the bytes, not the server's Content-Type.
            let mime = crate::image_document::sniff_image(&bytes)
                .ok_or_else(|| "Downloaded data is not a supported image.".to_string())?;
            let extension = image_extension_from(mime, &content_type, &url);
            let path = std::env::temp_dir().join(format!(
                "picviewer-url-{}.{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0),
                extension
            ));
            std::fs::write(&path, &bytes).map_err(|error| {
                crate::i18n::tf("Could not save downloaded image: {}", &[&error.to_string()])
            })?;
            // Keep downloaded images private to the current user.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            if cancelled.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&path);
                return Ok(None);
            }
            Ok(Some(path))
        }
        .await;

        // Only the transfer that still owns the window may finish and hide it.
        let owns_window = progress_view
            .as_ref()
            .map(|view| view.read_with(cx, |dialog, _| dialog.owns(generation)))
            .unwrap_or(true);
        if owns_window {
            if let Some(view) = &progress_view {
                view.update(cx, |dialog, _cx| dialog.finish());
            }
            if let Some(window) = progress_window {
                let _ = window.update(cx, |_, window, _| crate::ui::window::hide_window(window));
            }
        }
        match outcome {
            Ok(Some(path)) => {
                cx.update(move |cx| {
                    if let Some(view) = aim_main_view(cx) {
                        let path = path.clone();
                        view.update(cx, |main, cx| main.open_temporary_path(path, cx));
                    } else {
                        open_main_window(cx, Some(path));
                    }
                });
            }
            Ok(None) => {}
            Err(message) => {
                cx.update(|cx| open_alert(cx, message));
            }
        }
    })
    .detach();
}

/// Show (or reuse) the download progress window and return its cancel flag.
fn open_download_progress(
    cx: &mut App,
) -> (
    Option<AnyWindowHandle>,
    Option<Entity<ProgressDialog>>,
    Arc<AtomicBool>,
    u64,
) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let generation = {
        let state = cx.global_mut::<AppState>();
        state.progress_generation = state.progress_generation.wrapping_add(1);
        state.progress_generation
    };
    // Abort whatever the window was showing before it is reused.
    if let Some(previous) = cx.global::<AppState>().progress_cancel.clone() {
        previous.store(true, Ordering::SeqCst);
    }
    let existing = {
        let state = cx.global::<AppState>();
        match (state.progress_window, state.progress_view.clone()) {
            (Some(window), Some(view)) => Some((window, view)),
            _ => None,
        }
    };
    if let Some((window, view)) = existing {
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Open URL..."));
        });
        view.update(cx, |dialog, cx| {
            dialog.reset(cancelled.clone(), generation, "Downloading image...");
            cx.notify();
        });
        cx.global_mut::<AppState>().progress_cancel = Some(cancelled.clone());
        show_progress_when_ready(window, view.clone(), generation, cx);
        return (Some(window), Some(view), cancelled, generation);
    }

    let options = dialog_options("Open URL...", 440., 168., cx);
    let opened = gpui_kit::open_window(options, cx, {
        let cancelled = cancelled.clone();
        move |_, cx| {
            cx.new(move |cx| {
                ProgressDialog::new("Downloading image...", cancelled.clone(), generation, cx)
            })
        }
    });
    match opened {
        Ok((window, view)) => {
            let state = cx.global_mut::<AppState>();
            state.progress_window = Some(window);
            state.progress_view = Some(view.clone());
            state.progress_cancel = Some(cancelled.clone());
            show_progress_when_ready(window, view.clone(), generation, cx);
            (Some(window), Some(view), cancelled, generation)
        }
        Err(_) => (None, None, cancelled, generation),
    }
}

fn image_extension_from(mime: &str, content_type: &str, url: &str) -> String {
    if let Some(extension) = extension_for_mime(mime) {
        return extension.to_string();
    }
    let content_type = content_type.split(';').next().unwrap_or("").trim();
    if let Some(extension) = extension_for_mime(content_type) {
        return extension.to_string();
    }
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    std::path::Path::new(without_query)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_else(|| "img".to_string())
}

fn extension_for_mime(mime: &str) -> Option<&'static str> {
    Some(match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/heic" => "heic",
        "image/jp2" => "jp2",
        "image/jxl" => "jxl",
        "image/x-icon" => "ico",
        "image/x-portable-anymap" => "pnm",
        "image/vnd-ms.dds" => "dds",
        "image/qoi" => "qoi",
        "image/vnd.radiance" => "hdr",
        "image/x-exr" => "exr",
        "image/x-farbfeld" => "ff",
        "image/x-tga" => "tga",
        _ => return None,
    })
}

/// Query a small JSON update feed. The feed URL is supplied at runtime so the
/// app stays independent of a particular hosting provider.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn check_for_updates(cx: &mut App) {
    check_updates(cx, false);
}

/// `startup` mirrors qView's 4-hour throttled startup check.
pub fn check_updates(cx: &mut App, startup: bool) {
    const STARTUP_INTERVAL_SECS: i64 = 4 * 3600;
    if startup {
        let now = unix_now();
        if let Some(last) = cx.global::<AppState>().prefs.last_update_check
            && now.saturating_sub(last) < STARTUP_INTERVAL_SECS
        {
            return;
        }
    }
    let Ok(feed) = std::env::var("PICVIEWER_UPDATE_URL") else {
        open_alert(
            cx,
            "No update feed is configured. Set PICVIEWER_UPDATE_URL to a JSON feed with version and url fields."
                .to_string(),
        );
        return;
    };
    let request = cx.http_client().get(&feed, AsyncBody::empty(), true);
    cx.spawn(async move |cx| {
        use futures::AsyncReadExt;

        let response = match request.await {
            Ok(response) => response,
            Err(error) => {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf("Could not check for updates: {}", &[&error.to_string()]),
                    )
                });
                return;
            }
        };
        if !response.status().is_success() {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "Update feed returned HTTP {}.",
                        &[&response.status().to_string()],
                    ),
                )
            });
            return;
        }
        let mut response = response;
        let mut body = Vec::new();
        if let Err(error) = response
            .body_mut()
            .take(1024 * 1024)
            .read_to_end(&mut body)
            .await
        {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not read update feed: {}", &[&error.to_string()]),
                )
            });
            return;
        }
        let parsed: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf("Invalid update feed: {}", &[&error.to_string()]),
                    )
                });
                return;
            }
        };
        let parsed_latest_version = parsed
            .get("version")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let now = unix_now();
        cx.update(move |cx| {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.last_update_check = Some(now);
                state.latest_update_version = parsed_latest_version.clone();
                state.save();
            }
            if let Some(view) = cx.global::<AppState>().about_view.clone() {
                view.update(cx, |dialog, cx| {
                    dialog.set_latest_version(parsed_latest_version.clone(), cx);
                });
            }
        });
        let latest = parsed
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let download = parsed
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        cx.update(move |cx| {
            if latest.is_empty() {
                open_alert(cx, "Update feed did not contain a version.".to_string());
            } else if version_is_newer(&latest, crate::theme::APP_VERSION) {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "picViewerApp {} is available (current {}).\n{}",
                        &[&latest, crate::theme::APP_VERSION, &download],
                    ),
                );
            } else {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "picViewerApp {} is up to date.",
                        &[crate::theme::APP_VERSION],
                    ),
                );
            }
        });
    })
    .detach();
}

fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parse(value: &str) -> Vec<u64> {
        value
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    }
    let mut candidate = parse(candidate);
    let mut current = parse(current);
    let length = candidate.len().max(current.len());
    candidate.resize(length, 0);
    current.resize(length, 0);
    candidate > current
}

/// Show a simple OK-only error dialog, reusing the message window slot.
pub fn open_alert(cx: &mut App, message: String) {
    let (window, view) = {
        let state = cx.global::<AppState>();
        (state.message_window, state.message_view.clone())
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() {
        let state = cx.global_mut::<AppState>();
        state.message_window = None;
        state.message_view = None;
    }
    if let (Some(window), Some(view)) = (window, view) {
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Error"))
        });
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
        prompt: Some(crate::i18n::t("Open Images").into()),
    });

    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            if paths.is_empty() {
                return;
            }
            if let Some(chosen) = paths.first().cloned() {
                cx.update(|cx| remember_dialog_directory(cx, &chosen));
            }
            // GPUI's prompt has no name filters, so apply qView's extension
            // filter after the fact and tell the user what was skipped.
            let (paths, skipped) = filter_selected_images(paths);
            if !skipped.is_empty() {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf(
                            "Skipped {} unsupported file(s).",
                            &[&skipped.len().to_string()],
                        ),
                    );
                });
            }
            let mut paths = paths.into_iter();
            let Some(first) = paths.next() else {
                return;
            };
            let main_view = cx.update(|cx| crate::windows::active_main_view(cx));
            if let Some(view) = main_view {
                view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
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
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not open file dialog: {}", &[&error.to_string()]),
                )
            });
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
        if let Some(handle) = cx.active_window() {
            let _ = handle.update(cx, |_, window, _| window.minimize_window());
        }
    });
    cx.on_action(|_: &actions::ZoomWindow, cx| {
        if let Some(handle) = cx.active_window() {
            let _ = handle.update(cx, |_, window, _| window.zoom_window());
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
        cx.activate(true);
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

    cx.on_action(|_: &actions::CheckForUpdates, cx| {
        check_for_updates(cx);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_versions_compare_numerically() {
        assert!(version_is_newer("0.2.0", "0.1.0"));
        assert!(version_is_newer("v0.1.10", "0.1.9"));
        assert!(!version_is_newer("0.1.0", "0.1.0"));
        assert!(!version_is_newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn image_extensions_prefer_sniffed_mime() {
        assert_eq!(
            image_extension_from("image/png", "image/jpeg; charset=binary", ""),
            "png"
        );
        assert_eq!(
            image_extension_from("image/x-unknown", "image/jpeg; charset=binary", ""),
            "jpg"
        );
        assert_eq!(
            image_extension_from("", "", "https://example.com/a.PNG?x=1"),
            "png"
        );
        assert_eq!(
            image_extension_from("image/x-unknown", "", "https://example.com/image"),
            "img"
        );
    }
}
