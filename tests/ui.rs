//! End-to-end window interaction: real key bindings, folder navigation and
//! asynchronous image loading through GPUI's test harness.

use std::{path::PathBuf, time::Duration};

use gpui::TestAppContext;
use gpui_kit::{
    AppContext, Bounds, Entity, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::{main_window::MainWindow, ui::menu::MenuEntry};

fn flatten_menu(entries: &[MenuEntry], out: &mut Vec<(String, bool)>) {
    for entry in entries {
        if entry.separator {
            continue;
        }
        out.push((entry.label.to_string(), entry.enabled));
        if let Some(submenu) = &entry.submenu {
            flatten_menu(submenu, out);
        }
    }
}

fn menu_state(entries: &[(String, bool)], label: &str) -> Option<bool> {
    entries
        .iter()
        .find(|(candidate, _)| candidate == label)
        .map(|(_, enabled)| *enabled)
}

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-ui-{tag}-{}-{}",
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

fn write_jpeg(path: &PathBuf, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([20, 40, 60]))
        .save(path)
        .unwrap();
}

struct ProxyBudgetOverride;

impl ProxyBudgetOverride {
    fn set(pixels: u64) -> Self {
        picviewer::image_document::set_proxy_budget_override(pixels);
        Self
    }
}

impl Drop for ProxyBudgetOverride {
    fn drop(&mut self) {
        picviewer::image_document::set_proxy_budget_override(0);
    }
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

#[gpui::test]
async fn large_jpeg_proxy_upgrades_and_downgrades(cx: &mut TestAppContext) {
    let dir = temp_dir("proxy");
    let path = dir.join("huge.jpg");
    // Force a small proxy budget so the test is independent of machine memory.
    let _budget = ProxyBudgetOverride::set(4_000_000);
    write_jpeg(&path, 6000, 4200);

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

    let (handle, view) = open_window(cx, path);
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    assert!(
        cx.update(|cx| view.read(cx).is_proxy()),
        "a 25MP JPEG should load as a proxy"
    );

    // Zoom to 1:1; sync_window_state starts the full-resolution reload.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.zoom_for_test(1.0, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| !cx.update(|cx| view.read(cx).is_proxy()));

    // Zoom back out; the saved proxy should be restored.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.zoom_for_test(0.1, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).is_proxy()));
}

#[gpui::test]
async fn keyboard_navigation_moves_to_the_next_image(cx: &mut TestAppContext) {
    let dir = temp_dir("next");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);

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
    });

    let (handle, view) = open_window(cx, a.clone());
    // Render once so `attach_actions` binds the window keymap.
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| view.read(cx).has_image()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    assert_eq!(
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from)),
        Some(a.clone()),
        "the launched image should be the first one"
    );

    cx.simulate_keystrokes(handle.into(), "right");
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from) == Some(b.clone()))
    });

    let file_menu = cx.update(|cx| {
        view.update(cx, |main, cx| {
            let mut entries = Vec::new();
            flatten_menu(&main.preview_context_menu_entries(cx), &mut entries);
            entries
        })
    });
    assert_eq!(menu_state(&file_menu, "Rename..."), Some(true));
    assert_eq!(menu_state(&file_menu, "Open With"), Some(true));
    assert_eq!(menu_state(&file_menu, "Show File Info"), Some(true));

    // Memory images have no path and disable file-only actions, but are still
    // normal decoded documents.
    let bytes = {
        let image = ImageBuffer::from_pixel(4, 3, Rgba([10u8, 20, 30, 255]));
        let mut output = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut output, image::ImageFormat::Png)
            .unwrap();
        output.into_inner()
    };
    view.update(cx, |main, cx| {
        main.open_memory(
            "clipboard.png".to_string(),
            bytes,
            picviewer::image_document::MemorySource::Clipboard,
            cx,
        );
    });
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    assert!(cx.update(|cx| view.read(cx).has_image()));
    assert!(!cx.update(|cx| view.read(cx).has_file()));
    assert!(cx.update(|cx| view.read(cx).image_path_ref().is_none()));

    let memory_menu = cx.update(|cx| {
        view.update(cx, |main, cx| {
            let mut entries = Vec::new();
            flatten_menu(&main.preview_context_menu_entries(cx), &mut entries);
            entries
        })
    });
    assert_eq!(menu_state(&memory_menu, "Rename..."), Some(false));
    assert_eq!(menu_state(&memory_menu, "Open With"), Some(false));
    assert_eq!(menu_state(&memory_menu, "Show File Info"), Some(true));
    assert_eq!(menu_state(&memory_menu, "Save Image As..."), Some(true));

    let _ = std::fs::remove_dir_all(dir);
}

/// Reload must bypass the directory-mtime reuse fast path: adding an image
/// while the directory timestamp is unchanged still has to refresh the
/// listing. std cannot open a directory on Windows, so the mtime restore is
/// Unix-only; the Windows path is covered by the platform-gated menu tests and
/// manual verification.
#[cfg(unix)]
#[gpui::test]
async fn reload_forces_a_folder_rescan(cx: &mut TestAppContext) {
    let dir = temp_dir("reload");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);
    // The config directory lives inside the scanned folder in these tests;
    // create it up front so a later settings write cannot bump the parent's
    // mtime after it has been captured.
    std::fs::create_dir_all(dir.join("config")).unwrap();

    // SAFETY: set before this app's state is initialised, matching the other
    // UI tests; the test binary owns the environment for its own app.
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

    let (handle, view) = open_window(cx, a.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    assert_eq!(cx.update(|cx| view.read(cx).folder_len_for_test()), Some(1));

    // Add a second image but keep the timestamp the scan recorded, so a
    // regular open would reuse the stale one-entry listing.
    let scanned_at = std::fs::metadata(&dir).unwrap().modified().unwrap();
    write_png(&dir.join("b.png"), [0, 0, 255, 255]);
    let directory = std::fs::File::open(&dir).unwrap();
    directory
        .set_times(std::fs::FileTimes::new().set_modified(scanned_at))
        .unwrap();
    assert_eq!(
        std::fs::metadata(&dir).unwrap().modified().unwrap(),
        scanned_at,
        "the directory must look unchanged for the reuse path to be exercised"
    );

    cx.dispatch_action(handle.into(), picviewer::actions::ReloadFile);

    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).folder_ready() && view.read(cx).folder_len_for_test() == Some(2)
        })
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn rotation_updates_size_and_is_inherited_by_the_next_image(cx: &mut TestAppContext) {
    let dir = temp_dir("rotate");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    ImageBuffer::from_pixel(8, 6, Rgba([255u8, 0, 0, 255]))
        .save(&a)
        .unwrap();
    ImageBuffer::from_pixel(10, 4, Rgba([0u8, 0, 255, 255]))
        .save(&b)
        .unwrap();

    // SAFETY: set before this app's state is initialised, matching the other
    // UI tests; the test binary owns the environment for its own app.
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

    let (handle, view) = open_window(cx, a.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    assert_eq!(cx.update(|cx| view.read(cx).image_size_for_test()), (8, 6));
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 0);

    cx.dispatch_action(handle.into(), picviewer::actions::RotateRight);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).rotation_for_test() == 90)
    });
    assert_eq!(cx.update(|cx| view.read(cx).image_size_for_test()), (6, 8));

    // Mirror is per-image: it must not disturb the inherited rotation.
    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 90);
    assert_eq!(cx.update(|cx| view.read(cx).image_size_for_test()), (6, 8));

    // The next image inherits the 90° rotation: a 10x4 file displays as 4x10.
    cx.dispatch_action(handle.into(), picviewer::actions::NextFile);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref().map(PathBuf::from) == Some(b.clone())
                && view.read(cx).image_ready()
        })
    });
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 90);
    assert_eq!(cx.update(|cx| view.read(cx).image_size_for_test()), (4, 10));

    let _ = std::fs::remove_dir_all(dir);
}

/// The preload cache belongs to the folder being viewed: switching directories
/// drops the old folder's decoded images, and preloads still in flight for the
/// old folder must not re-enter the cache when their decode finishes.
#[gpui::test]
async fn switching_folders_clears_the_preload_cache(cx: &mut TestAppContext) {
    let dir = temp_dir("cache-switch");
    let folder_a = dir.join("a");
    let folder_b = dir.join("b");
    std::fs::create_dir_all(&folder_a).unwrap();
    std::fs::create_dir_all(&folder_b).unwrap();
    let a = folder_a.join("a.png");
    let b = folder_a.join("b.png");
    let c = folder_b.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);

    // SAFETY: set before this app's state is initialised, matching the other
    // UI tests; the test binary owns the environment for its own app.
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

    let (handle, view) = open_window(cx, a.clone());
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    // Adjacent preloading caches the one neighbour of the two-image folder.
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).cache_len_for_test() > 0));

    // Folder B holds a single image, so nothing can be preloaded there: any
    // entry appearing after the switch must have leaked from folder A.
    view.update(cx, |main, cx| main.set_image(c.clone(), cx));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref().map(PathBuf::from) == Some(c.clone())
                && view.read(cx).image_ready()
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| view.read(cx).cache_len_for_test()), 0);

    // Back in folder A the neighbour is preloaded again: the in-flight guard
    // must not block inserts for the folder actually being viewed.
    view.update(cx, |main, cx| main.set_image(a.clone(), cx));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).cache_len_for_test() > 0));

    let _ = std::fs::remove_dir_all(dir);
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
