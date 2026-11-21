//! Typing into the export dialog must reach the value used for encoding.

use std::path::PathBuf;

use gpui::TestAppContext;
use gpui_kit::AppContext;
use image::{ImageBuffer, Rgba};
use picviewer::app_state::AppState;

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-export-edit-{tag}-{}-{}",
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

#[gpui::test]
async fn typed_scale_replaces_the_default_before_export(cx: &mut TestAppContext) {
    let dir = temp_dir("scale");
    let image_path = dir.join("source.png");
    ImageBuffer::from_pixel(8, 6, Rgba([10u8, 20, 30, 255]))
        .save(&image_path)
        .unwrap();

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
    });

    let document =
        picviewer::image_document::ImageDocument::load(&image_path).expect("load the source image");
    let (handle, view) = cx.update(|cx| {
        picviewer::windows::open_export_window(
            cx,
            document,
            Some(image_path.clone()),
            0,
            0,
            None,
            None,
        );
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .export
                .window
                .expect("the export window should be created"),
            state
                .ui
                .dialogs
                .export
                .view
                .clone()
                .expect("the export view should be cached"),
        )
    });

    // Render once so the scale field's focus handle is attached.
    cx.update_window(handle, |_, window, cx| {
        let _ = window.draw(cx);
    })
    .expect("draw the export window");
    assert_eq!(cx.update(|cx| view.read(cx).scale_for_test()), 100);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |dialog, cx| dialog.preview_focus_scale(window, cx));
    })
    .expect("focus the scale field");

    // A fresh focus selects "100", so these keys replace it with 50.
    cx.simulate_keystrokes(handle, "5 0");
    view.update(cx, |dialog, _cx| dialog.commit_for_test());

    assert_eq!(cx.update(|cx| view.read(cx).scale_for_test()), 50);

    let _ = std::fs::remove_dir_all(dir);
}
