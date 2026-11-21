//! Crop window flows: overwriting the source file and proxy upgrades.

use std::{path::PathBuf, time::Duration};

use gpui::TestAppContext;
use gpui_kit::{
    AppContext, Bounds, Entity, Point, WindowBounds, WindowHandle, WindowOptions, base::Root, px,
    size,
};
use image::{ImageBuffer, Rgba};
use picviewer::{app_state::AppState, dialogs::crop::CropWindow, main_window::MainWindow};

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-crop-{tag}-{}-{}",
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

fn wait_until(cx: &mut TestAppContext, mut predicate: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..400 {
        cx.run_until_parked();
        if predicate(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(predicate(cx), "timed out waiting for the UI state");
}

fn init_app(cx: &mut TestAppContext, dir: &std::path::Path) {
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
}

fn app_menu_disabled(cx: &mut TestAppContext, action_name: &str) -> Option<bool> {
    let menus = cx.update(|cx| picviewer::app_menu::build(cx));
    fn find(items: &[gpui_kit::MenuItem], action_name: &str) -> Option<bool> {
        for item in items {
            match item {
                gpui_kit::MenuItem::Action {
                    action, disabled, ..
                } => {
                    if action.name().rsplit("::").next() == Some(action_name) {
                        return Some(*disabled);
                    }
                }
                gpui_kit::MenuItem::Submenu(menu) => {
                    if let Some(found) = find(&menu.items, action_name) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }
    menus.iter().find_map(|menu| find(&menu.items, action_name))
}

fn open_window(
    cx: &mut TestAppContext,
    path: PathBuf,
    window_size: (f32, f32),
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(window_size.0), px(window_size.1)),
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

fn draw(cx: &mut TestAppContext, handle: impl Into<gpui_kit::AnyWindowHandle>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

fn open_crop(
    cx: &mut TestAppContext,
    handle: WindowHandle<Root>,
    view: &Entity<MainWindow>,
) -> (gpui_kit::AnyWindowHandle, Entity<CropWindow>) {
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .crop
                .window
                .expect("the crop window should be created"),
            state
                .ui
                .dialogs
                .crop
                .view
                .clone()
                .expect("the crop view should be cached"),
        )
    })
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

/// The proxy budget override is process-wide, so the tests in this binary must
/// not interleave.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|error| error.into_inner())
}

#[gpui::test]
async fn crop_overwrite_rewrites_the_file_and_resets_rotation(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("overwrite");
    let path = dir.join(format!(
        "photo-{}.png",
        "a-very-long-file-name-for-the-overwrite-confirmation-dialog".repeat(3)
    ));
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    // Rotate right so the saved pixels must bake the rotation in.
    cx.dispatch_action(handle.into(), picviewer::actions::RotateRight);
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 90);
    assert_eq!(
        cx.update(|cx| view.read(cx).image_size_for_test()),
        (600, 800)
    );

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);
    cx.update(|cx| crop_view.update(cx, |this, cx| this.preview_review(cx)));
    draw(cx, crop_handle);

    cx.update_window(crop_handle, |_, window, cx| {
        crop_view.update(cx, |this, cx| this.overwrite_for_test(window, cx));
    })
    .unwrap();

    let (message_handle, message_view) = {
        wait_until(cx, |cx| {
            cx.update(|cx| {
                cx.global::<AppState>().ui.dialogs.message.view.is_some()
                    && cx.global::<AppState>().ui.dialogs.message.window.is_some()
            })
        });
        cx.update(|cx| {
            let state = cx.global::<AppState>();
            (
                state
                    .ui
                    .dialogs
                    .message
                    .window
                    .expect("the overwrite confirmation should open"),
                state
                    .ui
                    .dialogs
                    .message
                    .view
                    .clone()
                    .expect("the message view should be cached"),
            )
        })
    };
    draw(cx, message_handle);
    let message_height = cx
        .update_window(message_handle, |_, window, _| {
            window.bounds().size.height.as_f32()
        })
        .unwrap();
    assert!(
        message_height > 162.0,
        "a long confirmation message must grow the dialog (got {message_height})"
    );
    cx.update_window(message_handle, |_, window, cx| {
        message_view.update(cx, |dialog, cx| dialog.confirm_for_test(window, cx));
    })
    .unwrap();

    // The default selection is 80% of the rotated 600x800 document.
    wait_until(cx, |_| {
        image::image_dimensions(&path)
            .map(|size| size == (480, 640))
            .unwrap_or(false)
    });
    // The viewer reloads the written file with the inherited rotation cleared.
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(path.as_path()))
    });
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_size_for_test()) == (480, 640)
    });
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 0);

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_upgrades_a_tiny_proxy(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("proxy");
    let path = dir.join("huge.jpg");
    // Force a tiny proxy budget so the preview clearly outruns the decode.
    let _budget = ProxyBudgetOverride::set(700_000);
    image::RgbImage::from_pixel(6000, 4200, image::Rgb([20, 40, 60]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let (handle, view) = open_window(cx, path, (400., 300.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    assert!(
        cx.update(|cx| view.read(cx).is_proxy()),
        "the main viewer should keep the proxy"
    );

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);

    // The render pass sees the tiny proxy and starts the full decode.
    wait_until(cx, |cx| {
        !cx.update(|cx| crop_view.read(cx).is_proxy_for_test())
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_stops_retrying_a_failed_proxy_upgrade(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("proxy-fail");
    let _budget = ProxyBudgetOverride::set(700_000);
    let path = dir.join("huge.jpg");
    image::RgbImage::from_pixel(6000, 4200, image::Rgb([20, 40, 60]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (400., 300.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    assert!(
        cx.update(|cx| view.read(cx).is_proxy()),
        "the main viewer should keep the proxy"
    );

    // Corrupt the source after the proxy decode so the full load fails.
    std::fs::write(&path, b"not a jpeg").unwrap();

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);
    wait_until(cx, |cx| {
        cx.update(|cx| crop_view.read(cx).upgrade_failed_for_test())
    });
    let attempts = cx.update(|cx| crop_view.read(cx).upgrade_attempts_for_test());
    assert_eq!(attempts, 1, "the failed upgrade should not be retried");

    // Extra frames must not start another decode.
    for _ in 0..4 {
        draw(cx, crop_handle);
        cx.run_until_parked();
    }
    assert_eq!(
        cx.update(|cx| crop_view.read(cx).upgrade_attempts_for_test()),
        attempts
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_overwrite_refuses_a_read_only_file(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("readonly");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);
    cx.update(|cx| crop_view.update(cx, |this, cx| this.preview_review(cx)));

    let original_permissions = std::fs::metadata(&path).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&path, permissions).unwrap();
    let before = std::fs::read(&path).unwrap();

    cx.update_window(crop_handle, |_, window, cx| {
        crop_view.update(cx, |this, cx| this.overwrite_for_test(window, cx));
    })
    .unwrap();

    wait_until(cx, |cx| {
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.message.view.is_some())
    });
    let message_view = cx.update(|cx| {
        cx.global::<AppState>()
            .ui
            .dialogs
            .message
            .view
            .clone()
            .expect("the read-only alert should open")
    });
    assert!(
        !cx.update(|cx| message_view.read(cx).has_confirm_action_for_test()),
        "a read-only file must not reach the overwrite confirmation"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "the read-only file must stay untouched"
    );

    std::fs::set_permissions(&path, original_permissions).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_keeps_the_session_of_another_window(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("two-windows");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    ImageBuffer::from_pixel(800, 600, Rgba([200u8, 10, 10, 255]))
        .save(&a)
        .unwrap();
    ImageBuffer::from_pixel(400, 300, Rgba([10u8, 200, 10, 255]))
        .save(&b)
        .unwrap();
    init_app(cx, &dir);

    let (handle_a, view_a) = open_window(cx, a, (900., 700.));
    draw(cx, handle_a);
    wait_until(cx, |cx| cx.update(|cx| view_a.read(cx).image_ready()));

    let (crop_handle, crop_view) = open_crop(cx, handle_a, &view_a);
    draw(cx, crop_handle);
    let before = cx
        .update(|cx| crop_view.read(cx).selection_for_test())
        .expect("the first window's selection should be valid");

    let (handle_b, view_b) = open_window(cx, b, (900., 700.));
    draw(cx, handle_b);
    wait_until(cx, |cx| cx.update(|cx| view_b.read(cx).image_ready()));

    // Crop from the second window must not reset the first session.
    cx.update_window(handle_b.into(), |_, window, cx| {
        view_b.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        cx.update(|cx| crop_view.read(cx).selection_for_test()),
        Some(before),
        "the other window's crop selection must survive"
    );
    wait_until(cx, |cx| {
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.message.view.is_some())
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_save_as_refuses_a_read_only_target(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("save-as-readonly");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo-cropped.png");
    std::fs::write(&target, b"keep").unwrap();
    let original_permissions = std::fs::metadata(&target).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&target, permissions).unwrap();

    let (handle, view) = open_window(cx, path, (900., 700.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);
    cx.update(|cx| crop_view.update(cx, |this, cx| this.preview_review(cx)));
    cx.dispatch_action(crop_handle, picviewer::actions::SaveImageAs);
    cx.run_until_parked();

    let (export_handle, export_view) = cx.update(|cx| {
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .export
                .window
                .expect("Save Image As should open the export dialog"),
            state
                .ui
                .dialogs
                .export
                .view
                .clone()
                .expect("the export view should be cached"),
        )
    });
    draw(cx, export_handle);
    cx.update_window(export_handle, |_, window, cx| {
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();

    wait_until(cx, |cx| {
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.message.view.is_some())
    });
    let message_view = cx.update(|cx| {
        cx.global::<AppState>()
            .ui
            .dialogs
            .message
            .view
            .clone()
            .expect("the read-only alert should open")
    });
    assert!(
        !cx.update(|cx| message_view.read(cx).has_confirm_action_for_test()),
        "a read-only target must not reach the replace confirmation"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"keep",
        "the read-only target must stay untouched"
    );
    assert!(
        cx.update(|cx| crop_view.read(cx).review_for_test()),
        "the crop review should stay on screen after a refused save"
    );

    std::fs::set_permissions(&target, original_permissions).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn export_dialog_disables_viewer_commands(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("export-menu");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.));
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let document = picviewer::image_document::ImageDocument::load(&path).unwrap();
    cx.update(|cx| {
        picviewer::windows::open_export_window(cx, document, Some(path.clone()), 0, 0, None, None)
    });
    cx.run_until_parked();
    let export_handle = cx.update(|cx| {
        cx.global::<AppState>()
            .ui
            .dialogs
            .export
            .window
            .expect("the export dialog should open")
    });
    draw(cx, export_handle);
    assert_eq!(
        app_menu_disabled(cx, "RotateRight"),
        Some(true),
        "viewer commands are disabled while a dialog owns the keyboard"
    );

    cx.simulate_keystrokes(export_handle, "escape");
    cx.run_until_parked();
    assert_eq!(
        app_menu_disabled(cx, "RotateRight"),
        Some(false),
        "closing the dialog re-enables the viewer commands"
    );

    let _ = std::fs::remove_dir_all(dir);
}
