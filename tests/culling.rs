//! Culling (selection review) mode: keys mark and advance without touching
//! files, undo restores the previous decision, and the summary gates exit.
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
use picviewer::app_state::AppState;
use picviewer::{actions::ToggleCulling, main_window::MainWindow};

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
async fn culling_marks_advances_undoes_and_gates_exit(cx: &mut TestAppContext) {
    let dir = temp_dir("cull");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let c = dir.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);
    // The real app initializes i18n at startup; the test harness boots state
    // directly, so select Simplified Chinese explicitly for the label check.
    picviewer::i18n::init("zh_Hans");
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(3))
    });

    // The top menu bar (and right-click View submenu) share this list; the
    // in-window menu bar renders the same shared menu model from
    // `menu_model.rs`, so this also guards against the entry disappearing from
    // the top View menu.
    let entries = cx.update(|cx| view.update(cx, |view, cx| view.preview_context_menu_entries(cx)));
    let view_entries = entries
        .iter()
        .find(|entry| entry.label == "View")
        .and_then(|entry| entry.submenu.as_ref())
        .expect("View submenu");
    assert!(
        view_entries.iter().any(|entry| entry.label == "Culling"),
        "View menu must list Culling"
    );
    assert_eq!(picviewer::i18n::t("Culling").to_string(), "选片");
    let bar_labels =
        cx.update(|cx| view.update(cx, |view, cx| view.menu_bar_labels_for_test(2, cx)));
    assert!(
        bar_labels.iter().any(|label| label == "选片"),
        "top menu bar View dropdown must list 选片: {bar_labels:?}"
    );
    assert!(
        bar_labels.iter().any(|label| label == "图库")
            && bar_labels.iter().any(|label| label == "对比"),
        "View dropdown labels are translated: {bar_labels:?}"
    );
    // Close it again before key navigation.
    cx.update(|cx| {
        view.update(cx, |view, _cx| view.toggle_menu_bar_menu(2, _cx));
    });

    // `s` enters review on the current image.
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (0, 0, 3)
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_list_counts_for_test()),
        [3, 0, 0],
        "fresh review lists every image as pending"
    );

    // Left/right walk only the list the viewed image currently belongs to
    // (here all three are pending), not the whole folder.
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(b.as_path()))
    });
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(c.as_path()))
    });
    // "Loop through folders" is off by default, so the list end stays put.
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).image_path_ref() == Some(c.as_path())));

    // Up/down rotate the previewed image only; leaving it resets the rotation
    // so a later view of the same file starts upright.
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    cx.simulate_keystrokes(handle.into(), "up");
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).rotation_for_test() == 90)
    });
    cx.simulate_keystrokes(handle.into(), "left");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref() == Some(b.as_path())
                && view.read(cx).image_ready()
                && view.read(cx).rotation_for_test() == 0
        })
    });
    cx.simulate_keystrokes(handle.into(), "right");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref() == Some(c.as_path())
                && view.read(cx).image_ready()
                && view.read(cx).rotation_for_test() == 0
        })
    });
    // Back to the first image for the marking flow below.
    cx.simulate_keystrokes(handle.into(), "left");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(b.as_path()))
    });
    cx.simulate_keystrokes(handle.into(), "left");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(a.as_path()))
    });
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    // `k` keeps the current image and advances to the next unmarked one.
    cx.simulate_keystrokes(handle.into(), "k");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(b.as_path()))
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (1, 0, 2)
    );

    // `x` rejects without deleting; it only marks and advances.
    cx.simulate_keystrokes(handle.into(), "x");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(c.as_path()))
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (1, 1, 1)
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_list_counts_for_test()),
        [1, 1, 1],
        "marks move rows between the three lists"
    );
    assert!(b.exists(), "rejecting must not delete before confirmation");

    // `z` undoes the rejection, restores b to pending, and jumps back to it.
    cx.simulate_keystrokes(handle.into(), "z");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(b.as_path()))
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (1, 0, 2)
    );

    // Mark b rejected again, then keep c: no pending entries remain, so the
    // summary opens instead of wrapping back around.
    cx.simulate_keystrokes(handle.into(), "x");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(c.as_path()))
    });
    cx.simulate_keystrokes(handle.into(), "k");
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (2, 1, 0)
    );
    assert!(cx.update(|cx| view.read(cx).culling_summary_open_for_test()));

    // Escape closes the summary once, then reopening it on a second Escape
    // means exits are guarded while marks exist.
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).culling_summary_open_for_test()));
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_summary_open_for_test()));

    // Saving copies the kept images into a `Kept` subfolder of the folder
    // without modifying or moving the originals; rejects are not copied.
    cx.update(|cx| {
        view.update(cx, |view, cx| view.culling_save_kept_for_test(cx));
    });
    draw(cx, handle);
    wait_until(cx, |cx| {
        dir.join("Kept").join("a.png").exists()
            && dir.join("Kept").join("c.png").exists()
            && cx.update(|cx| view.read(cx).toast_text_for_test().is_some())
    });
    assert!(!dir.join("Kept").join("b.png").exists());
    assert!(a.exists() && b.exists() && c.exists());
    // Copies keep the source's modification time, and its creation time on
    // platforms that can set one (Linux cannot).
    let source = std::fs::metadata(&a).unwrap();
    let copy = std::fs::metadata(dir.join("Kept").join("a.png")).unwrap();
    assert_eq!(source.modified().unwrap(), copy.modified().unwrap());
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        assert_eq!(source.created().unwrap(), copy.created().unwrap());
    }
    assert!(
        cx.update(|cx| view.read(cx).toast_text_for_test())
            .is_some_and(|text| text.contains("Kept"))
    );

    // Saving closed the summary; Escape brings it back while marks remain,
    // and toggling off from the summary discards the session's marks.
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_summary_open_for_test()));
    cx.dispatch_action(handle.into(), ToggleCulling);
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).culling_active_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (0, 0, 3)
    );
    assert!(a.exists() && b.exists() && c.exists());

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_blocks_viewer_file_and_document_commands(cx: &mut TestAppContext) {
    let dir = temp_dir("cull-scope");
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

    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    // Viewer commands that would edit the document or touch files are refused
    // even when their modifiers bypass the culling key handler: `f` (Mirror),
    // `f2` / `cmd-enter` (Rename), `cmd-k` (Crop), `cmd-s` (Save Frame As).
    cx.simulate_keystrokes(handle.into(), "f");
    cx.simulate_keystrokes(handle.into(), "f2");
    cx.simulate_keystrokes(handle.into(), "cmd-enter");
    cx.simulate_keystrokes(handle.into(), "cmd-k");
    cx.simulate_keystrokes(handle.into(), "cmd-s");
    draw(cx, handle);
    cx.run_until_parked();

    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false),
        "Mirror must not run during culling"
    );
    cx.update(|cx| {
        let state = cx.global::<AppState>();
        assert!(
            state.ui.dialogs.prompt.view.is_none() && !state.ui.dialogs.prompt.pending,
            "rename prompt must not open during culling"
        );
        assert!(
            state.ui.dialogs.crop.view.is_none() && !state.ui.crop_active,
            "crop window must not open during culling"
        );
        assert!(
            state.ui.dialogs.export.view.is_none(),
            "export dialog must not open during culling"
        );
    });
    assert!(a.exists() && b.exists(), "culling must not touch files");
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_exit_restores_the_pre_review_rotation(cx: &mut TestAppContext) {
    let dir = temp_dir("cull-rotation-exit");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    // A preview rotation inside culling is undone when review exits: the
    // image must be upright again, not just the rotation counter.
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).rotation_for_test() == 90 && view.read(cx).image_size_for_test() == (6, 8)
        })
    });
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            !view.read(cx).culling_active_for_test()
                && view.read(cx).image_ready()
                && view.read(cx).rotation_for_test() == 0
                && view.read(cx).image_size_for_test() == (8, 6)
        })
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false)
    );

    // A rotation made in the normal viewer before entering review is the
    // baseline: exiting review returns to that rotation, not to upright.
    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).rotation_for_test() == 90 && view.read(cx).image_size_for_test() == (6, 8)
        })
    });
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).rotation_for_test() == 180
                && view.read(cx).image_size_for_test() == (8, 6)
        })
    });
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            !view.read(cx).culling_active_for_test()
                && view.read(cx).image_ready()
                && view.read(cx).rotation_for_test() == 90
                && view.read(cx).image_size_for_test() == (6, 8)
        })
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_opening_another_file_does_not_apply_the_old_review_baseline(
    cx: &mut TestAppContext,
) {
    let dir = temp_dir("cull-baseline-leak");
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

    // Rotate the image in the normal viewer, then enter review on it: 90 is
    // the preview baseline for this image.
    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).rotation_for_test() == 90 && view.read(cx).image_size_for_test() == (6, 8)
        })
    });
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    // Open another file while review is up (the File > Open / Find File path).
    cx.update(|cx| {
        view.update(cx, |view, cx| view.open_path_from_dialog(b.clone(), cx));
    });
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref() == Some(b.as_path())
                && view.read(cx).image_ready()
                && view.read(cx).rotation_for_test() == 0
        })
    });
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    // Leaving review must keep the newly opened image upright: the baseline
    // of the image that was under review before must not be applied to it.
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    cx.run_until_parked();
    assert!(!cx.update(|cx| view.read(cx).culling_active_for_test()));
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 0);
    assert_eq!(cx.update(|cx| view.read(cx).image_size_for_test()), (8, 6));
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false)
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_summary_can_be_driven_from_the_keyboard(cx: &mut TestAppContext) {
    let dir = temp_dir("cull-summary-keys");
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

    // Keep the first (advances to b), reject the second: no pending images
    // remain, so the summary opens with one kept image.
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    cx.simulate_keystrokes(handle.into(), "k");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref() == Some(b.as_path()) && view.read(cx).image_ready()
        })
    });
    cx.simulate_keystrokes(handle.into(), "x");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).culling_summary_open_for_test())
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (1, 1, 0)
    );

    // Enter on the summary is the primary action: save the kept images.
    cx.simulate_keystrokes(handle.into(), "enter");
    draw(cx, handle);
    wait_until(cx, |cx| {
        dir.join("Kept").join("a.png").exists()
            && cx.update(|cx| !view.read(cx).culling_summary_open_for_test())
    });
    assert!(!dir.join("Kept").join("b.png").exists());
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    // Escape reopens the summary while marks exist; `d` discards them and
    // leaves review just like the button.
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_summary_open_for_test()));
    cx.simulate_keystrokes(handle.into(), "d");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).culling_active_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (0, 0, 2)
    );

    // With no kept images, Enter closes the summary and keeps reviewing
    // instead of doing nothing or discarding the marks.
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    cx.simulate_keystrokes(handle.into(), "x");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "x");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).culling_summary_open_for_test())
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (0, 2, 0)
    );
    cx.simulate_keystrokes(handle.into(), "enter");
    draw(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).culling_summary_open_for_test()));
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).culling_counts_for_test()),
        (0, 2, 0)
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_cancelled_copy_reports_cancellation(cx: &mut TestAppContext) {
    let dir = temp_dir("cull-cancel-copy");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);
    picviewer::i18n::init("zh_Hans");
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    cx.simulate_keystrokes(handle.into(), "k");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).culling_summary_open_for_test())
    });

    // Start the copy and cancel before the worker gets to the first file:
    // the toast must say the copy was cancelled instead of reporting success.
    cx.update(|cx| {
        view.update(cx, |view, cx| view.culling_save_kept_for_test(cx));
    });
    cx.simulate_keystrokes(handle.into(), "escape");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).toast_text_for_test().is_some())
    });
    let toast = cx.update(|cx| view.read(cx).toast_text_for_test().unwrap());
    assert!(
        toast.contains("已取消复制"),
        "cancelled copy must not report success: {toast}"
    );
    assert!(
        toast.contains("Kept"),
        "toast names the destination: {toast}"
    );
    assert!(
        !dir.join("Kept").join("a.png").exists(),
        "cancelling before the first file must not copy it"
    );
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn culling_ends_when_a_memory_image_replaces_the_viewer(cx: &mut TestAppContext) {
    let dir = temp_dir("cull-memory-image");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a.clone()).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).folder_len_for_test() == Some(1))
    });

    // Rotate the preview inside review, then paste a memory image: the review
    // overlay must go away and the preview rotation must not leak.
    cx.simulate_keystrokes(handle.into(), "s");
    draw(cx, handle);
    assert!(cx.update(|cx| view.read(cx).culling_active_for_test()));
    cx.simulate_keystrokes(handle.into(), "up");
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).rotation_for_test() == 90 && view.read(cx).image_size_for_test() == (6, 8)
        })
    });

    let bytes = {
        let image = ImageBuffer::from_pixel(4, 3, Rgba([10u8, 20, 30, 255]));
        let mut output = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        output.into_inner()
    };
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.open_memory(
                "clipboard.png".to_string(),
                bytes,
                picviewer::image_document::MemorySource::Clipboard,
                cx,
            );
        });
    });
    draw(cx, handle);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).image_path_ref().is_none())
    });
    assert!(
        !cx.update(|cx| view.read(cx).culling_active_for_test()),
        "review must end when a memory image replaces the viewer"
    );
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 0);
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false)
    );
    assert!(a.exists(), "the reviewed file stays untouched");

    let _ = std::fs::remove_dir_all(dir);
}
