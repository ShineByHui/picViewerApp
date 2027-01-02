//! Native application menu, mirroring qView's ActionManager menu bar.

use gpui_kit::{Action, App, Menu, MenuItem, SharedString};

use crate::{
    action_scope::ActionClass,
    actions::*,
    app_state::{self, AppState},
    platform,
};

fn menu(name: &str) -> Menu {
    Menu::new(crate::i18n::t(name))
}

fn menu_action(label: impl Into<SharedString>, item_action: impl Action) -> MenuItem {
    let label: SharedString = label.into();
    MenuItem::action(crate::i18n::t(&label), item_action)
}

/// One "Open With" entry. The app name is never translated; qView uses the
/// bundle's display name verbatim.
fn open_with_action(index: usize, name: &str) -> MenuItem {
    let label: SharedString = name.to_string().into();
    match index {
        0 => MenuItem::action(label, OpenWith0),
        1 => MenuItem::action(label, OpenWith1),
        2 => MenuItem::action(label, OpenWith2),
        3 => MenuItem::action(label, OpenWith3),
        4 => MenuItem::action(label, OpenWith4),
        5 => MenuItem::action(label, OpenWith5),
        6 => MenuItem::action(label, OpenWith6),
        _ => MenuItem::action(label, OpenWith7),
    }
}

/// Install the native menu bar, then decorate Open Recent with system file
/// icons (GPUI menu items carry no image; platforms without a native menu bar
/// draw icons themselves and no-op).
pub fn install(cx: &App) {
    let recents: Vec<String> = {
        let state = app_state::state(cx);
        if state.prefs.options.save_recents {
            state
                .prefs
                .recents
                .iter()
                .take(10)
                .map(|recent| recent.path.clone())
                .collect()
        } else {
            Vec::new()
        }
    };
    cx.set_menus(build(cx));
    // The app owns the Window menu's list; AppKit's automatic one duplicates it
    // and can list hidden dialogs.
    crate::ui::window::detach_windows_menu();
    if !recents.is_empty() {
        platform::current().set_recent_menu_icons(&crate::i18n::t("Open Recent"), &recents);
    }
}

pub fn build(cx: &App) -> Vec<Menu> {
    let state = app_state::state(cx);
    let commands = &state.ui.commands;
    let has_image = commands.has_image;
    let has_file = commands.has_file;
    let has_folder = commands.has_folder;
    let has_animation = commands.has_animation;
    // While the crop window owns the keyboard, viewer/file commands cannot act.
    let crop = commands.crop_active;
    let blocked = crop || commands.dialog_active;
    // Mode-scoped action policy (`action_scope`): the same table that guards
    // the window handlers decides which items stay enabled here, so the menu
    // never offers an action the handler would refuse (gallery targets its
    // highlighted tile, culling blocks document/file commands, and so on).
    let document = has_image && commands.action_allowed(ActionClass::Document);
    let zoom = has_image && commands.action_allowed(ActionClass::Zoom);
    let path_ops = has_file && commands.action_allowed(ActionClass::PathFile);
    let folder = has_folder && commands.action_allowed(ActionClass::Navigation);
    let find = has_folder && commands.action_allowed(ActionClass::Global);
    let animation = has_animation && commands.action_allowed(ActionClass::Document);
    let culling_active = commands.culling_active;
    // Save Image As is the one viewer command the crop review stage offers.
    let save_as_allowed = if crop {
        has_image && !commands.dialog_active && commands.crop_review
    } else {
        document
    };
    let platform = platform::current();
    let macos = cfg!(target_os = "macos");

    let recents = recents_menu(state);
    let recent_folders = recent_folders_menu(state);

    // qView's File menu fills Open With from the applications registered for
    // the current file; mirror that instead of only offering "Other...".
    let mut open_with_items: Vec<MenuItem> = Vec::new();
    if let Some(path) = commands.active_image_path.as_deref() {
        for (index, app) in platform
            .list_open_with_apps(path, Some(8))
            .iter()
            .take(8)
            .enumerate()
        {
            open_with_items.push(open_with_action(index, &app.name));
        }
    }
    if !open_with_items.is_empty() {
        open_with_items.push(MenuItem::separator());
    }
    open_with_items.push(menu_action("Other...", OpenWithOther).disabled(!path_ops));
    // Gate the submenu itself, not just its entries: the in-window menus do the
    // same, and an enabled submenu that only contains a greyed "Other..." reads
    // as "this could work" on macOS.
    let open_with = menu("Open With").items(open_with_items).disabled(!path_ops);

    let mut file_items = Vec::new();
    if macos {
        file_items.push(menu_action("New Window", NewWindow));
    }
    file_items.extend([
        menu_action("Open...", Open),
        menu_action("Open URL...", OpenUrl),
    ]);
    if state.prefs.options.save_recents {
        file_items.push(MenuItem::submenu(recents));
        file_items.push(MenuItem::submenu(recent_folders));
    }
    file_items.extend([
        menu_action("Reload File", ReloadFile).disabled(!document),
        menu_action("Save Image As...", SaveImageAs).disabled(!save_as_allowed),
        MenuItem::separator(),
    ]);
    if macos {
        file_items.push(menu_action("Close Window", CloseWindow));
        file_items.push(menu_action("Close All", CloseAll));
        file_items.push(MenuItem::separator());
    }
    file_items.extend([
        MenuItem::submenu(open_with),
        menu_action(platform.show_in_file_manager_label(), OpenContainingFolder)
            .disabled(!path_ops),
        menu_action("Show File Info", ShowFileInfo).disabled(!document),
    ]);
    if !macos {
        file_items.push(MenuItem::separator());
        file_items.push(menu_action("Quit", Quit));
    }

    let file_menu = menu("File").items(file_items);

    let edit_menu = menu("Edit").items([
        menu_action(platform.restore_label(), RestoreFromTrash)
            .disabled(!commands.has_undo || !commands.action_allowed(ActionClass::TrashHistory)),
        MenuItem::separator(),
        menu_action("Copy", Copy).disabled(!document),
        menu_action("Paste", Paste).disabled(!commands.action_allowed(ActionClass::Global)),
        menu_action("Rename...", Rename).disabled(!path_ops),
        MenuItem::separator(),
        menu_action(platform.move_to_trash_label(), MoveToTrash).disabled(!path_ops),
        menu_action("Delete Permanently", DeletePermanently).disabled(!path_ops),
    ]);

    let mut view_items = vec![
        menu_action("Zoom In", ZoomIn).disabled(!zoom),
        menu_action("Zoom Out", ZoomOut).disabled(!zoom),
        menu_action("Reset Zoom", ResetZoom).disabled(!zoom),
        menu_action("Original Size", OriginalSize).disabled(!zoom),
        MenuItem::separator(),
        menu_action("Crop", Crop).disabled(!document),
        menu_action("Rotate Right", RotateRight).disabled(!document),
        menu_action("Rotate Left", RotateLeft).disabled(!document),
        MenuItem::separator(),
        menu_action("Mirror", Mirror).disabled(!document),
        menu_action("Flip", Flip).disabled(!document),
        MenuItem::separator(),
        menu_action("Always on Top", ToggleAlwaysOnTop).checked(state.ui.commands.always_on_top),
        menu_action("Sync View", ToggleSyncView).checked(state.ui.sync_view),
        menu_action("Sidebar", ToggleSidebar).checked(state.settings().sidebar_enabled),
        menu_action("Quick Action Bar", ToggleQuickBar).checked(state.settings().quick_bar_enabled),
        menu_action("Gallery", ToggleGallery)
            .checked(state.ui.commands.gallery_active)
            .disabled(!((has_file || has_folder) && !blocked && !culling_active)),
        menu_action("Compare", ToggleCompare)
            .checked(state.ui.commands.compare_active)
            .disabled(!(state.ui.commands.compare_available && !blocked && !culling_active)),
        menu_action("Culling", ToggleCulling)
            .checked(state.ui.commands.culling_active)
            .disabled(!(state.ui.commands.culling_available && !blocked)),
        menu_action("Loupe", ToggleLoupe)
            .checked(state.ui.commands.loupe_active)
            .disabled(
                !(has_image
                    && !blocked
                    && !state.ui.commands.gallery_active
                    && !state.ui.commands.compare_active
                    && !culling_active),
            ),
    ];
    if macos {
        // AppKit appends the standard Enter/Exit Full Screen item to the View
        // menu itself; adding our own would duplicate it.
        view_items.push(MenuItem::separator());
    } else {
        view_items.push(MenuItem::separator());
        view_items.push(menu_action(
            if state.ui.commands.fullscreen {
                "Exit Full Screen"
            } else {
                "Enter Full Screen"
            },
            ToggleFullScreen,
        ));
    }
    let view_menu = menu("View").items(view_items);

    let go_menu = menu("Go").items([
        menu_action("Find File", FindFile).disabled(!find),
        menu_action("First File", FirstFile).disabled(!folder),
        menu_action("Previous File", PreviousFile).disabled(!folder),
        menu_action("Next File", NextFile).disabled(!folder),
        menu_action("Last File", LastFile).disabled(!folder),
        menu_action("Random File", RandomFile).disabled(!folder),
    ]);

    // AppKit does not reliably grey out items through GPUI, so on macOS the
    // Tools entries stay clickable and their actions show an "unavailable"
    // toast when they cannot run. Other platforms keep the disabled state.
    let gate_tool = |item: MenuItem, enabled: bool| {
        if macos { item } else { item.disabled(!enabled) }
    };
    let mut tools_items = vec![
        gate_tool(menu_action("Save Frame As...", SaveFrameAs), animation),
        gate_tool(
            menu_action(
                if state.ui.commands.animation_paused {
                    "Resume"
                } else {
                    "Pause"
                },
                Pause,
            ),
            animation,
        ),
        gate_tool(menu_action("Next Frame", NextFrame), animation),
        MenuItem::separator(),
        gate_tool(menu_action("Decrease Speed", DecreaseSpeed), animation),
        gate_tool(menu_action("Reset Speed", ResetSpeed), animation),
        gate_tool(menu_action("Increase Speed", IncreaseSpeed), animation),
        MenuItem::separator(),
        gate_tool(
            menu_action(
                if state.ui.commands.active_slideshow {
                    "Stop Slideshow"
                } else {
                    "Start Slideshow"
                },
                ToggleSlideshow,
            ),
            folder,
        ),
    ];
    if !macos {
        tools_items.push(menu_action("Settings...", Settings));
    }
    let tools_menu = menu("Tools").items(tools_items);

    let help_menu = if macos {
        menu("Help").items([
            menu_action("Welcome", Welcome),
            menu_action("Open Log Folder", OpenLogFolder),
            menu_action("Open Crash Reports", OpenCrashReports),
        ])
    } else {
        menu("Help").items([
            menu_action("About", About),
            menu_action("Welcome", Welcome),
            menu_action("Open Log Folder", OpenLogFolder),
            menu_action("Open Crash Reports", OpenCrashReports),
        ])
    };

    // Window commands act on the frontmost window; with none open they would
    // silently do nothing, so grey them out like the viewer commands.
    let window_target = !state.windows.main_windows.is_empty();
    let mut window_items = vec![
        menu_action("Minimize", MinimizeWindow).disabled(!window_target),
        menu_action("Zoom", ZoomWindow).disabled(!window_target),
        MenuItem::separator(),
        menu_action("Bring All to Front", BringAllToFront).disabled(!window_target),
    ];
    // GPUI only feeds AppKit's `setWindowsMenu:` when the menu is literally
    // named "Window", so translated menus never get the automatic window list.
    // Build it ourselves from the open main windows.
    if let Some(entries) = window_list_menu(state) {
        window_items.push(MenuItem::separator());
        window_items.extend(entries);
    }
    let window_menu = menu("Window").items(window_items);

    let mut menus = Vec::new();
    if macos {
        let app_menu = menu(crate::theme::APP_DISPLAY_NAME).items([
            menu_action("About", About),
            MenuItem::separator(),
            menu_action("Settings...", Settings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", gpui_kit::SystemMenuType::Services),
            MenuItem::separator(),
            menu_action(format!("Hide {}", crate::theme::APP_DISPLAY_NAME), HideApp),
            menu_action("Hide Others", HideOthers),
            menu_action("Show All", ShowAll),
            MenuItem::separator(),
            menu_action(format!("Quit {}", crate::theme::APP_DISPLAY_NAME), Quit),
        ]);
        menus.push(app_menu);
    }
    menus.push(file_menu);
    menus.push(edit_menu);
    menus.push(view_menu);
    menus.push(go_menu);
    menus.push(tools_menu);
    menus.push(window_menu);
    menus.push(help_menu);

    menus
}

/// One entry per open main window, so the Window menu mirrors AppKit's list.
fn window_list_menu(state: &AppState) -> Option<Vec<MenuItem>> {
    if state.windows.main_windows.is_empty() {
        return None;
    }
    let mut items = Vec::new();
    for (index, window) in state.windows.main_windows.iter().take(16).enumerate() {
        let title = state
            .windows
            .window_titles
            .get(&window.entity_id())
            .cloned()
            .unwrap_or_else(|| crate::theme::APP_DISPLAY_NAME.to_string());
        let label = format!("{}  {}", index + 1, title);
        let item = match index {
            0 => MenuItem::action(label, FocusWindow0),
            1 => MenuItem::action(label, FocusWindow1),
            2 => MenuItem::action(label, FocusWindow2),
            3 => MenuItem::action(label, FocusWindow3),
            4 => MenuItem::action(label, FocusWindow4),
            5 => MenuItem::action(label, FocusWindow5),
            6 => MenuItem::action(label, FocusWindow6),
            7 => MenuItem::action(label, FocusWindow7),
            8 => MenuItem::action(label, FocusWindow8),
            9 => MenuItem::action(label, FocusWindow9),
            10 => MenuItem::action(label, FocusWindow10),
            11 => MenuItem::action(label, FocusWindow11),
            12 => MenuItem::action(label, FocusWindow12),
            13 => MenuItem::action(label, FocusWindow13),
            14 => MenuItem::action(label, FocusWindow14),
            _ => MenuItem::action(label, FocusWindow15),
        };
        items.push(item);
    }
    Some(items)
}

fn recents_menu(state: &AppState) -> Menu {
    let mut items = Vec::new();
    if state.prefs.options.save_recents && !state.prefs.recents.is_empty() {
        for (index, recent) in state.prefs.recents.iter().take(10).enumerate() {
            let item = match index {
                0 => MenuItem::action(recent.name.clone(), Recent1),
                1 => MenuItem::action(recent.name.clone(), Recent2),
                2 => MenuItem::action(recent.name.clone(), Recent3),
                3 => MenuItem::action(recent.name.clone(), Recent4),
                4 => MenuItem::action(recent.name.clone(), Recent5),
                5 => MenuItem::action(recent.name.clone(), Recent6),
                6 => MenuItem::action(recent.name.clone(), Recent7),
                7 => MenuItem::action(recent.name.clone(), Recent8),
                8 => MenuItem::action(recent.name.clone(), Recent9),
                _ => MenuItem::action(recent.name.clone(), Recent10),
            };
            items.push(item);
        }
    } else {
        items.push(menu_action("Empty", Noop).disabled(true));
    }
    items.push(MenuItem::separator());
    items.push(menu_action("Clear Menu", ClearRecents));
    menu("Open Recent").items(items)
}

/// Folders from the per-folder history; each entry reopens the last file seen
/// in that folder (the guide page's recent strip shows the same files).
fn recent_folders_menu(state: &AppState) -> Menu {
    let mut items = Vec::new();
    if state.prefs.options.save_recents {
        for (index, folder) in state.prefs.recent_folders().into_iter().enumerate() {
            let item = match index {
                0 => MenuItem::action(folder.name, RecentFolder1),
                1 => MenuItem::action(folder.name, RecentFolder2),
                2 => MenuItem::action(folder.name, RecentFolder3),
                3 => MenuItem::action(folder.name, RecentFolder4),
                4 => MenuItem::action(folder.name, RecentFolder5),
                5 => MenuItem::action(folder.name, RecentFolder6),
                6 => MenuItem::action(folder.name, RecentFolder7),
                7 => MenuItem::action(folder.name, RecentFolder8),
                8 => MenuItem::action(folder.name, RecentFolder9),
                _ => MenuItem::action(folder.name, RecentFolder10),
            };
            items.push(item);
        }
    }
    if items.is_empty() {
        items.push(menu_action("Empty", Noop).disabled(true));
    }
    items.push(MenuItem::separator());
    items.push(menu_action("Clear Menu", ClearRecents));
    menu("Recent Folders").items(items)
}
