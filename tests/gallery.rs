//! Gallery grid: Delete targets the highlighted tile, not the viewer's
//! current file underneath the overlay.
//!
//! The serial guard from `init_app` deliberately spans the awaits below: it
//! serialises GPUI's global app state between tests, and this test is async
//! because window creation is a task since gpui-kit 0.13.
#![allow(clippy::await_holding_lock)]
mod common;
use common::{init_app, temp_dir};

use std::{path::PathBuf, time::Duration};

use gpui::TestAppContext;
use gpui_kit::{
    AppContext, Bounds, Entity, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::actions::RestoreFromTrash;
use picviewer::app_state::AppState;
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
async fn gallery_delete_removes_the_selected_tile(cx: &mut TestAppContext) {
    let dir = temp_dir("gallery-delete");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let c = dir.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);
    // Skip the confirmation dialog so Delete acts immediately.
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options.ask_delete = false;
    });
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(3))
    });

    // Enter the grid and move the highlight to the second tile: the viewer
    // keeps its current file underneath the overlay.
    cx.simulate_keystrokes(handle.into(), "g");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view
            .read(cx)
            .image_path_ref()
            .map(std::path::Path::to_path_buf)),
        Some(a.clone()),
        "arrow keys in the gallery must not navigate the viewer"
    );

    // Delete removes the highlighted tile, not the viewer's current file.
    cx.simulate_keystrokes(handle.into(), "delete");
    draw(cx, handle);
    wait_until(cx, |_cx| !b.exists());
    assert!(a.exists(), "the viewer's current file must not be deleted");
    assert!(c.exists(), "unselected tiles must be untouched");
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(2))
    });
    assert_eq!(
        cx.update(|cx| view
            .read(cx)
            .image_path_ref()
            .map(std::path::Path::to_path_buf)),
        Some(a.clone()),
        "deleting another tile leaves the viewer's current image alone"
    );
}

#[gpui::test]
async fn gallery_blocks_viewer_document_commands(cx: &mut TestAppContext) {
    let dir = temp_dir("gallery-scope");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(2))
    });

    cx.simulate_keystrokes(handle.into(), "g");
    draw(cx, handle);
    let scale_before = cx.update(|cx| view.read(cx).view_scale_for_test());

    // Document class commands are blocked while the grid covers the viewer:
    // `f` (Mirror) and `o` (Original Size) must not change the viewer.
    cx.simulate_keystrokes(handle.into(), "f");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "o");
    draw(cx, handle);
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false),
        "Mirror must not run while the gallery grid is open"
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).view_scale_for_test()),
        scale_before,
        "zoom commands must not run while the gallery grid is open"
    );

    // Crop (`cmd-k`) and Save Frame As (`cmd-s`) need the decoded document
    // and stay blocked too: no crop or export dialog may appear.
    cx.simulate_keystrokes(handle.into(), "cmd-k");
    cx.simulate_keystrokes(handle.into(), "cmd-s");
    draw(cx, handle);
    cx.run_until_parked();
    cx.update(|cx| {
        let state = cx.global::<AppState>();
        assert!(state.ui.dialogs.crop.view.is_none(), "crop window opened");
        assert!(
            state.ui.dialogs.export.view.is_none(),
            "export dialog opened"
        );
        assert!(!state.ui.crop_active);
    });
    assert_eq!(
        cx.update(|cx| view
            .read(cx)
            .image_path_ref()
            .map(std::path::Path::to_path_buf)),
        Some(a),
        "blocked commands must leave the current image alone"
    );
}

#[gpui::test]
async fn gallery_undo_restores_a_background_delete_in_place(cx: &mut TestAppContext) {
    let dir = temp_dir("gallery-undo");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let c = dir.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options.ask_delete = false;
    });
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(3))
    });

    cx.simulate_keystrokes(handle.into(), "g");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "delete");
    draw(cx, handle);
    wait_until(cx, |_cx| !b.exists());
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(2))
    });

    // Undo brings the trashed tile back into the listing without pulling the
    // viewer off the image it was showing underneath the grid.
    cx.dispatch_action(handle.into(), RestoreFromTrash);
    draw(cx, handle);
    wait_until(cx, |_cx| b.exists());
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(3))
    });
    assert_eq!(
        cx.update(|cx| view
            .read(cx)
            .image_path_ref()
            .map(std::path::Path::to_path_buf)),
        Some(a),
        "undoing a background delete must not switch the viewer's current image"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn gallery_deleting_the_tail_tile_highlights_its_neighbor(cx: &mut TestAppContext) {
    let dir = temp_dir("gallery-tail-delete");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let c = dir.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);
    cx.update(|cx| {
        cx.global_mut::<AppState>().prefs.options.ask_delete = false;
    });
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(3))
    });

    // Highlight the last tile, then delete it: the highlight must stay on the
    // nearest surviving tile rather than jumping back to the viewer's current
    // image (the first tile).
    cx.simulate_keystrokes(handle.into(), "g");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).gallery_selected_for_test() == Some(c.clone()))
    });
    cx.simulate_keystrokes(handle.into(), "delete");
    draw(cx, handle);
    wait_until(cx, |_cx| !c.exists());
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).folder_len_for_test() == Some(2)
                && view.read(cx).gallery_selected_for_test() == Some(b.clone())
        })
    });
    assert_eq!(
        cx.update(|cx| view
            .read(cx)
            .image_path_ref()
            .map(std::path::Path::to_path_buf)),
        Some(a),
        "the viewer's current image must stay put"
    );

    let _ = std::fs::remove_dir_all(dir);
}
