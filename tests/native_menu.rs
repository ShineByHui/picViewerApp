//! Native application menu enablement.
//!
//! macOS draws this menu itself, so a wrong "enabled" flag cannot be seen in a
//! headless capture — it is asserted here against the same `CommandState` the
//! in-window menus read. The rule the test pins down: an action that the
//! in-window menu greys out must be greyed in the native menu too, and a
//! submenu with nothing usable inside must be greyed as a whole.

mod common;
use common::{init_app, temp_dir};

use gpui::TestAppContext;
use gpui_kit::{Menu, MenuItem};
use picviewer::{app_menu, app_state::AppState, i18n};

/// The native menus built from the current global command state.
fn menus(cx: &mut TestAppContext) -> Vec<Menu> {
    cx.update(|cx| app_menu::build(cx))
}

fn menu_named<'a>(menus: &'a [Menu], label: &str) -> &'a Menu {
    let name = i18n::t(label);
    menus
        .iter()
        .find(|menu| menu.name == name)
        .unwrap_or_else(|| panic!("no {label} menu"))
}

/// An action item, by translated label, inside `menu` or one of its submenus.
fn item<'a>(menu: &'a Menu, label: &str) -> &'a MenuItem {
    let name = i18n::t(label);
    menu.items
        .iter()
        .find(|item| match item {
            MenuItem::Action {
                name: item_name, ..
            } if *item_name == name => true,
            MenuItem::Submenu(sub) => sub.items.iter().any(|item| {
                matches!(
                    item,
                    MenuItem::Action {
                        name: item_name, ..
                    } if *item_name == name
                )
            }),
            _ => false,
        })
        .unwrap_or_else(|| panic!("no {label} item in {}", menu.name))
}

fn submenu<'a>(menu: &'a Menu, label: &str) -> &'a Menu {
    let name = i18n::t(label);
    menu.items
        .iter()
        .find_map(|item| match item {
            MenuItem::Submenu(sub) if sub.name == name => Some(sub),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {label} submenu in {}", menu.name))
}

fn disabled(item: &MenuItem) -> bool {
    match item {
        MenuItem::Action { disabled, .. } => *disabled,
        _ => panic!("not an action item"),
    }
}

fn set_commands(
    cx: &mut TestAppContext,
    has_image: bool,
    has_file: bool,
    has_folder: bool,
    dialog_active: bool,
) {
    cx.update(|cx| {
        let state = cx.global_mut::<AppState>();
        state.ui.commands.has_image = has_image;
        state.ui.commands.has_file = has_file;
        state.ui.commands.has_folder = has_folder;
        state.ui.commands.dialog_active = dialog_active;
    });
}

#[gpui::test]
async fn native_menu_greys_out_what_the_in_window_menu_greys_out(cx: &mut TestAppContext) {
    let dir = temp_dir("native-menu");
    let _serial = init_app(cx, &dir);

    // No image, no folder: the viewer commands and the Open With submenu are
    // unavailable, exactly as in the in-window menus.
    set_commands(cx, false, false, false, false);
    let empty = menus(cx);
    let file = menu_named(&empty, "File");
    assert!(
        submenu(file, "Open With").disabled,
        "an Open With submenu with only a greyed \"Other...\" must be greyed itself"
    );
    assert!(disabled(item(menu_named(&empty, "View"), "Zoom In")));
    assert!(disabled(item(menu_named(&empty, "View"), "Crop")));
    assert!(disabled(item(menu_named(&empty, "Go"), "Find File")));
    assert!(disabled(item(menu_named(&empty, "Window"), "Minimize")));

    // An open image enables the viewer commands and the submenu.
    set_commands(cx, true, true, true, false);
    let open = menus(cx);
    let file = menu_named(&open, "File");
    assert!(!submenu(file, "Open With").disabled);
    assert!(!disabled(item(menu_named(&open, "View"), "Zoom In")));
    assert!(!disabled(item(menu_named(&open, "Go"), "Find File")));

    // A dialog that owns the keyboard blocks them again, like the crop window.
    set_commands(cx, true, true, true, true);
    let blocked = menus(cx);
    let file = menu_named(&blocked, "File");
    assert!(submenu(file, "Open With").disabled);
    assert!(disabled(item(menu_named(&blocked, "View"), "Zoom In")));
    assert!(disabled(item(menu_named(&blocked, "Go"), "Find File")));

    let _ = std::fs::remove_dir_all(dir);
}
