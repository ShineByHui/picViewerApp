//! Native application menu, mirroring qView's ActionManager menu bar.

use gpui_kit::{Action, App, Menu, MenuItem, SharedString};

use crate::{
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

pub fn build(cx: &App) -> Vec<Menu> {
    let state = app_state::state(cx);
    let has_image = state.has_image;
    let has_folder = state.has_folder;
    let has_animation = state.has_animation;
    let platform = platform::current();
    let macos = cfg!(target_os = "macos");

    let recents = recents_menu(state);

    let open_with =
        menu("Open With").items([menu_action("Other...", OpenWithOther).disabled(!has_image)]);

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
    }
    file_items.extend([
        menu_action("Reload File", ReloadFile).disabled(!has_image),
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
            .disabled(!has_image),
        menu_action("Show File Info", ShowFileInfo).disabled(!has_image),
    ]);
    if !macos {
        file_items.push(MenuItem::separator());
        file_items.push(menu_action("Quit", Quit));
    }

    let file_menu = menu("File").items(file_items);

    let edit_menu = menu("Edit").items([
        menu_action(platform.restore_label(), RestoreFromTrash).disabled(!state.has_undo),
        MenuItem::separator(),
        menu_action("Copy", Copy).disabled(!has_image),
        menu_action("Paste", Paste),
        menu_action("Rename...", Rename).disabled(!has_image),
        MenuItem::separator(),
        menu_action(platform.move_to_trash_label(), MoveToTrash).disabled(!has_image),
        menu_action("Delete Permanently", DeletePermanently).disabled(!has_image),
    ]);

    let mut view_items = vec![
        menu_action("Zoom In", ZoomIn).disabled(!has_image),
        menu_action("Zoom Out", ZoomOut).disabled(!has_image),
        menu_action("Reset Zoom", ResetZoom).disabled(!has_image),
        menu_action("Original Size", OriginalSize).disabled(!has_image),
        MenuItem::separator(),
        menu_action("Rotate Right", RotateRight).disabled(!has_image),
        menu_action("Rotate Left", RotateLeft).disabled(!has_image),
        MenuItem::separator(),
        menu_action("Mirror", Mirror).disabled(!has_image),
        menu_action("Flip", Flip).disabled(!has_image),
    ];
    if macos {
        // AppKit appends the standard Enter/Exit Full Screen item to the View
        // menu itself; adding our own would duplicate it.
        view_items.push(MenuItem::separator());
    } else {
        view_items.push(MenuItem::separator());
        view_items.push(menu_action(
            if state.fullscreen {
                "Exit Full Screen"
            } else {
                "Enter Full Screen"
            },
            ToggleFullScreen,
        ));
    }
    let view_menu = menu("View").items(view_items);

    let go_menu = menu("Go").items([
        menu_action("First File", FirstFile).disabled(!has_folder),
        menu_action("Previous File", PreviousFile).disabled(!has_folder),
        menu_action("Next File", NextFile).disabled(!has_folder),
        menu_action("Last File", LastFile).disabled(!has_folder),
        menu_action("Random File", RandomFile).disabled(!has_folder),
    ]);

    let mut tools_items = vec![
        menu_action("Save Frame As...", SaveFrameAs).disabled(!has_animation),
        menu_action(
            if state.animation_paused {
                "Resume"
            } else {
                "Pause"
            },
            Pause,
        )
        .disabled(!has_animation),
        menu_action("Next Frame", NextFrame).disabled(!has_animation),
        MenuItem::separator(),
        menu_action("Decrease Speed", DecreaseSpeed).disabled(!has_animation),
        menu_action("Reset Speed", ResetSpeed).disabled(!has_animation),
        menu_action("Increase Speed", IncreaseSpeed).disabled(!has_animation),
        MenuItem::separator(),
        menu_action(
            if state.any_slideshow {
                "Stop Slideshow"
            } else {
                "Start Slideshow"
            },
            ToggleSlideshow,
        )
        .disabled(!has_image),
    ];
    if !macos {
        tools_items.push(menu_action("Settings...", Settings));
    }
    let tools_menu = menu("Tools").items(tools_items);

    let help_menu = if macos {
        menu("Help").items([menu_action("Welcome", Welcome)])
    } else {
        menu("Help").items([
            menu_action("About picViewerApp", About),
            menu_action("Check for Updates…", CheckForUpdates),
            menu_action("Welcome", Welcome),
        ])
    };

    let window_menu = menu("Window").items([
        menu_action("Minimize", MinimizeWindow),
        menu_action("Zoom", ZoomWindow),
        MenuItem::separator(),
        menu_action("Bring All to Front", BringAllToFront),
    ]);

    let mut menus = Vec::new();
    if macos {
        let app_menu = menu(crate::theme::APP_NAME).items([
            menu_action("About picViewerApp", About),
            menu_action("Check for Updates…", CheckForUpdates),
            MenuItem::separator(),
            menu_action("Settings...", Settings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", gpui_kit::SystemMenuType::Services),
            MenuItem::separator(),
            menu_action("Hide picViewerApp", HideApp),
            menu_action("Hide Others", HideOthers),
            menu_action("Show All", ShowAll),
            MenuItem::separator(),
            menu_action("Quit picViewerApp", Quit),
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
