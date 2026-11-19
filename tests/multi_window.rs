//! Multi-window behavior: shared decode jobs/caches and dialog rebuilds.

use std::{path::PathBuf, time::Duration};

use gpui::TestAppContext;
use gpui_kit::{
    AppContext, Bounds, Entity, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::{app_state::AppState, main_window::MainWindow};

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-multi-{tag}-{}-{}",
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

fn open_window(cx: &mut TestAppContext, path: PathBuf) -> (WindowHandle<Root>, Entity<MainWindow>) {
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
            |_window, cx| cx.new(|cx| MainWindow::with_image(path, cx)),
        )
        .expect("open test window")
    });
    (handle.downcast::<Root>().expect("Root window"), view)
}

/// The real `open_main_window` registers the entity; tests creating windows
/// directly must do the same for cache-owner fallback to find a live window.
fn register(cx: &mut TestAppContext, view: &Entity<MainWindow>) {
    cx.update(|cx| {
        cx.global_mut::<AppState>().windows.main_windows.push(view.clone());
    });
}

fn draw(cx: &mut TestAppContext, handle: WindowHandle<Root>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

fn dismiss(window: &mut gpui_kit::Window) {
    #[cfg(target_os = "macos")]
    picviewer::ui::window::hide_window(window);
    #[cfg(not(target_os = "macos"))]
    window.remove_window();
}

fn wait_drawing(
    cx: &mut TestAppContext,
    handles: &[WindowHandle<Root>],
    mut predicate: impl FnMut(&mut TestAppContext) -> bool,
) {
    for _ in 0..200 {
        for handle in handles {
            draw(cx, *handle);
        }
        cx.run_until_parked();
        if predicate(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(predicate(cx), "timed out waiting for a drawn UI state");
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

#[gpui::test]
async fn shared_decode_and_cached_neighbours_survive_multiple_windows(cx: &mut TestAppContext) {
    let dir = temp_dir("shared");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [200, 20, 20, 255]);
    write_png(&b, [20, 20, 200, 255]);

    // SAFETY: tests are serialized (.cargo/config.toml sets RUST_TEST_THREADS
    // to 1), so nothing else reads the environment while it is being mutated.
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

    // Two windows ask for the same file before either has finished decoding.
    let (first_handle, first) = open_window(cx, a.clone());
    register(cx, &first);
    let (second_handle, second) = open_window(cx, a.clone());
    register(cx, &second);
    draw(cx, first_handle);
    draw(cx, second_handle);

    wait_until(cx, |cx| {
        cx.update(|cx| first.read(cx).image_ready() && second.read(cx).image_ready())
    });
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&a)),
        1,
        "both windows should share one in-flight decode"
    );

    // A later window reuses the pinned cache entry instead of decoding again.
    let (fourth_handle, fourth) = open_window(cx, a.clone());
    register(cx, &fourth);
    draw(cx, fourth_handle);
    wait_until(cx, |cx| cx.update(|cx| fourth.read(cx).image_ready()));
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&a)),
        1,
        "a later window should reuse the pinned cache entry"
    );

    // The sidebar caches tiles process-wide: a later window on the same folder
    // must not decode them again.
    wait_drawing(cx, &[first_handle, fourth_handle], |cx| {
        cx.update(|cx| {
            first.read(cx).folder_ready() && first.read(cx).sidebar_thumbnail_cache_len() > 0
        })
    });
    let (fifth_handle, fifth) = open_window(cx, a.clone());
    register(cx, &fifth);
    draw(cx, fifth_handle);
    wait_until(cx, |cx| cx.update(|cx| fifth.read(cx).image_ready()));
    wait_drawing(cx, &[fifth_handle], |cx| {
        cx.update(|cx| fifth.read(cx).folder_ready())
    });
    assert_eq!(
        cx.update(|cx| fifth.read(cx).sidebar_thumbnail_attempts()),
        0,
        "a later window should reuse the sidebar tiles instead of decoding them"
    );

    // Closing one window must not remove the process-wide decoded cache.
    first_handle
        .update(cx, |_, window, _| dismiss(window))
        .expect("dismiss the first window");
    cx.run_until_parked();

    let (third_handle, third) = open_window(cx, b.clone());
    register(cx, &third);
    draw(cx, third_handle);
    wait_until(cx, |cx| cx.update(|cx| third.read(cx).image_ready()));
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&b)),
        1,
        "a fresh window still decodes through the shared job registry"
    );

    // Dialogs are rebuilt after the headless platform destroys their window.
    let first_dialog = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        cx.global::<AppState>().dialogs.options.window
    });
    cx.run_until_parked();
    let first_dialog = first_dialog.expect("Settings opens");
    first_dialog
        .update(cx, |_, window, _| dismiss(window))
        .expect("dismiss Settings");
    let second_dialog = cx.update(|cx| {
        picviewer::windows::open_options_window(cx);
        cx.global::<AppState>().dialogs.options.window
    });
    cx.run_until_parked();
    let second_dialog = second_dialog.expect("Settings reopens after dismissal");
    assert!(
        second_dialog.update(cx, |_, _, _| ()).is_ok(),
        "the reopened Settings must not be a dead cached handle"
    );

    let _ = std::fs::remove_dir_all(dir);
}