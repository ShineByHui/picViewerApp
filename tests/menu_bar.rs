//! The in-window menu bar.
//!
//! qView keeps a `QMenuBar` inside the window and shows it only while the
//! "Show menubar" setting is on, so the bar — not a right-click menu — is how a
//! Windows user reaches File/Edit/View/Go/Tools/Help. These tests drive the real
//! window: the bar must lay out its labels, and clicking a label must open its
//! dropdown, switch between labels and close again.

// macOS uses the native menu bar and never draws this one, so `visible()` is
// always false there; the whole file would only produce a guaranteed failure.
#![cfg(not(target_os = "macos"))]

use std::{path::PathBuf, time::Duration};

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::{
    AppContext, Bounds, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::{app_state::AppState, main_window::MainWindow};

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-menu-bar-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn write_png(path: &PathBuf, color: [u8; 4]) {
    ImageBuffer::from_pixel(8, 6, Rgba(color))
        .save(path)
        .unwrap();
}

#[gpui::test]
async fn menu_bar_opens_under_the_clicked_label(cx: &mut TestAppContext) {
    let dir = temp_dir("shown");
    let image = dir.join("a.png");
    write_png(&image, [10, 200, 30, 255]);

    // Keep the global preferences away from the real user config.
    // SAFETY: this test binary runs a single test, so nothing else reads the
    // environment while it is being mutated.
    unsafe {
        std::env::set_var("PICVIEWER_CONFIG_DIR", dir.join("config"));
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        picviewer::load_fonts(cx);
        picviewer::app_state::init(cx);
        picviewer::windows::register_global_actions(cx);
        picviewer::windows::rebind_keys(cx);
        // qView's default is off; turn it on like the Settings checkbox does.
        cx.global_mut::<AppState>().prefs.options.menu_bar_enabled = true;
    });

    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(700.)),
                })),
                ..Default::default()
            },
            cx,
            |_window, cx| cx.new(|cx| MainWindow::with_image(image.clone(), cx)),
        )
        .expect("open test window")
    });
    let window: WindowHandle<Root> = handle.downcast::<Root>().expect("Root window");

    draw(cx, window);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).has_image()));

    let bounds = cx.update(|cx| view.read(cx).menu_bar_item_bounds());
    assert_eq!(
        bounds.len(),
        6,
        "File, Edit, View, Go, Tools and Help should all be laid out"
    );
    assert!(
        bounds.iter().all(|bounds| bounds.size.width > px(0.)),
        "menu bar labels must have a width: {bounds:?}"
    );
    assert_eq!(
        bounds[0].origin.y,
        px(0.),
        "the menu bar sits at the top of the window"
    );

    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    let file_center = bounds[0].center();
    let view_center = bounds[2].center();
    let go_center = bounds[3].center();

    vcx.simulate_click(file_center, Modifiers::none());
    assert_eq!(
        cx.update(|cx| view.read(cx).open_menu_bar_index()),
        Some(0),
        "clicking File opens the File menu"
    );

    draw(cx, window);
    vcx.simulate_click(view_center, Modifiers::none());
    assert_eq!(
        cx.update(|cx| view.read(cx).open_menu_bar_index()),
        Some(2),
        "clicking another label switches the open menu"
    );

    // Hovering follows the pointer between labels while a menu is open.
    draw(cx, window);
    vcx.simulate_mouse_move(go_center, None, Modifiers::none());
    assert_eq!(
        cx.update(|cx| view.read(cx).open_menu_bar_index()),
        Some(3),
        "hovering another label while open switches the menu"
    );

    draw(cx, window);
    vcx.simulate_click(go_center, Modifiers::none());
    assert_eq!(
        cx.update(|cx| view.read(cx).open_menu_bar_index()),
        None,
        "clicking the open label closes its menu"
    );

    // Turning the setting off hides the bar and drops any open menu.
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options.menu_bar_enabled = false;
        view.update(cx, |_, cx| cx.notify());
    });
    draw(cx, window);
    assert_eq!(cx.update(|cx| view.read(cx).open_menu_bar_index()), None);
    assert!(
        cx.update(|cx| view.read(cx).menu_bar_item_bounds())
            .is_empty(),
        "the bar is not laid out once the setting is off"
    );

    let _ = std::fs::remove_dir_all(dir);
}

fn draw(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.update_window(window.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

fn wait_until(cx: &mut TestAppContext, mut predicate: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..200 {
        cx.run_until_parked();
        if predicate(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(predicate(cx), "timed out waiting for the UI state");
}
