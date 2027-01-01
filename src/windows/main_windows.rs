//! Main-window registry, opening and action routing.

use crate::app_menu;
use crate::app_state::AppState;
use crate::main_window::MainWindow;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, WindowBounds, WindowOptions, point, px, size,
};
use std::path::PathBuf;

/// The window currently showing `path`, if any. This keeps dialogs and
/// background operations attached to the window that opened them even when
/// another main window becomes active.
pub fn view_for_image_path(cx: &App, path: &std::path::Path) -> Option<Entity<MainWindow>> {
    cx.global::<AppState>()
        .windows
        .main_windows
        .clone()
        .into_iter()
        .find(|view| {
            view.downgrade()
                .read_with(cx, |main, _| main.image_path_ref() == Some(path))
                .unwrap_or(false)
        })
}
/// Remembered dialog directory, skipped without a stat when it lives on a
/// network volume.
///
/// Local folders are still checked with a cheap `is_dir`; a network path is
/// returned as-is because `is_dir` there performs SMB I/O and was measured
/// blocking for seconds to tens of seconds while the share was asleep. The
/// platform dialog layer probes network directories on its worker thread with
/// a short timeout before handing one to the dialog.
fn remembered_dialog_dir(dir: Option<&str>) -> Option<&str> {
    let dir = dir?;
    let path = std::path::Path::new(dir);
    if crate::platform::current().is_network_path(path) || path.is_dir() {
        Some(dir)
    } else {
        None
    }
}

/// Directory to start file dialogs in: the last used one, else the current
/// image's folder, else the home directory.
pub fn dialog_directory(cx: &App, fallback: Option<&std::path::Path>) -> PathBuf {
    let state = cx.global::<AppState>();
    if let Some(dir) = remembered_dialog_dir(state.prefs.last_file_dialog_dir.as_deref()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = fallback
        && let Some(parent) = dir.parent()
    {
        return parent.to_path_buf();
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Starting folder for save dialogs: the last used directory, falling back to
/// the platform Downloads folder on first use.
pub fn save_dialog_directory(cx: &App) -> PathBuf {
    let state = cx.global::<AppState>();
    if let Some(dir) = remembered_dialog_dir(state.prefs.last_file_dialog_dir.as_deref()) {
        return PathBuf::from(dir);
    }
    crate::platform::current()
        .downloads_dir()
        .unwrap_or_else(|| dialog_directory(cx, None))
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
    if let Some(view) = state.windows.active_main.clone()
        && entity_is_alive(&view)
    {
        return Some(view);
    }
    state
        .windows
        .main_windows
        .iter()
        .rev()
        .find(|view| entity_is_alive(view))
        .cloned()
}

/// Main-window handles that still exist, in creation order.
///
/// Matched through the registry's entity ids rather than the root type name: a
/// rename, or a similar type such as `MainWindowPreview`, would silently break
/// a string comparison.
fn main_window_handles(cx: &mut App) -> Vec<AnyWindowHandle> {
    let ids: Vec<gpui_kit::EntityId> = cx
        .global::<AppState>()
        .windows
        .main_windows
        .iter()
        .map(|view| view.entity_id())
        .collect();
    cx.windows()
        .into_iter()
        .filter(|handle| window_entity_id(*handle, cx).is_some_and(|id| ids.contains(&id)))
        .collect()
}

/// Entity id of the `MainWindow` hosted by `handle`.
///
/// The window's root view is gpui-base's `Root` wrapper, so reading
/// `entity_id()` directly from `AnyWindowHandle::update` yields the wrapper's
/// id, not the `MainWindow`'s. Worse, during action dispatch the window is
/// leased and cannot be updated or read at all, so resolve the id from the
/// registry populated when the window was created.
fn window_entity_id(handle: AnyWindowHandle, cx: &App) -> Option<gpui_kit::EntityId> {
    cx.global::<AppState>()
        .windows
        .window_entities
        .get(&handle.window_id())
        .copied()
}

/// The main window that Window-menu commands should act on.
///
/// Menu tracking can leave `cx.active_window()` pointing at nothing (or at a
/// dialog), so fall back to the recorded active main window and then to any
/// live main window.
pub fn active_main_window_handle(cx: &mut App) -> Option<AnyWindowHandle> {
    let active = cx.active_window();
    if let Some(handle) = active
        && is_main_window(handle, cx)
    {
        return Some(handle);
    }
    let active_id = cx
        .global::<AppState>()
        .windows
        .active_main
        .as_ref()
        .map(|view| view.entity_id());
    let handles = main_window_handles(cx);
    handles
        .iter()
        .copied()
        .find(|handle| active_id.is_some() && window_entity_id(*handle, cx) == active_id)
        .or_else(|| handles.first().copied())
}

/// Whether `handle` belongs to a registered main window.
///
/// Used where the root type name would otherwise have to be string-matched
/// (Close Window routing).
pub fn is_main_window(handle: AnyWindowHandle, cx: &mut App) -> bool {
    let Some(id) = window_entity_id(handle, cx) else {
        return false;
    };
    cx.global::<AppState>()
        .windows
        .main_windows
        .iter()
        .any(|view| view.entity_id() == id)
}

/// macOS hides windows on close instead of destroying them. When every main
/// window is hidden, bring the window that new content would target back on
/// screen first; otherwise Open / Open URL / Open Recent would load into an
/// invisible window.
pub fn reveal_main_window_if_needed(cx: &mut App) {
    let handles = main_window_handles(cx);
    if handles.is_empty() {
        return;
    }
    let any_open = handles.iter().any(|handle| {
        handle
            .update(cx, |_, window, _| crate::ui::window::window_is_open(window))
            .unwrap_or(false)
    });
    if any_open {
        return;
    }
    let target_id = cx
        .global::<AppState>()
        .windows
        .active_main
        .as_ref()
        .map(|view| view.entity_id());
    let target = handles
        .iter()
        .copied()
        .find(|handle| target_id.is_some() && window_entity_id(*handle, cx) == target_id)
        .or_else(|| handles.last().copied());
    let Some(target) = target else {
        return;
    };
    let revealed = target.update(cx, |view, window, cx| {
        crate::ui::window::show_window(window);
        window.activate_window();
        let id = view.entity_id();
        cx.notify(id);
        id
    });
    if let Ok(id) = revealed {
        let state = cx.global_mut::<AppState>();
        if let Some(view) = state
            .windows
            .main_windows
            .iter()
            .find(|view| view.entity_id() == id)
            .cloned()
        {
            state.windows.active_main = Some(view);
        }
        cx.activate(true);
    }
}

/// Dock icon click / app reactivation with no visible windows: show the last
/// main window (or open an empty one when none is left) instead of doing
/// nothing, which is the default after hide-on-close.
pub fn reopen_main_window(cx: &mut App) {
    if main_window_handles(cx).is_empty() {
        open_main_window(cx, None);
    } else {
        reveal_main_window_if_needed(cx);
    }
    cx.activate(true);
}

/// Mark the crop window as (in)active so viewer commands show as disabled
/// while it owns the keyboard, then rebuild the menu snapshot.
pub fn set_crop_active(cx: &mut App, active: bool) {
    if cx.global::<AppState>().ui.crop_active == active {
        return;
    }
    {
        let state = cx.global_mut::<AppState>();
        state.ui.crop_active = active;
        if !active {
            state.ui.crop_review = false;
        }
    }
    republish_menu_state(cx);
}

/// Track whether the crop window shows its preview stage (Save Image As is
/// only meaningful there).
pub fn set_crop_review(cx: &mut App, review: bool) {
    if cx.global::<AppState>().ui.crop_review == review {
        return;
    }
    cx.global_mut::<AppState>().ui.crop_review = review;
    if cx.global::<AppState>().ui.crop_active {
        republish_menu_state(cx);
    }
}

/// Mark a dialog window as blocking viewer commands (menus go disabled while
/// it owns the keyboard). Idempotent per window id.
pub fn mark_dialog_blocker(cx: &mut App, id: gpui_kit::WindowId, blocked: bool) {
    let changed = {
        let state = cx.global_mut::<AppState>();
        if blocked {
            state.ui.blocking_dialogs.insert(id)
        } else {
            state.ui.blocking_dialogs.remove(&id)
        }
    };
    if changed {
        republish_menu_state(cx);
    }
}

/// Drop every dialog blocker, e.g. when all windows are hidden at once.
pub fn clear_dialog_blockers(cx: &mut App) {
    if cx.global::<AppState>().ui.blocking_dialogs.is_empty() {
        return;
    }
    cx.global_mut::<AppState>().ui.blocking_dialogs.clear();
    republish_menu_state(cx);
}

/// Refresh the command flags that dialog and crop state drive, then rebuild
/// the native menus.
///
/// Only `crop_active`, `crop_review` and `dialog_active` can change here, and
/// all three live in `AppState`, so the snapshot is refreshed without touching
/// the main window. That matters: callers include action listeners running
/// inside `MainWindow::update` (opening a dialog or the crop window), and
/// reading or updating that entity again would trip GPUI's double-lease panic.
fn republish_menu_state(cx: &mut App) {
    {
        let state = cx.global_mut::<AppState>();
        let dialog_active = !state.ui.blocking_dialogs.is_empty();
        let crop_active = state.ui.crop_active;
        let crop_review = state.ui.crop_review;
        let commands = &mut state.ui.commands;
        commands.dialog_active = dialog_active;
        commands.crop_active = crop_active;
        commands.crop_review = crop_review;
    }
    app_menu::install(cx);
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
    open_recent_path(cx, path);
}

/// Open the last file of the `index`-th recent folder, with the same window
/// targeting as [`open_recent`].
pub fn open_recent_folder(cx: &mut App, index: usize) {
    let path = cx
        .global::<AppState>()
        .prefs
        .folder_recents
        .get(index)
        .map(|recent| PathBuf::from(&recent.path));
    let Some(path) = path else {
        return;
    };
    open_recent_path(cx, path);
}

fn open_recent_path(cx: &mut App, path: PathBuf) {
    reveal_main_window_if_needed(cx);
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
        .windows
        .main_windows
        .clone()
        .into_iter()
        .filter(entity_is_alive)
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
/// Whether the entity still exists.
///
/// Uses `upgrade` instead of a read lease: this is called from contexts that
/// already hold the main window (action listeners run inside
/// `MainWindow::update`), and leasing it again panics. Existence checking does
/// not need to run any code against the entity.
pub fn entity_is_alive(view: &Entity<MainWindow>) -> bool {
    view.downgrade().upgrade().is_some()
}
/// Drop references to closed main windows and repair `active_main`.
pub fn prune_main_windows(cx: &mut App) {
    let windows = cx.global::<AppState>().windows.main_windows.clone();
    let alive: Vec<Entity<MainWindow>> = windows.into_iter().filter(entity_is_alive).collect();
    let alive_ids: Vec<_> = alive.iter().map(|view| view.entity_id()).collect();
    let alive_owners: std::collections::HashSet<u64> =
        alive_ids.iter().map(|id| id.as_u64()).collect();
    let stale_thumbnails = {
        let state = cx.global_mut::<AppState>();
        state
            .windows
            .window_titles
            .retain(|id, _| alive_ids.contains(id));
        state
            .windows
            .window_entities
            .retain(|_, id| alive_ids.contains(id));
        state.windows.main_windows = alive.clone();
        let active_alive = state
            .windows
            .active_main
            .as_ref()
            .map(|view| {
                alive
                    .iter()
                    .any(|candidate| candidate.entity_id() == view.entity_id())
            })
            .unwrap_or(false);
        if !active_alive {
            state.windows.active_main = alive.last().cloned();
        }
        state.services.thumbnails.clear_owners_not(&alive_owners)
    };
    for image in stale_thumbnails {
        cx.drop_image(image, None);
    }
}
/// Raise the Nth main window, mirroring AppKit's Window menu entries.
pub fn focus_main_window(cx: &mut App, index: usize) {
    let target = cx
        .global::<AppState>()
        .windows
        .main_windows
        .get(index)
        .cloned()
        .filter(entity_is_alive);
    let Some(target) = target else {
        return;
    };
    let target_id = target.entity_id();
    let handles = main_window_handles(cx);
    let Some(handle) = handles
        .into_iter()
        .find(|handle| window_entity_id(*handle, cx) == Some(target_id))
    else {
        return;
    };
    cx.global_mut::<AppState>().windows.active_main = Some(target.clone());
    // Action handlers run while the active window is leased; defer the window
    // calls until GPUI has put it back.
    cx.defer(move |cx| {
        let _ = handle.update(cx, |view, window, cx| {
            crate::ui::window::show_window(window);
            window.activate_window();
            cx.notify(view.entity_id());
        });
        cx.activate(true);
        target.update(cx, |_, cx| cx.notify());
    });
}

/// Bring every main window back on screen and bring the app to the front.
pub fn bring_all_main_windows_to_front(cx: &mut App) {
    let handles = main_window_handles(cx);
    cx.defer(move |cx| {
        for handle in handles {
            let _ = handle.update(cx, |view, window, cx| {
                crate::ui::window::show_window(window);
                window.activate_window();
                cx.notify(view.entity_id());
            });
        }
        cx.activate(true);
    });
}
/// Persist the active main window's frame. Used by Cmd+Q/AppleScript quit,
/// where no window-close callback runs.
pub fn save_active_window_geometry(cx: &mut App) {
    let handles = main_window_handles(cx);
    // Quitting while a dialog owns the keyboard leaves `active_window()` on the
    // dialog; fall back to the main window the user last worked in rather than
    // an arbitrary one.
    let active_id = cx
        .global::<AppState>()
        .windows
        .active_main
        .as_ref()
        .map(|view| view.entity_id());
    let handle = cx
        .active_window()
        .filter(|handle| handle.root_entity_type_name().contains("MainWindow"))
        .or_else(|| {
            active_id.and_then(|id| {
                handles
                    .iter()
                    .copied()
                    .find(|handle| window_entity_id(*handle, cx) == Some(id))
            })
        })
        .or_else(|| handles.first().copied());
    let Some(handle) = handle else {
        return;
    };
    // The guide window is a temporary size: keep the frame the user had
    // before it so reopening the app does not start with a small window.
    let (guide_active, normal_bounds) = window_entity_id(handle, cx)
        .and_then(|id| {
            cx.global::<AppState>()
                .windows
                .main_windows
                .iter()
                .find(|view| view.entity_id() == id)
                .map(|view| {
                    view.read_with(cx, |main, _| {
                        (main.is_guide_active(), main.normal_window_bounds())
                    })
                })
        })
        .unwrap_or((false, None));
    let Ok((fullscreen, maximized, current)) = handle.update(cx, |_, window, _| {
        (
            window.is_fullscreen(),
            window.is_maximized(),
            window.bounds(),
        )
    }) else {
        return;
    };
    // Quitting while full screen must not replace the windowed geometry saved
    // before the transition with the screen-sized full-screen frame.
    if fullscreen || guide_active {
        return;
    }
    let bounds = if maximized {
        normal_bounds.unwrap_or(current)
    } else {
        current
    };
    let state = cx.global_mut::<AppState>();
    state.prefs.window_geometry = Some(crate::settings::WindowGeometry {
        x: bounds.origin.x.as_f32(),
        y: bounds.origin.y.as_f32(),
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
        maximized,
    });
    state.save();
}
pub fn refresh_menus(cx: &mut App) {
    prune_main_windows(cx);
    let audit = cx.global_mut::<AppState>().prefs.begin_recents_audit();
    app_menu::install(cx);
    if let Some(paths) = audit {
        spawn_recents_audit(cx, paths);
    }
}
/// Prune missing recents on a background thread, then rebuild the menus only
/// if the list actually changed.
fn spawn_recents_audit(cx: &mut App, paths: Vec<String>) {
    let task = cx.background_executor().spawn(async move {
        paths
            .into_iter()
            .filter(|path| std::path::Path::new(path).is_file())
            .collect::<std::collections::HashSet<_>>()
    });
    cx.spawn(async move |cx| {
        let existing = task.await;
        cx.update(|cx| {
            let changed = {
                let state = cx.global_mut::<AppState>();
                state.prefs.finish_recents_audit(&existing)
            };
            if changed {
                app_menu::install(cx);
                // The guide page's strip reads the per-folder list on render;
                // repaint so pruned entries disappear without waiting for an
                // unrelated event.
                cx.refresh_windows();
            }
        });
    })
    .detach();
}
/// Open the main window and register it once the platform created it.
///
/// `open_window` is a task since gpui-kit 0.13, so the return value arrives on
/// a later turn; callers that need the view await [`open_main_window_task`].
pub fn open_main_window_task(
    cx: &mut App,
    file: Option<PathBuf>,
) -> gpui_kit::Task<Option<gpui_kit::Entity<MainWindow>>> {
    prune_main_windows(cx);
    let geometry = cx
        .global::<AppState>()
        .prefs
        .window_geometry
        .clone()
        .filter(|geometry| geometry.width >= 160. && geometry.height >= 120.);
    let displays: Vec<(f32, f32, f32, f32)> = cx
        .displays()
        .iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            (
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            )
        })
        .collect();
    let primary = cx.primary_display().map(|display| {
        let bounds = display.visible_bounds();
        (
            bounds.origin.x.as_f32(),
            bounds.origin.y.as_f32(),
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        )
    });
    // A fixed-size guide window is created at its target size. Creating it
    // with the saved frame and resizing on the first frame looks the same on
    // X11, but Wayland acknowledges the later resize with a configure for the
    // saved frame, so the window stays large and the setting appears to do
    // nothing.
    let guide_fixed = file.is_none() && cx.global::<AppState>().settings().guide_fixed_size_enabled;
    let bounds = if guide_fixed {
        let (available_width, available_height) = primary
            .map(|(_, _, width, height)| (width, height))
            .unwrap_or((0., 0.));
        WindowBounds::Windowed(Bounds::centered(
            None,
            crate::main_window::guide_window_size(available_width, available_height),
            cx,
        ))
    } else {
        geometry
            .map(|geometry| {
                let saved = (geometry.x, geometry.y, geometry.width, geometry.height);
                let (x, y, width, height) = primary.map_or(saved, |primary| {
                    reachable_window_bounds(saved, &displays, primary)
                });
                WindowBounds::Windowed(Bounds::new(
                    point(px(x), px(y)),
                    size(px(width), px(height)),
                ))
            })
            .unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(640.), px(480.)), cx))
            })
    };
    let has_file = file.is_some();
    let recent_path = file.as_ref().map(|path| path.display().to_string());
    let opened = gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(crate::ui::title_bar::main_titlebar_options()),
            app_owns_titlebar_drag: crate::ui::title_bar::main_owns_drag(),
            focus: true,
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(size(px(160.), px(120.))),
            window_decorations: crate::ui::title_bar::decorations(),
            app_id: Some(crate::theme::APP_ID.into()),
            ..Default::default()
        },
        cx,
        move |_, cx| match file {
            Some(path) => cx.new(|cx| MainWindow::with_image(path, cx)),
            None => cx.new(MainWindow::new),
        },
    );
    cx.spawn(async move |cx| match opened.await {
        Ok((handle, view)) => {
            cx.update(|cx| {
                {
                    let state = cx.global_mut::<AppState>();
                    state.windows.active_main = Some(view.clone());
                    if !state
                        .windows
                        .main_windows
                        .iter()
                        .any(|existing| existing.entity_id() == view.entity_id())
                    {
                        state.windows.main_windows.push(view.clone());
                    }
                    state
                        .windows
                        .window_entities
                        .insert(handle.window_id(), view.entity_id());
                }
                if has_file && let Some(path) = recent_path {
                    let state = cx.global_mut::<AppState>();
                    state.prefs.add_recent(&path);
                    state.save();
                }
                // The Window menu's entries are built from the registry, so
                // every new main window — empty or with a file — must refresh
                // the native menus once it is registered.
                refresh_menus(cx);
            });
            Some(view)
        }
        Err(error) => {
            crate::log_error!("could not open picViewerApp window: {error:?}");
            None
        }
    })
}

pub fn open_main_window(cx: &mut App, file: Option<PathBuf>) {
    // Creation is a task, so the registry stays empty until it runs. Requests
    // arriving while one is being created are queued instead of dropped: a
    // multi-file open calls this in a loop within one tick. Repeated empty
    // "new window" / Dock requests join the pending window.
    let should_start = {
        let windows = &mut cx.global_mut::<AppState>().windows;
        if windows.main_opening {
            if let Some(path) = file {
                windows.pending_main_files.push_back(path);
            }
            return;
        }
        windows.main_opening = true;
        file
    };
    spawn_main_window(cx, should_start);
}

fn spawn_main_window(cx: &mut App, file: Option<PathBuf>) {
    let task = open_main_window_task(cx, file);
    cx.spawn(async move |cx| {
        let _ = task.await;
        cx.update(|cx| {
            let next = {
                let windows = &mut cx.global_mut::<AppState>().windows;
                let next = windows.pending_main_files.pop_front();
                if next.is_none() {
                    windows.main_opening = false;
                }
                next
            };
            if let Some(path) = next {
                spawn_main_window(cx, Some(path));
            }
        });
    })
    .detach();
}

/// Keep a restored window reachable. Saved frames can point at a display that
/// is no longer attached (or a resolution that no longer exists), leaving the
/// window off-screen. When no visible frame still overlaps it, centre a
/// size-capped copy on the primary display.
pub(crate) fn reachable_window_bounds(
    saved: (f32, f32, f32, f32),
    displays: &[(f32, f32, f32, f32)],
    primary: (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    const MIN_VISIBLE_W: f32 = 120.;
    const MIN_VISIBLE_H: f32 = 24.;
    let (x, y, width, height) = saved;
    let reachable = displays.iter().any(|&(vx, vy, vw, vh)| {
        let overlap_w = (x + width).min(vx + vw) - x.max(vx);
        let overlap_h = (y + height).min(vy + vh) - y.max(vy);
        overlap_w >= MIN_VISIBLE_W && overlap_h >= MIN_VISIBLE_H
    });
    let (vx, vy, vw, vh) = primary;
    if reachable || vw <= 0. || vh <= 0. {
        return saved;
    }
    let width = width.min(vw);
    let height = height.min(vh);
    (
        vx + (vw - width) / 2.,
        vy + (vh - height) / 2.,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::reachable_window_bounds;

    const PRIMARY: (f32, f32, f32, f32) = (0., 25., 1440., 875.);

    #[test]
    fn keeps_a_window_that_is_visible() {
        let saved = (200., 180., 900., 600.);
        assert_eq!(reachable_window_bounds(saved, &[PRIMARY], PRIMARY), saved);
    }

    #[test]
    fn keeps_a_partially_visible_window() {
        let saved = (1300., 300., 640., 480.);
        assert_eq!(reachable_window_bounds(saved, &[PRIMARY], PRIMARY), saved);
    }

    #[test]
    fn keeps_bounds_on_a_secondary_display() {
        let secondary = (1440., 0., 2560., 1440.);
        let saved = (1800., 200., 800., 600.);
        assert_eq!(
            reachable_window_bounds(saved, &[PRIMARY, secondary], PRIMARY),
            saved
        );
    }

    #[test]
    fn recentres_a_window_from_a_disconnected_display() {
        let saved = (2200., 200., 800., 600.);
        assert_eq!(
            reachable_window_bounds(saved, &[PRIMARY], PRIMARY),
            (320., 162.5, 800., 600.)
        );
    }

    #[test]
    fn caps_size_when_recentring() {
        let saved = (2200., 200., 3000., 2000.);
        assert_eq!(
            reachable_window_bounds(saved, &[PRIMARY], PRIMARY),
            (0., 25., 1440., 875.)
        );
    }

    #[test]
    fn keeps_saved_bounds_without_display_geometry() {
        let saved = (10., 20., 300., 200.);
        assert_eq!(reachable_window_bounds(saved, &[], (0., 0., 0., 0.)), saved);
    }
}
