//! Crop window flows: overwriting the source file and proxy upgrades.

// The serial guard from `init_app` deliberately spans the awaits below: it
// serialises GPUI's global app state between tests, and this file's tests are
// async because window creation is a task since gpui-kit 0.13.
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
use picviewer::{app_state::AppState, dialogs::crop::CropWindow, main_window::MainWindow};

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

async fn open_window(
    cx: &mut TestAppContext,
    path: PathBuf,
    window_size: (f32, f32),
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(window_size.0), px(window_size.1)),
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
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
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

/// Minimal ICC v2 profile: sRGB primaries with a linear tone curve.
///
/// Mid-gray stores as 128 in this profile and ~187 in sRGB, so a correct
/// conversion is visible in a single pixel while a saving path that keeps the
/// file's own space leaves the 128 alone. (The core crate's unit tests build
/// the same profile; keep the two in sync.)
fn linear_icc() -> Vec<u8> {
    fn fixed(value: f32) -> [u8; 4] {
        ((value * 65_536.0).round() as i32).to_be_bytes()
    }
    fn xyz(x: f32, y: f32, z: f32) -> Vec<u8> {
        let mut tag = b"XYZ \0\0\0\0".to_vec();
        for value in [x, y, z] {
            tag.extend_from_slice(&fixed(value));
        }
        tag
    }
    fn linear_trc() -> Vec<u8> {
        // A single u8Fixed8 entry is the ICC shorthand for a pure gamma curve.
        let mut tag = b"curv\0\0\0\0".to_vec();
        tag.extend_from_slice(&1u32.to_be_bytes());
        tag.extend_from_slice(&0x0100u16.to_be_bytes());
        tag
    }

    let tags: [(&[u8; 4], Vec<u8>); 7] = [
        (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz(0.4360, 0.2225, 0.0139)),
        (b"gXYZ", xyz(0.3851, 0.7169, 0.0971)),
        (b"bXYZ", xyz(0.1431, 0.0606, 0.7141)),
        (b"rTRC", linear_trc()),
        (b"gTRC", linear_trc()),
        (b"bTRC", linear_trc()),
    ];

    let table = 128 + 4 + tags.len() * 12;
    let mut entries = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    for (signature, data) in &tags {
        entries.extend_from_slice(*signature);
        entries.extend_from_slice(&((table + body.len()) as u32).to_be_bytes());
        entries.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
    }

    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&((table + body.len()) as u32).to_be_bytes());
    icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"RGB ");
    icc[20..24].copy_from_slice(b"XYZ ");
    // Profile creation date: 2024-01-01 00:00:00.
    for (index, value) in [2024u16, 1, 1, 0, 0, 0].into_iter().enumerate() {
        let at = 24 + index * 2;
        icc[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }
    icc[36..40].copy_from_slice(b"acsp");
    icc[68..72].copy_from_slice(&fixed(0.9642));
    icc[72..76].copy_from_slice(&fixed(1.0));
    icc[76..80].copy_from_slice(&fixed(0.8249));
    icc.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    icc.extend_from_slice(&entries);
    icc.extend_from_slice(&body);
    icc
}

/// A save-in-place must write the file's own colour space back: the crop of a
/// wide-gamut source keeps its values and its ICC profile instead of being
/// retagged with the window working space.
#[gpui::test]
async fn crop_overwrite_keeps_the_source_colour_space(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("colour");
    let path = dir.join("tagged.png");
    let icc = linear_icc();
    let source = ImageBuffer::from_pixel(800, 600, Rgba([128u8, 128, 128, 255]));
    let bytes = picviewer::exporter::encode_rgba(
        &source,
        picviewer::exporter::ExportOptions {
            format: image::ImageFormat::Png,
            icc: Some(icc.clone()),
            exif: Some(exif_with_orientation(1)),
            ..Default::default()
        },
    )
    .expect("tagged PNG should encode");
    std::fs::write(&path, &bytes).unwrap();
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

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
                let state = cx.global::<AppState>();
                state.ui.dialogs.message.view.is_some() && state.ui.dialogs.message.window.is_some()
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
    cx.update_window(message_handle, |_, window, cx| {
        message_view.update(cx, |dialog, cx| dialog.confirm_for_test(window, cx));
    })
    .unwrap();

    // The default selection is 80% of the 800x600 source.
    wait_until(cx, |_| {
        image::image_dimensions(&path)
            .map(|size| size == (640, 480))
            .unwrap_or(false)
    });

    let written = std::fs::read(&path).unwrap();
    let pixels = image::load_from_memory_with_format(&written, image::ImageFormat::Png)
        .expect("the rewritten PNG should decode")
        .to_rgba8();
    assert_eq!(
        pixels.get_pixel(0, 0).0,
        [128, 128, 128, 255],
        "the overwrite must not convert the pixels into the working space"
    );

    {
        use image::ImageDecoder as _;
        let mut decoder =
            image::ImageReader::with_format(std::io::Cursor::new(written), image::ImageFormat::Png)
                .into_decoder()
                .expect("the rewritten PNG should have a decoder");
        assert_eq!(
            decoder
                .icc_profile()
                .expect("profile should be readable")
                .as_deref(),
            Some(icc.as_slice()),
            "the overwrite must keep the source ICC profile"
        );
        let embedded = decoder
            .exif_metadata()
            .expect("metadata should be readable")
            .expect("the overwrite must keep the source EXIF");
        assert!(
            embedded.ends_with(b"Test\0"),
            "the overwrite must keep the source EXIF tags"
        );
    }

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
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path, (400., 300.)).await;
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
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (400., 300.)).await;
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
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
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
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.alert.view.is_some())
    });
    let alert_view = cx.update(|cx| {
        cx.global::<AppState>()
            .ui
            .dialogs
            .alert
            .view
            .clone()
            .expect("the read-only alert should open")
    });
    assert!(
        !cx.update(|cx| alert_view.read(cx).has_confirm_action_for_test()),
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
    let _serial = init_app(cx, &dir);

    let (handle_a, view_a) = open_window(cx, a, (900., 700.)).await;
    draw(cx, handle_a);
    wait_until(cx, |cx| cx.update(|cx| view_a.read(cx).image_ready()));

    let (crop_handle, crop_view) = open_crop(cx, handle_a, &view_a);
    draw(cx, crop_handle);
    let before = cx
        .update(|cx| crop_view.read(cx).selection_for_test())
        .expect("the first window's selection should be valid");

    let (handle_b, view_b) = open_window(cx, b, (900., 700.)).await;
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
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.alert.view.is_some())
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
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo-cropped.png");
    std::fs::write(&target, b"keep").unwrap();
    let original_permissions = std::fs::metadata(&target).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&target, permissions).unwrap();

    let (handle, view) = open_window(cx, path, (900., 700.)).await;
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
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.alert.view.is_some())
    });
    let alert_view = cx.update(|cx| {
        cx.global::<AppState>()
            .ui
            .dialogs
            .alert
            .view
            .clone()
            .expect("the read-only alert should open")
    });
    assert!(
        !cx.update(|cx| alert_view.read(cx).has_confirm_action_for_test()),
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

/// Save As from the crop review must export the cropped region, including on
/// the source-space re-decode path that keeps a wide-gamut profile intact.
/// Regression: it used to re-decode the original file without replaying the
/// rotation or the selection rectangle, writing the whole original image.
#[gpui::test]
async fn crop_save_as_exports_the_cropped_source_space_pixels(cx: &mut TestAppContext) {
    use image::ImageDecoder as _;

    let _serial = serial();
    let dir = temp_dir("save-as-crop");
    let path = dir.join("photo.png");
    let icc = linear_icc();
    let source = ImageBuffer::from_pixel(800, 600, Rgba([128u8, 128, 128, 255]));
    let bytes = picviewer::exporter::encode_rgba(
        &source,
        picviewer::exporter::ExportOptions {
            format: image::ImageFormat::Png,
            icc: Some(icc.clone()),
            exif: Some(exif_with_orientation(1)),
            ..Default::default()
        },
    )
    .expect("tagged PNG should encode");
    std::fs::write(&path, &bytes).unwrap();
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo-cropped.png");

    let (handle, view) = open_window(cx, path, (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    // Rotation must be replayed on the clean source decode as well: the
    // rotated 800x600 document displays as 600x800 and the default crop is
    // 80% of that (480x640).
    cx.dispatch_action(handle.into(), picviewer::actions::RotateRight);
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 90);
    assert_eq!(
        cx.update(|cx| view.read(cx).image_size_for_test()),
        (600, 800)
    );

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

    wait_until(cx, |_| target.exists());
    assert_eq!(
        image::image_dimensions(&target).unwrap(),
        (480, 640),
        "Save As must write the selected crop, not the uncropped original"
    );
    assert_eq!(
        picviewer::image_document::embedded_profile(&target),
        Some(icc),
        "the source profile should still travel with the cropped file"
    );
    let mut decoder = image::ImageReader::open(&target)
        .expect("the export should open")
        .with_guessed_format()
        .expect("the export format should be detected")
        .into_decoder()
        .expect("the export should decode");
    let embedded = decoder
        .exif_metadata()
        .expect("metadata should be readable")
        .expect("Save As from crop must keep the source EXIF");
    assert!(
        embedded.windows(5).any(|window| window == b"Test\0"),
        "the cropped Save As must keep the source EXIF tags"
    );
    assert_eq!(
        image::metadata::Orientation::from_exif_chunk(&embedded),
        Some(image::metadata::Orientation::NoTransforms),
        "the rotated crop is upright, so its EXIF orientation must be reset"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// Save Frame As writes through the same EXIF-carrying PNG encoder path as
/// Save Image As (a still document drives the encoder; GIF/WebP sources do not
/// expose EXIF).
#[gpui::test]
async fn save_frame_as_keeps_the_source_exif_metadata(cx: &mut TestAppContext) {
    use image::{ImageDecoder as _, ImageEncoder as _};

    let _serial = serial();
    let dir = temp_dir("frame-exif");
    let path = dir.join("camera.jpg");
    // 8x6 pixels with Orientation=6: the viewer shows and saves an upright 6x8.
    let rgb = image::RgbImage::from_pixel(8, 6, image::Rgb([10, 20, 30]));
    let mut source = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut source, 90);
    encoder
        .set_exif_metadata(exif_with_orientation(6))
        .expect("the JPEG encoder accepts EXIF");
    encoder
        .write_image(rgb.as_raw(), 8, 6, image::ExtendedColorType::Rgb8)
        .expect("the source JPEG should encode");
    std::fs::write(&path, &source).unwrap();
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path, (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let out = dir.join("frame.png");
    cx.update(|cx| view.update(cx, |main, cx| main.save_frame_for_test(0, out.clone(), cx)));
    wait_until(cx, |_| out.exists());

    let mut decoder = image::ImageReader::open(&out)
        .expect("the exported frame should open")
        .with_guessed_format()
        .expect("the frame format should be detected")
        .into_decoder()
        .expect("the exported frame should decode");
    let embedded = decoder
        .exif_metadata()
        .expect("metadata should be readable")
        .expect("Save Frame As must keep the source EXIF");
    assert!(
        embedded.ends_with(b"Test\0"),
        "the frame must keep the non-orientation tags"
    );
    assert_eq!(
        image::metadata::Orientation::from_exif_chunk(&embedded),
        Some(image::metadata::Orientation::NoTransforms),
        "the written frame is upright, so orientation must be reset"
    );
    assert_eq!(
        image::image_dimensions(&out).unwrap(),
        (6, 8),
        "the frame follows the viewer's EXIF orientation"
    );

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
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let document = picviewer::image_document::ImageDocument::load(&path).unwrap();
    cx.update(|cx| {
        picviewer::windows::open_export_window(
            cx,
            document,
            Some(path.clone()),
            0,
            picviewer::windows::SourceReplay::default(),
            None,
            None,
        )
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

#[gpui::test]
async fn successful_export_re_enables_viewer_commands(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("export-success-menu");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(64, 48, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo.png");

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let document = picviewer::image_document::ImageDocument::load(&path).unwrap();
    cx.update(|cx| {
        picviewer::windows::open_export_window(
            cx,
            document,
            Some(path.clone()),
            0,
            picviewer::windows::SourceReplay::default(),
            None,
            None,
        )
    });
    cx.run_until_parked();
    let (export_handle, export_view) = cx.update(|cx| {
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .export
                .window
                .expect("the export dialog should open"),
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
    assert_eq!(app_menu_disabled(cx, "RotateRight"), Some(true));
    cx.update_window(export_handle, |_, window, cx| {
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();
    wait_until(cx, |_| target.exists());
    cx.run_until_parked();
    assert_eq!(
        app_menu_disabled(cx, "RotateRight"),
        Some(false),
        "a successful export must clear the dialog blocker even when the window is hidden"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// An export must keep the source file's own colour space, the same way
/// save-in-place does. The working-space pixels were already clipped during
/// decode, so writing them back would permanently narrow a wide-gamut file even
/// though the viewer looked correct.
#[gpui::test]
async fn export_keeps_the_source_colour_space(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("export-colour");
    let path = dir.join("tagged.png");
    let icc = linear_icc();
    let source = ImageBuffer::from_pixel(64, 48, Rgba([128u8, 128, 128, 255]));
    let bytes = picviewer::exporter::encode_rgba(
        &source,
        picviewer::exporter::ExportOptions {
            format: image::ImageFormat::Png,
            icc: Some(icc.clone()),
            ..Default::default()
        },
    )
    .expect("tagged PNG should encode");
    std::fs::write(&path, &bytes).unwrap();
    let _serial = init_app(cx, &dir);

    // The viewer converts into the working space, where mid-gray reads ~187.
    let document = picviewer::image_document::ImageDocument::load_with(
        &path,
        picviewer::image_document::ColorSpaceMode::AutoDetect,
    )
    .unwrap();
    let working = document.frame_rgba(0).expect("one frame");
    assert!(
        working.get_pixel(0, 0).0[0] > 160,
        "the working-space copy should already be lifted"
    );

    let out = dir.join("out.png");
    cx.update(|cx| {
        picviewer::windows::start_export(
            cx,
            document,
            0,
            out.clone(),
            picviewer::exporter::ExportOptions {
                format: image::ImageFormat::Png,
                icc: picviewer::image_document::working_space_icc(),
                ..Default::default()
            },
            picviewer::windows::SourceReplay::default(),
            Some(path.clone()),
            None,
        );
    });
    wait_until(cx, |_| out.exists());

    // Exported pixels keep the file's own values...
    let written = image::open(&out).expect("read back the export").to_rgba8();
    assert_eq!(
        written.get_pixel(0, 0).0,
        [128, 128, 128, 255],
        "export must not bake the working-space conversion back into the file"
    );
    // ...and its profile, so those values stay meaningful.
    assert_eq!(
        picviewer::image_document::embedded_profile(&out),
        Some(icc),
        "the source profile should travel with the exported file"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// An untagged source keeps its encoded values, and the export now carries an
/// explicit sRGB profile. It must never be tagged Display P3: the pixels were
/// not converted, so a P3 tag would make every other application show them
/// differently.
#[gpui::test]
async fn export_tags_an_untagged_file_as_srgb(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("export-untagged");
    let path = dir.join("plain.png");
    ImageBuffer::from_pixel(64, 48, Rgba([90u8, 120, 150, 255]))
        .save(&path)
        .unwrap();
    let _serial = init_app(cx, &dir);

    let document = picviewer::image_document::ImageDocument::load_with(
        &path,
        picviewer::image_document::ColorSpaceMode::AutoDetect,
    )
    .unwrap();

    let out = dir.join("copy.png");
    cx.update(|cx| {
        picviewer::windows::start_export(
            cx,
            document,
            0,
            out.clone(),
            picviewer::exporter::ExportOptions {
                format: image::ImageFormat::Png,
                icc: picviewer::image_document::working_space_icc(),
                ..Default::default()
            },
            picviewer::windows::SourceReplay::default(),
            Some(path.clone()),
            None,
        );
    });
    wait_until(cx, |_| out.exists());

    let written = image::open(&out).expect("read back the export").to_rgba8();
    assert_eq!(
        written.get_pixel(0, 0).0,
        [90, 120, 150, 255],
        "an untagged source must keep its encoded values"
    );
    let profile = picviewer::image_document::embedded_profile(&out)
        .expect("the export must carry its colour profile");
    assert!(
        picviewer::image_document::is_srgb_profile(&profile),
        "the tag must describe sRGB, never Display P3"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// Exporting a photo keeps its EXIF, with Orientation reset to 1 because the
/// written pixels already went through the viewer's orientation handling.
#[gpui::test]
async fn export_keeps_the_source_exif_metadata(cx: &mut TestAppContext) {
    use image::{ImageDecoder as _, ImageEncoder as _};

    let _serial = serial();
    let dir = temp_dir("export-exif");
    let path = dir.join("camera.jpg");
    // A portrait shot stored sideways: 8x6 pixels with Orientation=6, so the
    // viewer shows (and exports) an upright 6x8 image.
    let rgb = image::RgbImage::from_pixel(8, 6, image::Rgb([10, 20, 30]));
    let mut source = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut source, 90);
    encoder
        .set_exif_metadata(exif_with_orientation(6))
        .expect("the JPEG encoder accepts EXIF");
    encoder
        .write_image(rgb.as_raw(), 8, 6, image::ExtendedColorType::Rgb8)
        .expect("the source JPEG should encode");
    std::fs::write(&path, &source).unwrap();
    let _serial = init_app(cx, &dir);

    let document = picviewer::image_document::ImageDocument::load_with(
        &path,
        picviewer::image_document::ColorSpaceMode::AutoDetect,
    )
    .unwrap();
    assert_eq!(
        (document.meta.width, document.meta.height),
        (6, 8),
        "the viewer applies the EXIF orientation to the pixels"
    );
    assert!(
        document.meta.exif.is_some(),
        "loading the file must keep its raw EXIF for exports"
    );

    let out = dir.join("out.png");
    let exif = document.meta.exif.clone();
    cx.update(|cx| {
        picviewer::windows::start_export(
            cx,
            document,
            0,
            out.clone(),
            picviewer::exporter::ExportOptions {
                format: image::ImageFormat::Png,
                icc: picviewer::image_document::working_space_icc(),
                exif,
                ..Default::default()
            },
            picviewer::windows::SourceReplay::default(),
            Some(path.clone()),
            None,
        );
    });
    wait_until(cx, |_| out.exists());

    let mut decoder = image::ImageReader::open(&out)
        .expect("the export should open")
        .with_guessed_format()
        .expect("the export format should be detected")
        .into_decoder()
        .expect("the export should decode");
    let embedded = decoder
        .exif_metadata()
        .expect("metadata should be readable")
        .expect("the export must carry the source EXIF");
    assert!(
        embedded.ends_with(b"Test\0"),
        "the non-orientation tags must survive the export"
    );
    assert_eq!(
        image::metadata::Orientation::from_exif_chunk(&embedded),
        Some(image::metadata::Orientation::NoTransforms),
        "Orientation must be reset for the already-upright pixels"
    );
    assert_eq!(
        image::image_dimensions(&out).unwrap(),
        (6, 8),
        "the exported pixels follow the source orientation"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// The export dialog offers an EXIF checkbox only when the source has EXIF,
/// starts checked, and strips the metadata when the user unchecks it.
#[gpui::test]
async fn export_dialog_exif_checkbox_defaults_on_and_can_strip_metadata(cx: &mut TestAppContext) {
    use image::{ImageDecoder as _, ImageEncoder as _};

    let _serial = serial();
    let dir = temp_dir("export-exif-toggle");
    let path = dir.join("camera.jpg");
    // Portrait shot stored sideways; the source carries EXIF to show the box.
    let rgb = image::RgbImage::from_pixel(8, 6, image::Rgb([10, 20, 30]));
    let mut source = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut source, 90);
    encoder
        .set_exif_metadata(exif_with_orientation(6))
        .expect("the JPEG encoder accepts EXIF");
    encoder
        .write_image(rgb.as_raw(), 8, 6, image::ExtendedColorType::Rgb8)
        .expect("the source JPEG should encode");
    std::fs::write(&path, &source).unwrap();
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("camera.jpg");

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let document = picviewer::image_document::ImageDocument::load(&path).unwrap();
    cx.update(|cx| {
        picviewer::windows::open_export_window(
            cx,
            document,
            Some(path.clone()),
            0,
            picviewer::windows::SourceReplay::default(),
            None,
            None,
        )
    });
    cx.run_until_parked();
    let (export_handle, export_view) = export_dialog(cx);
    draw(cx, export_handle);
    assert!(
        cx.update(|cx| export_view.read(cx).keep_exif_for_test()),
        "the EXIF checkbox must default to checked when the source carries EXIF"
    );

    // Unchecking drops the metadata from the written file.
    cx.update(|cx| export_view.update(cx, |dialog, cx| dialog.set_keep_exif_for_test(false, cx)));
    cx.update_window(export_handle, |_, window, cx| {
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();
    wait_until(cx, |_| target.exists());
    cx.run_until_parked();

    let mut decoder = image::ImageReader::open(&target)
        .expect("the export should open")
        .with_guessed_format()
        .expect("the export format should be detected")
        .into_decoder()
        .expect("the export should decode");
    assert!(
        decoder
            .exif_metadata()
            .expect("metadata should be readable")
            .is_none(),
        "unchecking the EXIF box must drop the source metadata"
    );
    assert_eq!(
        image::image_dimensions(&target).unwrap(),
        (6, 8),
        "the un-EXIF'd export still follows the source orientation"
    );

    // Reopening the dialog starts with the box checked again and the sharing
    // sanitization off.
    let document = picviewer::image_document::ImageDocument::load(&path).unwrap();
    cx.update(|cx| {
        picviewer::windows::open_export_window(
            cx,
            document,
            Some(path.clone()),
            0,
            picviewer::windows::SourceReplay::default(),
            None,
            None,
        )
    });
    cx.run_until_parked();
    let (sanitize_handle, reopened) = export_dialog(cx);
    assert!(
        cx.update(|cx| reopened.read(cx).keep_exif_for_test()),
        "each open must reset the EXIF checkbox to checked"
    );
    assert!(
        !cx.update(|cx| reopened.read(cx).sanitize_exif_for_test()),
        "sharing sanitization must start off on each open"
    );

    // Enabling the sharing option keeps EXIF but drops identifying tags
    // (the fixture's Make "Test") while keeping Orientation reset.
    std::fs::remove_file(&target).unwrap();
    cx.update(|cx| {
        reopened.update(cx, |dialog, cx| {
            dialog.set_sanitize_exif_for_test(true, cx);
        })
    });
    cx.update_window(sanitize_handle, |_, window, cx| {
        reopened.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();
    wait_until(cx, |_| target.exists());
    cx.run_until_parked();

    let mut decoder = image::ImageReader::open(&target)
        .expect("the sanitized export should open")
        .with_guessed_format()
        .expect("the export format should be detected")
        .into_decoder()
        .expect("the export should decode");
    let embedded = decoder
        .exif_metadata()
        .expect("metadata should be readable")
        .expect("the sanitized export must still carry the technical EXIF");
    assert!(
        !embedded.windows(5).any(|window| window == b"Test\0"),
        "the identifying Make tag must be stripped"
    );
    assert_eq!(
        image::metadata::Orientation::from_exif_chunk(&embedded),
        Some(image::metadata::Orientation::NoTransforms),
        "Orientation must stay reset for the already-upright pixels"
    );
    assert_eq!(
        image::image_dimensions(&target).unwrap(),
        (6, 8),
        "the sanitized export still follows the source orientation"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// Per-pixel unique colours, so a dropped mirror/rotation cannot hide behind a
/// solid source.
fn gradient_source(width: u32, height: u32) -> image::RgbaImage {
    image::ImageBuffer::from_fn(width, height, |x, y| {
        let r = (x * 255 / (width - 1).max(1)) as u8;
        let g = (y * 255 / (height - 1).max(1)) as u8;
        let b = ((x + 2 * y) * 255 / (width + 2 * height).max(1)) as u8;
        Rgba([r, g, b, 255])
    })
}

/// Minimal little-endian TIFF EXIF payload: IFD0 carries Orientation and an
/// ASCII Make value ("Test").
fn exif_with_orientation(orientation: u16) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"II");
    data.extend_from_slice(&42u16.to_le_bytes());
    data.extend_from_slice(&8u32.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    // Orientation (SHORT, count 1, inline value).
    data.extend_from_slice(&0x0112u16.to_le_bytes());
    data.extend_from_slice(&3u16.to_le_bytes());
    data.extend_from_slice(&1u32.to_le_bytes());
    data.extend_from_slice(&orientation.to_le_bytes());
    data.extend_from_slice(&[0, 0]);
    // Make (ASCII, count 5, value at offset 38).
    data.extend_from_slice(&0x010Fu16.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&5u32.to_le_bytes());
    data.extend_from_slice(&38u32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes()); // next IFD
    data.extend_from_slice(b"Test\0");
    data
}

fn write_tagged_png(path: &std::path::Path, source: &image::RgbaImage, icc: &[u8]) {
    let bytes = picviewer::exporter::encode_rgba(
        source,
        picviewer::exporter::ExportOptions {
            format: image::ImageFormat::Png,
            icc: Some(icc.to_vec()),
            ..Default::default()
        },
    )
    .expect("tagged PNG should encode");
    std::fs::write(path, &bytes).unwrap();
}

fn export_dialog(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<picviewer::dialogs::export::ExportDialog>,
) {
    cx.update(|cx| {
        let state = cx.global::<AppState>();
        (
            state
                .ui
                .dialogs
                .export
                .window
                .expect("the export dialog should open"),
            state
                .ui
                .dialogs
                .export
                .view
                .clone()
                .expect("the export view should be cached"),
        )
    })
}

#[gpui::test]
async fn crop_save_as_replays_mirror_orientation(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("save-as-mirror");
    let path = dir.join("photo.png");
    let icc = linear_icc();
    let source = gradient_source(800, 600);
    write_tagged_png(&path, &source, &icc);
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo-cropped.png");

    let (handle, view) = open_window(cx, path, (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test().1)
    });

    let (crop_handle, crop_view) = open_crop(cx, handle, &view);
    draw(cx, crop_handle);
    cx.update(|cx| crop_view.update(cx, |this, cx| this.preview_review(cx)));
    cx.dispatch_action(crop_handle, picviewer::actions::SaveImageAs);
    cx.run_until_parked();

    let (export_handle, export_view) = export_dialog(cx);
    draw(cx, export_handle);
    cx.update_window(export_handle, |_, window, cx| {
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();
    wait_until(cx, |_| target.exists());

    // The default crop is the centred 80% of the 800x600 mirrored document:
    // (80, 60, 640, 480) in mirrored coordinates.
    let output = image::open(&target).unwrap().to_rgba8();
    assert_eq!((output.width(), output.height()), (640, 480));
    for (x, y, pixel) in output.enumerate_pixels() {
        let expected = source.get_pixel(799 - (x + 80), y + 60).0;
        assert_eq!(
            pixel.0, expected,
            "pixel ({x},{y}) must come from the mirrored source crop"
        );
    }
    assert_eq!(
        picviewer::image_document::embedded_profile(&target),
        Some(icc),
        "the source profile should still travel with the cropped file"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_overwrite_replays_mirror_orientation(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("overwrite-mirror");
    let path = dir.join("tagged.png");
    let icc = linear_icc();
    let source = gradient_source(800, 600);
    write_tagged_png(&path, &source, &icc);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone(), (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test().1)
    });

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
                let state = cx.global::<AppState>();
                state.ui.dialogs.message.view.is_some() && state.ui.dialogs.message.window.is_some()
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
    cx.update_window(message_handle, |_, window, cx| {
        message_view.update(cx, |dialog, cx| dialog.confirm_for_test(window, cx));
    })
    .unwrap();

    wait_until(cx, |_| {
        image::image_dimensions(&path)
            .map(|size| size == (640, 480))
            .unwrap_or(false)
    });

    let written = std::fs::read(&path).unwrap();
    let pixels = image::load_from_memory_with_format(&written, image::ImageFormat::Png)
        .expect("the rewritten PNG should decode")
        .to_rgba8();
    for (x, y, pixel) in pixels.enumerate_pixels() {
        let expected = source.get_pixel(799 - (x + 80), y + 60).0;
        assert_eq!(
            pixel.0, expected,
            "pixel ({x},{y}) must come from the mirrored source crop"
        );
    }
    assert_eq!(
        picviewer::image_document::embedded_profile(&path),
        Some(icc),
        "the overwrite must keep the source ICC profile"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn mirrored_save_image_as_exports_the_mirrored_source_space(cx: &mut TestAppContext) {
    let _serial = serial();
    let dir = temp_dir("save-as-main-mirror");
    let path = dir.join("photo.png");
    let icc = linear_icc();
    let source = gradient_source(64, 48);
    write_tagged_png(&path, &source, &icc);
    let _serial = init_app(cx, &dir);

    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));
    let target = out_dir.join("photo.png");

    let (handle, view) = open_window(cx, path, (900., 700.)).await;
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test().1)
    });

    cx.dispatch_action(handle.into(), picviewer::actions::SaveImageAs);
    cx.run_until_parked();
    let (export_handle, export_view) = export_dialog(cx);
    draw(cx, export_handle);
    cx.update_window(export_handle, |_, window, cx| {
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();
    wait_until(cx, |_| target.exists());

    let output = image::open(&target).unwrap().to_rgba8();
    assert_eq!((output.width(), output.height()), (64, 48));
    for (x, y, pixel) in output.enumerate_pixels() {
        let expected = source.get_pixel(63 - x, y).0;
        assert_eq!(
            pixel.0, expected,
            "pixel ({x},{y}) must be the mirrored source value"
        );
    }
    assert_eq!(
        picviewer::image_document::embedded_profile(&target),
        Some(icc),
        "the source profile should still travel with the exported file"
    );

    let _ = std::fs::remove_dir_all(dir);
}
