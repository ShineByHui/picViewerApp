//! Native application menu, mirroring qView's ActionManager menu bar.
//!
//! The six shared menus come from [`crate::menu_model`]; only the macOS app
//! menu and the Window menu (with the open-window list) are native-only and
//! built here.

use gpui_kit::{Action, App, Menu, MenuItem, SharedString};

use crate::{
    actions::*,
    app_state::{self, AppState},
    menu_model::{self, CommandNode, MenuContext, MenuDef, MenuNode, MenuSurface},
    platform,
};

fn menu(name: &str) -> Menu {
    Menu::new(crate::i18n::t(name))
}

fn menu_action(label: impl Into<SharedString>, item_action: impl Action) -> MenuItem {
    let label: SharedString = label.into();
    MenuItem::action(crate::i18n::t(&label), item_action)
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

/// Snapshot the global command state into the shape the shared menu model
/// reads.
fn menu_context(state: &AppState) -> MenuContext {
    let macos = cfg!(target_os = "macos");
    MenuContext {
        surface: MenuSurface::Native,
        macos,
        commands: state.ui.commands.clone(),
        sync_view: state.ui.sync_view,
        sidebar_enabled: state.settings().sidebar_enabled,
        quick_bar_enabled: state.settings().quick_bar_enabled,
        inspector_open: false,
        save_recents: state.prefs.options.save_recents,
        recents: state.prefs.recents.iter().take(10).cloned().collect(),
        recent_folders: if state.prefs.options.save_recents {
            state.prefs.recent_folders()
        } else {
            Vec::new()
        },
    }
}

/// Translate one model row into a native menu item.
fn render_item(node: MenuNode) -> MenuItem {
    match node {
        MenuNode::Separator => MenuItem::separator(),
        MenuNode::Command(CommandNode {
            action,
            label,
            enabled,
            checked,
            ..
        }) => {
            let label = crate::i18n::t(&label);
            let item = match action {
                Some(action) => action.native(label),
                // Placeholder rows (e.g. "Empty" recents) stay inert.
                None => MenuItem::action(label, Noop),
            };
            item.disabled(!enabled).checked(checked)
        }
        MenuNode::Submenu {
            label,
            enabled,
            items,
            ..
        } => {
            let mut submenu = Menu::new(crate::i18n::t(&label));
            submenu.items = items.into_iter().map(render_item).collect();
            submenu.disabled = !enabled;
            MenuItem::submenu(submenu)
        }
    }
}

/// Translate one model menu into a native menu.
fn render_menu(menu: MenuDef) -> Menu {
    let mut out = Menu::new(crate::i18n::t(&menu.label));
    out.items = menu.items.into_iter().map(render_item).collect();
    out
}

pub fn build(cx: &App) -> Vec<Menu> {
    let state = app_state::state(cx);
    let context = menu_context(state);
    let macos = context.macos;

    let mut menus = Vec::new();
    if macos {
        menus.push(app_menu());
    }
    let mut shared = menu_model::build(&context).into_iter();
    for index in 0..menu_model::TOP_LEVEL_MENUS.len() {
        // Window sits between Tools and Help in the native bar; AppKit's
        // automatic window list never appears for translated menu titles, so
        // it is built from the open main windows.
        if index == 5 {
            menus.push(window_menu(state));
        }
        if let Some(menu) = shared.next() {
            menus.push(render_menu(menu));
        }
    }
    menus
}

/// The macOS application menu (app name, About / Settings / Services / hide /
/// quit).
fn app_menu() -> Menu {
    menu(crate::theme::APP_DISPLAY_NAME).items([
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
    ])
}

/// Window management menu; Window commands act on the frontmost window, so
/// with none open they would silently do nothing and are greyed out like the
/// viewer commands.
fn window_menu(state: &AppState) -> Menu {
    let window_target = !state.windows.main_windows.is_empty();
    let mut window_items = vec![
        menu_action("Minimize", MinimizeWindow).disabled(!window_target),
        menu_action("Zoom", ZoomWindow).disabled(!window_target),
        MenuItem::separator(),
        menu_action("Bring All to Front", BringAllToFront).disabled(!window_target),
    ];
    if let Some(entries) = window_list_menu(state) {
        window_items.push(MenuItem::separator());
        window_items.extend(entries);
    }
    menu("Window").items(window_items)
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
