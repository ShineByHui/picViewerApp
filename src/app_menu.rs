//! Native application menu, mirroring qView's ActionManager menu bar.

use gpui_kit::{App, Menu, MenuItem};

use crate::{
    actions::*,
    app_state::{self, AppState},
    platform,
};

pub fn build(cx: &App) -> Vec<Menu> {
    let state = app_state::state(cx);
    let has_image = state.has_image;
    let has_folder = state.has_folder;
    let has_animation = state.has_animation;
    let platform = platform::current();
    let macos = cfg!(target_os = "macos");

    let recents = recents_menu(state);

    let open_with = Menu::new("Open With")
        .items([MenuItem::action("Other...", OpenWithOther).disabled(!has_image)]);

    let mut file_items = Vec::new();
    if macos {
        file_items.push(MenuItem::action("New Window", NewWindow));
    }
    file_items.extend([
        MenuItem::action("Open...", Open),
        MenuItem::action("Open URL...", OpenUrl),
    ]);
    if state.prefs.options.save_recents {
        file_items.push(MenuItem::submenu(recents));
    }
    file_items.extend([
        MenuItem::action("Reload File", ReloadFile).disabled(!has_image),
        MenuItem::separator(),
    ]);
    if macos {
        file_items.push(MenuItem::action("Close Window", CloseWindow));
        file_items.push(MenuItem::action("Close All", CloseAll));
        file_items.push(MenuItem::separator());
    }
    file_items.extend([
        MenuItem::submenu(open_with),
        MenuItem::action(platform.show_in_file_manager_label(), OpenContainingFolder)
            .disabled(!has_image),
        MenuItem::action("Show File Info", ShowFileInfo).disabled(!has_image),
    ]);
    if !macos {
        file_items.push(MenuItem::separator());
        file_items.push(MenuItem::action("Quit", Quit));
    }

    let file_menu = Menu::new("File").items(file_items);

    let edit_menu = Menu::new("Edit").items([
        MenuItem::action(platform.restore_label(), RestoreFromTrash).disabled(!state.has_undo),
        MenuItem::separator(),
        MenuItem::action("Copy", Copy).disabled(!has_image),
        MenuItem::action("Paste", Paste),
        MenuItem::action("Rename...", Rename).disabled(!has_image),
        MenuItem::separator(),
        MenuItem::action(platform.move_to_trash_label(), MoveToTrash).disabled(!has_image),
        MenuItem::action("Delete Permanently", DeletePermanently).disabled(!has_image),
    ]);

    let mut view_items = vec![
        MenuItem::action("Zoom In", ZoomIn).disabled(!has_image),
        MenuItem::action("Zoom Out", ZoomOut).disabled(!has_image),
        MenuItem::action("Reset Zoom", ResetZoom).disabled(!has_image),
        MenuItem::action("Original Size", OriginalSize).disabled(!has_image),
        MenuItem::separator(),
        MenuItem::action("Rotate Right", RotateRight).disabled(!has_image),
        MenuItem::action("Rotate Left", RotateLeft).disabled(!has_image),
        MenuItem::separator(),
        MenuItem::action("Mirror", Mirror).disabled(!has_image),
        MenuItem::action("Flip", Flip).disabled(!has_image),
    ];
    if macos {
        // AppKit appends the standard Enter/Exit Full Screen item to the View
        // menu itself; adding our own would duplicate it.
        view_items.push(MenuItem::separator());
    } else {
        view_items.push(MenuItem::separator());
        view_items.push(MenuItem::action(
            if state.fullscreen {
                "Exit Full Screen"
            } else {
                "Enter Full Screen"
            },
            ToggleFullScreen,
        ));
    }
    let view_menu = Menu::new("View").items(view_items);

    let go_menu = Menu::new("Go").items([
        MenuItem::action("First File", FirstFile).disabled(!has_folder),
        MenuItem::action("Previous File", PreviousFile).disabled(!has_folder),
        MenuItem::action("Next File", NextFile).disabled(!has_folder),
        MenuItem::action("Last File", LastFile).disabled(!has_folder),
        MenuItem::action("Random File", RandomFile).disabled(!has_folder),
    ]);

    let mut tools_items = vec![
        MenuItem::action("Save Frame As...", SaveFrameAs).disabled(!has_animation),
        MenuItem::action("Pause", Pause).disabled(!has_animation),
        MenuItem::action("Next Frame", NextFrame).disabled(!has_animation),
        MenuItem::separator(),
        MenuItem::action("Decrease Speed", DecreaseSpeed).disabled(!has_animation),
        MenuItem::action("Reset Speed", ResetSpeed).disabled(!has_animation),
        MenuItem::action("Increase Speed", IncreaseSpeed).disabled(!has_animation),
        MenuItem::separator(),
        MenuItem::action("Start Slideshow", ToggleSlideshow).disabled(!has_image),
    ];
    if !macos {
        tools_items.push(MenuItem::action("Settings...", Settings));
    }
    let tools_menu = Menu::new("Tools").items(tools_items);

    let help_menu = if macos {
        Menu::new("Help").items([MenuItem::action("Welcome", Welcome)])
    } else {
        Menu::new("Help").items([
            MenuItem::action("About picViewerApp", About),
            MenuItem::action("Welcome", Welcome),
        ])
    };

    let window_menu = Menu::new("Window").items([
        MenuItem::action("Minimize", MinimizeWindow),
        MenuItem::action("Zoom", ZoomWindow),
        MenuItem::separator(),
        MenuItem::action("Bring All to Front", BringAllToFront),
    ]);

    let mut menus = Vec::new();
    if macos {
        let app_menu = Menu::new(crate::theme::APP_NAME).items([
            MenuItem::action("About picViewerApp", About),
            MenuItem::separator(),
            MenuItem::action("Settings...", Settings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", gpui_kit::SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide picViewerApp", HideApp),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit picViewerApp", Quit),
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
        items.push(MenuItem::action("Empty", Noop).disabled(true));
    }
    items.push(MenuItem::separator());
    items.push(MenuItem::action("Clear Menu", ClearRecents));
    Menu::new("Open Recent").items(items)
}
