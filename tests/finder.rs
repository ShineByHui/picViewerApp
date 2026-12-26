//! The in-window file finder: ⌘F, type a fragment, Enter to jump.

// The serial guard from `init_app` deliberately spans the awaits below: it
// serialises GPUI's global app state between tests, and this file's tests are
// async because window creation is a task since gpui-kit 0.13.
#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use std::{path::PathBuf, time::Duration};

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::{
    AppContext, Bounds, Entity, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::main_window::MainWindow;

fn write_png(path: &PathBuf, color: [u8; 4]) {
    ImageBuffer::from_pixel(8, 6, Rgba(color))
        .save(path)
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

async fn open_window(
    cx: &mut TestAppContext,
    path: PathBuf,
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(700.)),
                })),
                ..Default::default()
            },
            cx,
            move |_window, cx| cx.new(move |cx| MainWindow::with_image(path, cx)),
        )
    });
    let (handle, view) = opened.await.expect("open test window");
    (handle.downcast::<Root>().expect("Root window"), view)
}

fn draw(cx: &mut TestAppContext, handle: WindowHandle<Root>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

#[gpui::test]
async fn finder_filters_by_name_and_jumps_to_the_match(cx: &mut TestAppContext) {
    let dir = temp_dir("jump");
    let alpha = dir.join("alpha.png");
    let bravo = dir.join("bravo.png");
    let charlie = dir.join("charlie.png");
    write_png(&alpha, [255, 0, 0, 255]);
    write_png(&bravo, [0, 255, 0, 255]);
    write_png(&charlie, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, alpha.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    assert_eq!(cx.update(|cx| view.read(cx).folder_len_for_test()), Some(3));

    // ⌘F opens the finder with an empty query.
    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).finder_open_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        0
    );

    // Typing filters the folder; "charlie" must be the only row left.
    cx.simulate_keystrokes(handle.into(), "c h a r");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        1,
        "only charlie.png contains \"char\""
    );

    // Enter jumps to it and dismisses the overlay.
    cx.simulate_keystrokes(handle.into(), "enter");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).finder_open_for_test()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(charlie.as_path()))
    });

    let _ = std::fs::remove_dir_all(dir);
}

/// The shipped default chord for Find File must not be shadowed by another
/// action bound to the same chord (it used to collide with Flip).
#[gpui::test]
async fn the_default_find_shortcut_opens_the_finder(cx: &mut TestAppContext) {
    let dir = temp_dir("shortcut");
    let alpha = dir.join("alpha.png");
    write_png(&alpha, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, alpha).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let chord = picviewer::shortcuts::defaults_for("find")
        .into_iter()
        .next()
        .expect("Find File ships a default shortcut");
    cx.simulate_keystrokes(handle.into(), &chord);
    draw(cx, handle);
    assert!(
        cx.update(|cx| view.read(cx).finder_open_for_test()),
        "{chord} must open Find File rather than trigger another action"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn paste_shortcut_uses_the_platform_modifier_in_the_finder(cx: &mut TestAppContext) {
    let dir = temp_dir("paste");
    let alpha = dir.join("alpha.png");
    let bravo = dir.join("bravo.png");
    write_png(&alpha, [255, 0, 0, 255]);
    write_png(&bravo, [0, 255, 0, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, alpha.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).finder_open_for_test()));

    cx.update(|cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem {
            entries: vec![gpui_kit::ClipboardEntry::String(
                gpui_kit::ClipboardString::new("bravo".to_string()),
            )],
        })
    });
    let chord = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    cx.simulate_keystrokes(handle.into(), chord);
    draw(cx, handle);

    assert!(
        cx.update(|cx| view.read(cx).finder_open_for_test()),
        "paste must stay inside the finder"
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        1,
        "pasted text should filter the finder"
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from)),
        Some(alpha)
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn finder_arrow_keys_move_the_highlight_instead_of_stepping_the_folder(
    cx: &mut TestAppContext,
) {
    let dir = temp_dir("arrows");
    let alpha = dir.join("alpha.png");
    let bravo = dir.join("bravo.png");
    let charlie = dir.join("charlie.png");
    write_png(&alpha, [255, 0, 0, 255]);
    write_png(&bravo, [0, 255, 0, 255]);
    write_png(&charlie, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, alpha.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "a");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        3,
        "every file name contains \"a\""
    );
    assert_eq!(cx.update(|cx| view.read(cx).finder_selected_for_test()), 0);

    // Up/Down are bound to file navigation. While the finder is open they must
    // move its highlight and leave the photo alone.
    cx.simulate_keystrokes(handle.into(), "down");
    draw(cx, handle);
    assert_eq!(cx.update(|cx| view.read(cx).finder_selected_for_test()), 1);
    assert!(
        cx.update(|cx| view.read(cx).image_path_ref() == Some(alpha.as_path())),
        "Down must not navigate the folder while the finder is open"
    );

    cx.simulate_keystrokes(handle.into(), "down");
    draw(cx, handle);
    assert_eq!(cx.update(|cx| view.read(cx).finder_selected_for_test()), 2);

    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    assert_eq!(cx.update(|cx| view.read(cx).finder_selected_for_test()), 1);

    // Enter still commits the highlighted row, here the second one.
    cx.simulate_keystrokes(handle.into(), "enter");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).finder_open_for_test()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(bravo.as_path()))
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn clicking_a_finder_row_opens_that_file(cx: &mut TestAppContext) {
    let dir = temp_dir("click");
    let alpha = dir.join("alpha.png");
    let bravo = dir.join("bravo.png");
    let charlie = dir.join("charlie.png");
    write_png(&alpha, [255, 0, 0, 255]);
    write_png(&bravo, [0, 255, 0, 255]);
    write_png(&charlie, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, alpha.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "c h a r");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        1
    );

    // A mouse user picks the row they can see instead of pressing Enter.
    let point = cx
        .update_window(handle.into(), |_, window, cx| {
            view.read(cx).finder_row_center_for_test(0, window, cx)
        })
        .expect("the test window is alive")
        .expect("the finder is open, so row 0 has a position");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.simulate_click(point, Modifiers::none());

    draw(cx, handle);
    assert!(
        !cx.update(|cx| view.read(cx).finder_open_for_test()),
        "clicking a row commits the finder like Enter does"
    );
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(charlie.as_path()))
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn finder_reports_no_matches_and_escape_leaves_the_image_alone(cx: &mut TestAppContext) {
    let dir = temp_dir("empty");
    let first = dir.join("first.png");
    let second = dir.join("second.png");
    write_png(&first, [255, 0, 0, 255]);
    write_png(&second, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, first.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);

    cx.simulate_keystrokes(handle.into(), "z z z");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).finder_match_count_for_test()),
        0
    );

    // Enter with nothing selected must not change the image.
    cx.simulate_keystrokes(handle.into(), "enter");
    draw(cx, handle);
    assert!(
        cx.update(|cx| view.read(cx).image_path_ref() == Some(first.as_path())),
        "Enter with no match must keep the current file"
    );

    // Escape closes without navigating.
    cx.dispatch_action(handle.into(), picviewer::actions::FindFile);
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "s e c");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).finder_open_for_test()));
    assert!(cx.update(|cx| view.read(cx).image_path_ref() == Some(first.as_path())));

    let _ = std::fs::remove_dir_all(dir);
}
