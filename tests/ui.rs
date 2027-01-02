//! End-to-end window interaction: real key bindings, folder navigation and
//! asynchronous image loading through GPUI's test harness.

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
use image::{Delay, Frame, ImageBuffer, Rgba, codecs::gif::GifEncoder};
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

fn menu_state(entries: &[(String, bool)], label: &str) -> Option<bool> {
    entries
        .iter()
        .find(|(candidate, _)| candidate == label)
        .map(|(_, enabled)| *enabled)
}

/// One command as presented by a menu surface, keyed by its action name.
#[derive(Clone, Debug, PartialEq)]
struct MenuCommand {
    label: String,
    enabled: bool,
    checked: bool,
}

fn action_key(action: &dyn gpui_kit::Action) -> String {
    action
        .name()
        .rsplit("::")
        .next()
        .unwrap_or_default()
        .to_string()
}

fn remember_native_commands(
    items: &[gpui_kit::MenuItem],
    out: &mut std::collections::HashMap<String, MenuCommand>,
) {
    for item in items {
        match item {
            gpui_kit::MenuItem::Action {
                name,
                action,
                checked,
                disabled,
                ..
            } => {
                out.insert(
                    action_key(action.as_ref()),
                    MenuCommand {
                        label: name.to_string(),
                        enabled: !*disabled,
                        checked: *checked,
                    },
                );
            }
            gpui_kit::MenuItem::Submenu(menu) => remember_native_commands(&menu.items, out),
            _ => {}
        }
    }
}

fn remember_context_commands(
    entries: &[MenuEntry],
    out: &mut std::collections::HashMap<String, MenuCommand>,
) {
    for entry in entries {
        if entry.separator {
            continue;
        }
        if let Some(action) = &entry.action {
            out.insert(
                action_key(action.as_ref()),
                MenuCommand {
                    label: entry.label.to_string(),
                    enabled: entry.enabled,
                    checked: entry.checked,
                },
            );
        }
        if let Some(submenu) = &entry.submenu {
            remember_context_commands(submenu, out);
        }
    }
}

fn write_png(path: &PathBuf, color: [u8; 4]) {
    ImageBuffer::from_pixel(8, 6, Rgba(color))
        .save(path)
        .unwrap();
}

/// A 2x2 image whose four pixels are distinct, so any mirror or rotation is
/// visible in the top-left pixel alone.
fn write_pattern_png(path: &PathBuf) {
    let pixels = [
        [200u8, 10, 10, 255],
        [20, 200, 20, 255],
        [10, 20, 200, 255],
        [240, 240, 20, 255],
    ];
    ImageBuffer::from_fn(2, 2, |x, y| Rgba(pixels[(y * 2 + x) as usize]))
        .save(path)
        .unwrap();
}

fn write_jpeg(path: &PathBuf, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([20, 40, 60]))
        .save(path)
        .unwrap();
}

fn write_gif(path: &PathBuf, width: u32, height: u32) {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        let frame = |color| {
            Frame::from_parts(
                ImageBuffer::from_pixel(width, height, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            )
        };
        encoder
            .encode_frames(vec![frame([255, 0, 0, 255]), frame([0, 0, 255, 255])])
            .unwrap();
    }
    std::fs::write(path, bytes).unwrap();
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

#[gpui::test]
async fn large_jpeg_proxy_upgrades_and_downgrades(cx: &mut TestAppContext) {
    let dir = temp_dir("proxy");
    let path = dir.join("huge.jpg");
    // Force a small proxy budget so the test is independent of machine memory.
    let _budget = ProxyBudgetOverride::set(4_000_000);
    write_jpeg(&path, 6000, 4200);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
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

    // Zoom back out; the downgrade should prepare the proxy texture in the
    // background so the swap does not show a loading frame.
    let scale = cx
        .update_window(handle.into(), |_, window, _| window.scale_factor())
        .unwrap();
    let before_downgrade = cx.update(|cx| view.read(cx).prescaled_install_count());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.zoom_for_test(0.1, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).is_proxy() && view.read(cx).prescaled_install_count() > before_downgrade
        })
    });
    let (width, height) = cx
        .update(|cx| view.read(cx).display_texture_size())
        .expect("the downgrade should install a prescaled proxy texture");
    assert!(
        (width as i64 - (6000.0 * 0.1 * scale).round() as i64).abs() <= 2,
        "downgrade texture width {width}"
    );
    assert!(
        (height as i64 - (4200.0 * 0.1 * scale).round() as i64).abs() <= 2,
        "downgrade texture height {height}"
    );
    assert!(!cx.update(|cx| view.read(cx).awaiting_first_texture()));

    // Zoom back into the proxy-upgrade band: the full image is again smaller
    // than its display size, so the upgrade must prescale it too.
    let before_upgrade = cx.update(|cx| view.read(cx).prescaled_install_count());
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.zoom_for_test(0.45, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            !view.read(cx).is_proxy() && view.read(cx).prescaled_install_count() > before_upgrade
        })
    });
    let (width, height) = cx
        .update(|cx| view.read(cx).display_texture_size())
        .expect("the upgrade should install a prescaled full-resolution texture");
    assert!(
        (width as i64 - (6000.0 * 0.45 * scale).round() as i64).abs() <= 2,
        "upgrade texture width {width}"
    );
    assert!(
        (height as i64 - (4200.0 * 0.45 * scale).round() as i64).abs() <= 2,
        "upgrade texture height {height}"
    );
    assert!(!cx.update(|cx| view.read(cx).awaiting_first_texture()));

    // Positive side of the render guard: each transition above must be
    // observed by its counter. A guard that only asserts "nothing changed"
    // would still pass if a counter were quietly disconnected.
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    let effects = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    assert!(
        effects.proxy_tasks >= 3,
        "the guard must observe the upgrade, downgrade and second upgrade ({effects:?})"
    );
    assert!(
        effects.navigator_tasks >= 1,
        "zooming past the viewport must request a navigator rebuild ({effects:?})"
    );
    assert!(
        effects.texture_releases >= 1,
        "replacing a display texture must flush a release on the next frame ({effects:?})"
    );
    assert!(
        effects.resample_debounces >= 1,
        "zooming must schedule the 50 ms resample debounce from the render path ({effects:?})"
    );
}

#[gpui::test]
async fn a_downscaled_animation_does_not_stay_on_the_loading_screen(cx: &mut TestAppContext) {
    let dir = temp_dir("anim-loading");
    // Larger than the 900x700 test window, so the fitted animation needs a
    // display-sized resample (the path that used to leave `awaiting_first` set).
    let path = dir.join("big.gif");
    write_gif(&path, 1200, 900);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();

    assert!(
        !cx.update(|cx| view.read(cx).awaiting_first_texture()),
        "an animation with its own frame resampling must leave the loading state"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn corrupt_thumbnail_is_not_retried_every_frame(cx: &mut TestAppContext) {
    let dir = temp_dir("thumb-fail");
    let good = dir.join("good.png");
    let broken = dir.join("broken.png");
    write_png(&good, [200, 20, 20, 255]);
    write_png(&broken, [20, 200, 20, 255]);
    // Keep a valid PNG header but truncate the pixel data: the folder scan
    // accepts it, the thumbnail decode fails.
    let bytes = std::fs::read(&broken).unwrap();
    std::fs::write(&broken, &bytes[..bytes.len().min(40)]).unwrap();

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, good.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    // The sidebar only decodes while a frame is drawn: pump frames until the
    // corrupt file's decode has failed and been remembered. `wait_until`
    // parks the executor between draws so background failures land.
    wait_until(cx, |cx| {
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| view.read(cx).sidebar_thumbnail_failures()) >= 1
    });
    // Both tiles were really scheduled (good decoded, broken failed): this
    // proves the corrupt file was attempted once, not silently skipped.
    let attempts = cx.update(|cx| view.read(cx).sidebar_thumbnail_attempts());
    assert!(attempts >= 2, "both tiles should be attempted ({attempts})");

    // Further frames must reuse the remembered failure instead of starting a
    // new decode for the corrupt file every time.
    for _ in 0..6 {
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
    }
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| view.read(cx).sidebar_thumbnail_attempts()),
        attempts,
        "a failed thumbnail must not be retried on every frame"
    );
}

#[gpui::test]
async fn missing_guide_recent_is_not_retried_every_frame(cx: &mut TestAppContext) {
    let dir = temp_dir("guide-missing");
    let photo = dir.join("photo.png");
    write_png(&photo, [255, 0, 0, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, photo.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    // Loading the photo recorded its folder in the guide page's history. Remove
    // the file and return to the guide: its recent strip now points at a
    // missing tile, which must be remembered as a miss instead of restarting a
    // stat batch and repaint on every frame.
    std::fs::remove_file(&photo).unwrap();
    view.update(cx, |main, cx| main.clear_image_for_test(cx));
    for _ in 0..3 {
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let before = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    for _ in 0..6 {
        cx.update(|cx| view.update(cx, |_main, cx| cx.notify()));
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let after = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    assert_eq!(
        after, before,
        "a missing guide recent must not restart a stat batch on every frame: {before:?} -> {after:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn steady_repaints_spawn_no_work_or_release_textures(cx: &mut TestAppContext) {
    let dir = temp_dir("render-guard");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).folder_ready())
    });
    // Pump frames until the sidebar has decoded both visible tiles: the first
    // stat batch and prescale passes are expected to bump the counters. Then
    // take the baseline from a settled viewer.
    wait_until(cx, |cx| {
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| view.read(cx).sidebar_thumbnail_attempts() >= 2)
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    cx.run_until_parked();

    let before = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    assert!(
        before.thumb_batches >= 1,
        "the guard must observe the sidebar's initial stat batch ({before:?})"
    );
    // Repaint without changing anything: this is what animation ticks, hover
    // highlights and slideshow frames do while a window is steady. Refresh the
    // sidebar's validation stamp before each frame so a slow runner cannot
    // cross the 2 s revalidation tick and observe a legitimate stat batch.
    for _ in 0..8 {
        cx.update(|cx| {
            view.update(cx, |main, cx| {
                main.mark_sidebar_validated_for_test();
                cx.notify();
            })
        });
        cx.update_window(handle.into(), |_, window, cx| {
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let after = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    assert_eq!(
        after, before,
        "steady repaints must only rebuild elements: no spawned tasks, stat batches or texture releases"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn manual_navigation_reuses_the_preloaded_neighbour(cx: &mut TestAppContext) {
    use picviewer::app_state::AppState;

    let dir = temp_dir("preload-nav");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
    cx.update(|cx| {
        let state = cx.global_mut::<AppState>();
        state.windows.main_windows.push(view.clone());
        state
            .windows
            .window_entities
            .insert(handle.window_id(), view.entity_id());
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).folder_ready())
    });
    // Wait for the adjacent preload to decode b into the cache.
    wait_until(cx, |cx| {
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&b) >= 1)
    });
    for _ in 0..10 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let before = cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&b));

    cx.simulate_keystrokes(handle.into(), "right");
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref().map(PathBuf::from) == Some(b.clone())
                && view.read(cx).image_ready()
        })
    });
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&b)),
        before,
        "stepping to a preloaded neighbour must reuse the cache instead of decoding it again"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn zoom_percent_editor_owns_viewer_shortcut_keys(cx: &mut TestAppContext) {
    let dir = temp_dir("zoom-edit");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).folder_ready())
    });
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.begin_zoom_edit_for_test(window, cx));
    })
    .unwrap();
    let before_scale = cx.update(|cx| view.read(cx).view_scale_for_test());

    // Up/Down step the zoom instead of rotating the image.
    cx.simulate_keystrokes(handle.into(), "up");
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 0);
    assert!(
        cx.update(|cx| view.read(cx).view_scale_for_test()) > before_scale,
        "Up must step the zoom percentage while the editor is focused"
    );
    // Right moves the caret instead of opening the next file.
    cx.simulate_keystrokes(handle.into(), "right");
    assert_eq!(
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from)),
        Some(a.clone())
    );
    assert!(cx.update(|cx| view.read(cx).zoom_editing_for_test()));

    cx.simulate_keystrokes(handle.into(), "escape");
    assert!(!cx.update(|cx| view.read(cx).zoom_editing_for_test()));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn rotation_during_prescale_is_queued_for_the_new_document(cx: &mut TestAppContext) {
    let dir = temp_dir("prescale-rotate");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(8, 6, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update(|cx| view.update(cx, |main, _| main.enter_preparing_for_test()));
    cx.dispatch_action(handle.into(), picviewer::actions::RotateRight);
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| view.read(cx).rotation_for_test()),
        0,
        "a transform must not be installed on the old document during prescale"
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_transforms_for_test()),
        1,
        "the transform should wait for the incoming document"
    );

    view.update(cx, |main, cx| main.finish_preparing_for_test(cx));
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).rotation_for_test() == 90)
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).image_size_for_test()),
        (6, 8),
        "the queued rotate must apply to the committed document"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn auto_reload_during_a_load_is_replayed_after_commit(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-queued");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(8, 6, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update(|cx| view.update(cx, |main, _| main.enter_preparing_for_test()));
    view.update(cx, |main, cx| {
        main.deliver_auto_reload_for_test(path.clone(), cx)
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        Some(path.clone()),
        "a reload event arriving during a load must be queued"
    );

    view.update(cx, |main, cx| {
        main.finish_preparing_for_test(cx);
        main.drain_pending_auto_reload_for_test(cx);
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        None,
        "the queued reload should be consumed once the load is idle"
    );
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn keyboard_navigation_moves_to_the_next_image(cx: &mut TestAppContext) {
    let dir = temp_dir("next");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);

    // Keep the global preferences away from the real user config.
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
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

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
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
    if let Err(error) = directory.set_times(std::fs::FileTimes::new().set_modified(scanned_at)) {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            // Sandboxes that block utimensat cannot exercise the unchanged
            // directory mtime path; normal desktops and CI run it.
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        panic!("could not restore directory mtime: {error}");
    }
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

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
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
async fn context_menu_keyboard_navigation(cx: &mut TestAppContext) {
    let dir = temp_dir("menu-keys");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));

    // Root rows: 0 Open..., 1 Open URL..., 2 Open Recent (submenu), ...
    view.update(cx, |main, cx| {
        main.open_context_menu_at(gpui_kit::point(px(120.), px(120.)), cx);
    });
    cx.simulate_keystrokes(handle.into(), "down");
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_highlight()),
        Some(0)
    );
    cx.simulate_keystrokes(handle.into(), "down");
    cx.simulate_keystrokes(handle.into(), "down");
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_highlight()),
        Some(2)
    );

    // Right opens the submenu; the loaded image is the first recent entry, so
    // the highlight lands on row 0 (separators/disabled rows are skipped).
    cx.simulate_keystrokes(handle.into(), "right");
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_open_submenu()),
        Some(2)
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_highlight()),
        Some(0)
    );

    // Left closes just the submenu and restores the parent row highlight.
    cx.simulate_keystrokes(handle.into(), "left");
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_open_submenu()),
        None
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).context_menu_highlight()),
        Some(2)
    );

    // Arrows belong to the menu: no file navigation underneath it.
    assert_eq!(
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from)),
        Some(a.clone())
    );

    cx.simulate_keystrokes(handle.into(), "escape");
    assert!(!cx.update(|cx| view.read(cx).context_menu_is_open()));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_window_arrow_keys_move_the_selection(cx: &mut TestAppContext) {
    let dir = temp_dir("crop-keys");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    // The crop window is created by a task since gpui-kit 0.13.
    cx.run_until_parked();

    let (crop_handle, crop_view) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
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
    });

    // Let the deferred show/zoom run, then render once so the root owns focus
    // and installs the arrow interceptor.
    cx.run_until_parked();
    cx.update_window(crop_handle, |_, window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    })
    .unwrap();
    assert!(
        cx.update(|cx| cx.global::<picviewer::app_state::AppState>().ui.crop_active),
        "viewer commands should be disabled while the crop window is active"
    );
    assert_eq!(
        app_menu_disabled(cx, "RotateRight"),
        Some(true),
        "rotate should be disabled while cropping"
    );
    assert_eq!(
        app_menu_disabled(cx, "SaveImageAs"),
        Some(true),
        "Save Image As is disabled while framing"
    );

    let before = cx
        .update(|cx| crop_view.read(cx).selection_for_test())
        .expect("the default selection should be valid");
    // The viewer's arrow bindings must not fire; the crop moves one source px.
    cx.simulate_keystrokes(crop_handle, "left");
    let after = cx
        .update(|cx| crop_view.read(cx).selection_for_test())
        .expect("the selection should stay valid");
    assert_eq!(after, (before.0 - 1, before.1, before.2, before.3));

    // Escape in the review stage goes back to the selection, then hides.
    cx.update(|cx| crop_view.update(cx, |this, cx| this.preview_review(cx)));
    assert_eq!(
        app_menu_disabled(cx, "SaveImageAs"),
        Some(false),
        "Save Image As becomes available in the review stage"
    );
    assert!(
        cx.update(|cx| crop_view.read(cx).review_for_test()),
        "the crop should be in the review stage"
    );
    cx.simulate_keystrokes(crop_handle, "escape");
    assert!(
        !cx.update(|cx| crop_view.read(cx).review_for_test()),
        "escape should return to the selection"
    );
    cx.simulate_keystrokes(crop_handle, "escape");
    assert!(
        !cx.update(|cx| cx.global::<picviewer::app_state::AppState>().ui.crop_active),
        "closing the crop window should restore the viewer commands"
    );
    assert_eq!(
        app_menu_disabled(cx, "RotateRight"),
        Some(false),
        "closing the crop window should re-enable rotate"
    );

    // Reopen, jump to the review stage, and save through the same action the
    // menu and key bindings dispatch.
    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    cx.update(|cx| picviewer::windows::remember_dialog_directory(cx, &out_dir));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    // Closing the dialog destroys the window on Windows/Linux (macOS only
    // hides it), so reopening yields a fresh handle. Read it back from the
    // registry instead of reusing the stale one.
    let (crop_handle, crop_view) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
        (
            state
                .ui
                .dialogs
                .crop
                .window
                .expect("the crop window should be reopened"),
            state
                .ui
                .dialogs
                .crop
                .view
                .clone()
                .expect("the crop view should be cached"),
        )
    });
    cx.update_window(crop_handle, |_, window, cx| {
        crop_view.update(cx, |this, cx| this.preview_review(cx));
        let _ = window.draw(cx);
    })
    .unwrap();

    cx.dispatch_action(crop_handle, picviewer::actions::SaveImageAs);
    let (export_handle, export_view) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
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
    assert!(
        cx.update(|cx| export_view.read(cx).has_pending_completion()),
        "the crop window should be waiting for a successful save"
    );

    cx.update_window(export_handle, |_, window, cx| {
        let _ = window.draw(cx);
        export_view.update(cx, |dialog, cx| dialog.export_for_test(window, cx));
    })
    .unwrap();

    let saved = out_dir.join("photo-cropped.png");
    wait_until(cx, |_| saved.exists());
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_path_ref() == Some(saved.as_path()))
    });

    let _ = std::fs::remove_dir_all(dir);
}

/// The main window's own `SaveImageAs` listener runs inside
/// `MainWindow::update`. Opening the dialog marks it as a keyboard blocker,
/// which republishes the menu for the active main window — reading that same
/// entity again while the listener still holds it. GPUI aborts on the second
/// lease, so this path never reached the dialog before the menu publish stopped
/// touching the main window.
#[gpui::test]
async fn save_image_as_from_the_main_window_opens_the_export_dialog(cx: &mut TestAppContext) {
    let dir = temp_dir("save-as-action");
    let path = dir.join("shot.png");
    write_png(&path, [180, 60, 60, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::SaveImageAs);
    cx.run_until_parked();

    let (window, cached) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
        (
            state.ui.dialogs.export.window,
            state.ui.dialogs.export.view.clone(),
        )
    });
    assert!(
        window.is_some(),
        "Save Image As should open the export dialog"
    );
    assert!(
        cached.is_some(),
        "the export view should be cached for reuse"
    );
    assert_eq!(
        app_menu_disabled(cx, "SaveImageAs"),
        Some(true),
        "the dialog should block viewer commands while it owns the keyboard"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn title_path_menu_offers_finder_and_copy_path(cx: &mut TestAppContext) {
    let dir = temp_dir("title-path-menu");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    view.update(cx, |main, cx| {
        main.open_title_path_menu(gpui_kit::point(px(12.), px(12.)), cx);
    });
    assert!(cx.update(|cx| view.read(cx).context_menu_is_open()));

    let entries = cx.update(|cx| {
        let mut flat = Vec::new();
        flatten_menu(&view.read(cx).preview_title_path_menu_entries(), &mut flat);
        flat
    });
    assert_eq!(entries.len(), 2, "path menu only carries path actions");
    assert_eq!(menu_state(&entries, "Copy Path"), Some(true));
    assert!(
        entries[0].1,
        "file actions are enabled while an image is open"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn crop_window_undo_and_redo_step_through_the_selection(cx: &mut TestAppContext) {
    let dir = temp_dir("crop-undo");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    // The crop window is created by a task since gpui-kit 0.13.
    cx.run_until_parked();

    let (crop_handle, crop_view) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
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
    });
    cx.run_until_parked();
    cx.update_window(crop_handle, |_, window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    })
    .unwrap();

    let selection = |cx: &mut TestAppContext| {
        cx.update(|cx| crop_view.read(cx).selection_for_test())
            .expect("the selection should stay valid")
    };

    let initial = selection(cx);
    cx.simulate_keystrokes(crop_handle, "right");
    let one_step = selection(cx);
    assert_eq!(
        one_step.0,
        initial.0 + 1,
        "the nudge moves one source pixel"
    );
    // A pause ends the nudge run, so this press records its own step.
    std::thread::sleep(std::time::Duration::from_millis(600));
    cx.simulate_keystrokes(crop_handle, "right");
    let two_steps = selection(cx);
    assert_eq!(two_steps.0, initial.0 + 2);

    // Two recorded steps: two undos walk back to the start.
    cx.simulate_keystrokes(crop_handle, "cmd-z");
    assert_eq!(selection(cx), one_step);
    cx.simulate_keystrokes(crop_handle, "cmd-z");
    assert_eq!(selection(cx), initial);

    // Redo replays them in order.
    cx.simulate_keystrokes(crop_handle, "cmd-shift-z");
    assert_eq!(selection(cx), one_step);

    let _ = std::fs::remove_dir_all(dir);
}

/// Undo closes the nudge run in progress. Without that, a nudge straight after
/// ⌘Z records nothing (it looks like a held key), the redo branch survives, and
/// ⇧⌘Z then restores a state that does not follow what is on screen.
#[gpui::test]
async fn a_nudge_after_undo_starts_a_new_step_and_drops_redo(cx: &mut TestAppContext) {
    let dir = temp_dir("crop-undo-nudge");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(800, 600, Rgba([30u8, 60, 90, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.crop_for_test(window, cx));
    })
    .unwrap();
    // The crop window is created by a task since gpui-kit 0.13.
    cx.run_until_parked();

    let (crop_handle, crop_view) = cx.update(|cx| {
        let state = cx.global::<picviewer::app_state::AppState>();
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
    });
    cx.run_until_parked();
    cx.update_window(crop_handle, |_, window, cx| {
        window.activate_window();
        let _ = window.draw(cx);
    })
    .unwrap();

    let selection = |cx: &mut TestAppContext| {
        cx.update(|cx| crop_view.read(cx).selection_for_test())
            .expect("the selection should stay valid")
    };

    let initial = selection(cx);
    cx.simulate_keystrokes(crop_handle, "right");
    let nudged_right = selection(cx);
    assert_eq!(nudged_right.0, initial.0 + 1);

    cx.simulate_keystrokes(crop_handle, "cmd-z");
    assert_eq!(selection(cx), initial, "undo returns to the start");

    // No pause: this press must still open a new step, and it must invalidate
    // the redo branch the undo left behind.
    cx.simulate_keystrokes(crop_handle, "down");
    let nudged_down = selection(cx);
    assert_eq!(
        nudged_down.1,
        initial.1 + 1,
        "the nudge after undo moves the selection"
    );
    assert_ne!(
        nudged_down, nudged_right,
        "the two states must differ, or the redo assertion below proves nothing"
    );

    cx.simulate_keystrokes(crop_handle, "cmd-shift-z");
    assert_eq!(
        selection(cx),
        nudged_down,
        "a nudge after undo must drop the redo branch"
    );

    // And that nudge is undoable on its own.
    cx.simulate_keystrokes(crop_handle, "cmd-z");
    assert_eq!(
        selection(cx),
        initial,
        "the nudge after undo is its own history step"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// The native menu bar and the right-click menu are maintained separately.
/// A command offered by both must present the same label, enablement and
/// check state; otherwise the two surfaces disagree about what can be done.
#[gpui::test]
async fn native_and_context_menus_agree_on_shared_commands(cx: &mut TestAppContext) {
    let dir = temp_dir("menu-drift");
    let first = dir.join("a.png");
    write_png(&first, [30, 60, 90, 255]);
    write_png(&dir.join("b.png"), [90, 60, 30, 255]);

    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, first).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));

    let native = cx.update(|cx| {
        let mut out = std::collections::HashMap::new();
        for menu in picviewer::app_menu::build(cx) {
            remember_native_commands(&menu.items, &mut out);
        }
        out
    });
    let context = cx.update(|cx| {
        view.update(cx, |main, cx| {
            let mut out = std::collections::HashMap::new();
            remember_context_commands(&main.preview_context_menu_entries(cx), &mut out);
            out
        })
    });

    // AppKit does not reliably grey items out through GPUI, so on macOS the
    // native Tools entries stay clickable and their actions show an
    // "unavailable" toast instead (`app_menu::build`). Enablement is the only
    // thing exempt for them; labels and check state still have to agree.
    const MACOS_UNGATED_TOOLS: &[&str] = &[
        "SaveFrameAs",
        "Pause",
        "NextFrame",
        "DecreaseSpeed",
        "ResetSpeed",
        "IncreaseSpeed",
    ];

    let mut drift = Vec::new();
    for (action, native_command) in &native {
        let Some(context_command) = context.get(action) else {
            continue;
        };
        let mut native_command = native_command.clone();
        if cfg!(target_os = "macos") && MACOS_UNGATED_TOOLS.contains(&action.as_str()) {
            native_command.enabled = context_command.enabled;
        }
        if native_command != *context_command {
            drift.push(format!(
                "{action}: native = {native_command:?}, context = {context_command:?}"
            ));
        }
    }
    assert!(drift.is_empty(), "menu drift:\n{}", drift.join("\n"));

    // Commands both surfaces must offer. Native-only entries (Reload,
    // Copy/Paste, window management, the macOS app menu) are out of scope.
    const SHARED: &[&str] = &[
        "Open",
        "OpenUrl",
        "SaveImageAs",
        "ShowFileInfo",
        "OpenContainingFolder",
        "Rename",
        "MoveToTrash",
        "ZoomIn",
        "ZoomOut",
        "ResetZoom",
        "OriginalSize",
        "Crop",
        "RotateRight",
        "RotateLeft",
        "Mirror",
        "Flip",
        "ToggleAlwaysOnTop",
        "ToggleSyncView",
        "ToggleSidebar",
        "ToggleQuickBar",
        "NextFile",
        "PreviousFile",
        "SaveFrameAs",
        "Pause",
        "NextFrame",
        "DecreaseSpeed",
        "ResetSpeed",
        "IncreaseSpeed",
        "ToggleSlideshow",
        "Settings",
        "About",
        "Welcome",
        "OpenLogFolder",
    ];
    for action in SHARED {
        assert!(
            native.contains_key(*action),
            "the native menu is missing {action}"
        );
        assert!(
            context.contains_key(*action),
            "the context menu is missing {action}"
        );
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn mirrored_proxy_upgrade_keeps_the_mirror(cx: &mut TestAppContext) {
    let dir = temp_dir("proxy-mirror");
    let path = dir.join("split.jpg");
    image::RgbImage::from_fn(6000, 4200, |x, _| {
        if x < 3000 {
            image::Rgb([230, 20, 20])
        } else {
            image::Rgb([20, 20, 230])
        }
    })
    .save(&path)
    .unwrap();

    let _serial = init_app(cx, &dir);
    let _budget = ProxyBudgetOverride::set(4_000_000);
    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).folder_ready()));
    assert!(cx.update(|cx| view.read(cx).is_proxy()));

    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test().1)
    });
    let mirrored = cx
        .update(|cx| view.read(cx).first_pixel_for_test())
        .expect("the proxy should have a displayable frame");
    assert!(
        mirrored[2] > mirrored[0] + 80,
        "the mirrored proxy should start on the blue half, got {mirrored:?}"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |main, cx| main.zoom_for_test(1.0, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| !cx.update(|cx| view.read(cx).is_proxy()));
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, true)
    );
    let upgraded = cx
        .update(|cx| view.read(cx).first_pixel_for_test())
        .expect("the upgraded document should have a frame");
    assert!(
        upgraded[2] > upgraded[0] + 80,
        "the full-resolution upgrade must replay the mirror, got {upgraded:?}"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn same_file_reload_keeps_a_transform_applied_while_decoding(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-orientation");
    let path = dir.join("photo.png");
    write_pattern_png(&path);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, path.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::RotateRight);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test() == (90, false))
    });

    let rotation = cx
        .update(|cx| view.update(cx, |main, cx| main.begin_same_file_reload_for_test(cx)))
        .expect("the current file should start a reload");
    assert_eq!(rotation, 90);

    // A mirror arrives while the reload is still decoding.
    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test() == (270, true))
    });
    let expected_pixel = cx.update(|cx| view.read(cx).first_pixel_for_test());

    let decoded = picviewer::image_document::ImageDocument::load(&path)
        .unwrap()
        .rotated(rotation)
        .unwrap();
    view.update(cx, |main, cx| {
        main.finish_load_for_test(decoded, rotation, cx)
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_ready() && view.read(cx).orientation_for_test() == (270, true)
        })
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).first_pixel_for_test()),
        expected_pixel,
        "the reload must keep the mirror applied while it was decoding"
    );
    assert_eq!(cx.update(|cx| view.read(cx).rotation_for_test()), 90);

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn flip_and_mirror_reload_is_not_cached_under_the_rotation_key(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-cache-orientation");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_pattern_png(&a);
    write_png(&b, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).folder_ready())
    });
    let raw_pixel = cx
        .update(|cx| view.read(cx).first_pixel_for_test())
        .expect("the image should have a pixel");

    // Flip + Mirror leaves a plain 180° orientation while session.rotation
    // stays 0; reloading must not cache that document under rotation 0.
    cx.dispatch_action(handle.into(), picviewer::actions::Flip);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test() == (180, true))
    });
    cx.dispatch_action(handle.into(), picviewer::actions::Mirror);
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).orientation_for_test() == (180, false))
    });

    let rotation = cx
        .update(|cx| view.update(cx, |main, cx| main.begin_same_file_reload_for_test(cx)))
        .expect("the current file should start a reload");
    let decoded = picviewer::image_document::ImageDocument::load(&a)
        .unwrap()
        .rotated(rotation)
        .unwrap();
    view.update(cx, |main, cx| {
        main.finish_load_for_test(decoded, rotation, cx)
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_ready() && view.read(cx).orientation_for_test() == (180, false)
        })
    });

    cx.dispatch_action(handle.into(), picviewer::actions::NextFile);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref().map(PathBuf::from) == Some(b.clone())
                && view.read(cx).image_ready()
        })
    });
    cx.dispatch_action(handle.into(), picviewer::actions::PreviousFile);
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_path_ref().map(PathBuf::from) == Some(a.clone())
                && view.read(cx).image_ready()
        })
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).orientation_for_test()),
        (0, false),
        "returning to the file resets the per-image mirror"
    );
    assert_eq!(
        cx.update(|cx| view.read(cx).first_pixel_for_test()),
        Some(raw_pixel),
        "returning to the file must not reuse a wrongly rotated cached copy"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn auto_reload_queued_during_a_load_runs_after_commit(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-auto-commit");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(8, 6, Rgba([220u8, 40, 40, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, path.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let rotation = cx
        .update(|cx| view.update(cx, |main, cx| main.begin_same_file_reload_for_test(cx)))
        .expect("the current file should start a reload");
    let old_decoded = picviewer::image_document::ImageDocument::load(&path)
        .unwrap()
        .rotated(rotation)
        .unwrap();
    view.update(cx, |main, cx| {
        main.deliver_auto_reload_for_test(path.clone(), cx)
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        Some(path.clone()),
        "a reload event arriving during the load must be queued"
    );

    ImageBuffer::from_pixel(10, 7, Rgba([240u8, 220, 20, 255]))
        .save(&path)
        .unwrap();
    view.update(cx, |main, cx| {
        main.finish_load_for_test(old_decoded, rotation, cx)
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).image_ready() && view.read(cx).image_size_for_test() == (10, 7)
        })
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        None,
        "the queued reload should be consumed by the commit"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn failed_same_file_load_replays_the_queued_auto_reload(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-fail-queued");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(8, 6, Rgba([220u8, 40, 40, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, path.clone()).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.update(|cx| {
        view.update(cx, |main, cx| {
            main.begin_same_file_reload_for_test(cx);
        })
    });
    view.update(cx, |main, cx| {
        main.deliver_auto_reload_for_test(path.clone(), cx)
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        Some(path.clone())
    );

    ImageBuffer::from_pixel(10, 7, Rgba([30u8, 200, 120, 255]))
        .save(&path)
        .unwrap();
    view.update(cx, |main, cx| main.fail_pending_load_for_test(cx));
    wait_until(cx, |cx| {
        cx.update(|cx| {
            !view.read(cx).image_failed_for_test()
                && view.read(cx).image_ready()
                && view.read(cx).image_size_for_test() == (10, 7)
        })
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).pending_auto_reload_for_test()),
        None
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn failed_new_file_load_adopts_the_path_for_later_auto_reload(cx: &mut TestAppContext) {
    let dir = temp_dir("reload-fail-new");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [220, 40, 40, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    view.update(cx, |main, cx| {
        main.begin_open_for_test(b.clone(), cx);
        main.fail_pending_load_for_test(cx);
    });
    assert!(cx.update(|cx| view.read(cx).image_failed_for_test()));
    assert_eq!(
        cx.update(|cx| view.read(cx).image_path_ref().map(PathBuf::from)),
        Some(b.clone()),
        "a failed load must leave the window pointing at the failed file"
    );

    ImageBuffer::from_pixel(10, 7, Rgba([20u8, 200, 230, 255]))
        .save(&b)
        .unwrap();
    view.update(cx, |main, cx| {
        main.deliver_auto_reload_for_test(b.clone(), cx)
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            !view.read(cx).image_failed_for_test()
                && view.read(cx).image_ready()
                && view.read(cx).image_size_for_test() == (10, 7)
        })
    });

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn network_guidance_is_chosen_from_the_flag_sampled_at_open(cx: &mut TestAppContext) {
    fn summary(cx: &mut TestAppContext, view: &Entity<MainWindow>) -> Option<String> {
        cx.update(|cx| {
            view.read(cx)
                .error_summary_for_test()
                .map(|text| text.to_string())
        })
    }

    let dir = temp_dir("network-hint");
    let path = dir.join("photo.png");
    write_png(&path, [255, 0, 0, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let generic = picviewer::i18n::t("The file may have been moved or deleted.").to_string();
    let network = picviewer::i18n::t(
        "This file is on a network folder. Check that the network share is reachable, then try again.",
    )
    .to_string();
    let missing = dir.join("gone.png");

    // A local file: opening it clears the flag, and the failing read keeps the
    // generic "moved or deleted" summary.
    view.update(cx, |main, cx| {
        main.begin_open_for_test(missing.clone(), cx);
        main.fail_pending_load_with_kind_for_test(
            picviewer::errors::ImageErrorKind::Io,
            "no such file",
            cx,
        );
    });
    assert_eq!(summary(cx, &view), Some(generic.clone()));

    // A load that started on a share records the flag when it starts (sampled
    // on a worker thread, never on the UI thread). The error page reads it
    // instead of probing the path again, so the share being gone by the time
    // the error renders still gets share guidance.
    view.update(cx, |main, cx| {
        main.begin_open_for_test(missing, cx);
        main.set_load_on_network_for_test(true);
        main.fail_pending_load_with_kind_for_test(
            picviewer::errors::ImageErrorKind::Io,
            "network path not found",
            cx,
        );
    });
    assert_eq!(summary(cx, &view), Some(network.clone()));

    // Decode failures on a share keep their own summary.
    view.update(cx, |main, cx| {
        main.begin_open_for_test(dir.join("corrupt.png"), cx);
        main.set_load_on_network_for_test(true);
        main.fail_pending_load_with_kind_for_test(
            picviewer::errors::ImageErrorKind::Decode,
            "bad data",
            cx,
        );
    });
    assert_eq!(
        summary(cx, &view),
        Some(picviewer::i18n::t("The image data could not be decoded.").to_string())
    );

    // A probe that lands after the error page is already up fills the flag in
    // and repaints, switching the summary to the share guidance.
    let late = dir.join("late.png");
    view.update(cx, |main, cx| {
        main.begin_open_for_test(late.clone(), cx);
        main.fail_pending_load_with_kind_for_test(
            picviewer::errors::ImageErrorKind::Io,
            "network path not found",
            cx,
        );
    });
    assert_eq!(summary(cx, &view), Some(generic.clone()));
    let token = cx.update(|cx| view.read(cx).load_token_for_test());
    view.update(cx, |main, cx| {
        main.deliver_network_probe_for_test(token, late.clone(), true, cx)
    });
    assert_eq!(summary(cx, &view), Some(network.clone()));

    // A newer load owns the session: the old probe result must be ignored,
    // while the newer token's probe still applies.
    let gone_again = dir.join("gone-again.png");
    view.update(cx, |main, cx| {
        main.begin_open_for_test(gone_again.clone(), cx);
        main.fail_pending_load_with_kind_for_test(
            picviewer::errors::ImageErrorKind::Io,
            "no such file",
            cx,
        );
    });
    assert_eq!(summary(cx, &view), Some(generic.clone()));
    let newer = cx.update(|cx| view.read(cx).load_token_for_test());
    assert_ne!(newer, token);
    view.update(cx, |main, cx| {
        main.deliver_network_probe_for_test(token, late.clone(), true, cx)
    });
    assert_eq!(
        summary(cx, &view),
        Some(generic.clone()),
        "a stale probe must not change the newer load's error page"
    );
    // Same token, but the session no longer owns the probed path: ignored too.
    view.update(cx, |main, cx| {
        main.deliver_network_probe_for_test(newer, late, true, cx)
    });
    assert_eq!(
        summary(cx, &view),
        Some(generic),
        "a probe for another path must not touch the current error page"
    );
    view.update(cx, |main, cx| {
        main.deliver_network_probe_for_test(newer, gone_again, true, cx)
    });
    assert_eq!(summary(cx, &view), Some(network));

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn folder_rescan_requested_during_a_scan_is_replayed(cx: &mut TestAppContext) {
    let dir = temp_dir("folder-rescan");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, a).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| view.read(cx).image_ready() && view.read(cx).folder_ready())
    });
    let before = cx.update(|cx| view.read(cx).folder_scan_generation_for_test());
    let probe = dir.join(".picviewer-auto-reload-probe");

    view.update(cx, |main, cx| {
        main.request_folder_scan_for_test(&probe, true, cx);
        main.request_folder_scan_for_test(&probe, true, cx);
    });
    assert!(
        cx.update(|cx| view.read(cx).pending_folder_rescan_for_test()),
        "a rescan requested while a scan runs must be queued"
    );

    wait_until(cx, |cx| {
        cx.update(|cx| {
            view.read(cx).folder_ready() && !view.read(cx).pending_folder_rescan_for_test()
        })
    });
    let after = cx.update(|cx| view.read(cx).folder_scan_generation_for_test());
    assert!(
        after >= before + 4,
        "the queued rescan should run as a second scan (before={before}, after={after})"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn a_zoom_resample_spawns_a_background_task(cx: &mut TestAppContext) {
    let dir = temp_dir("resample-counter");
    let path = dir.join("photo.png");
    ImageBuffer::from_pixel(1600, 1200, Rgba([50u8, 100, 150, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    let before = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    let scale = cx
        .update_window(handle.into(), |_, window, _| window.scale_factor())
        .unwrap();
    // 1600x1200 at 25% is well below the source and is not the fitted
    // texture, so the resample path must spawn a background task.
    cx.update(|cx| {
        view.update(cx, |main, cx| {
            main.request_resample_for_test(0.25, scale, cx)
        })
    });
    let after = cx.update(|cx| view.read(cx).render_side_effects_for_test());
    assert!(
        after.resample_tasks > before.resample_tasks,
        "a zoom needing a new display texture must bump resample_tasks ({before:?} -> {after:?})"
    );
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn cancelled_resample_ignores_a_late_completion(cx: &mut TestAppContext) {
    let dir = temp_dir("resample-cancel");
    let path = dir.join("big.png");
    ImageBuffer::from_pixel(1600, 1200, Rgba([50u8, 100, 150, 255]))
        .save(&path)
        .unwrap();

    let _serial = init_app(cx, &dir);
    let (handle, view) = open_window(cx, path).await;
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    let stale_generation = cx.update(|cx| view.read(cx).resample_generation_for_test());

    // At 1:1 the image needs no scaling; the early-return path cancels any
    // in-flight resample and clears the cached display texture.
    cx.update(|cx| view.update(cx, |main, cx| main.request_resample_for_test(1.0, 1.0, cx)));
    let current_generation = cx.update(|cx| view.read(cx).resample_generation_for_test());
    assert!(
        current_generation > stale_generation,
        "the early-return path must invalidate the in-flight generation"
    );
    assert!(cx.update(|cx| view.read(cx).display_texture_size().is_none()));

    let stale_installed = cx.update(|cx| {
        view.update(cx, |main, cx| {
            main.deliver_still_resample_for_test(stale_generation, 100, 100, cx)
        })
    });
    assert!(
        !stale_installed,
        "a completion from the cancelled generation must be ignored"
    );
    assert!(
        cx.update(|cx| view.read(cx).display_texture_size().is_none()),
        "the stale texture must not be installed"
    );

    let current_installed = cx.update(|cx| {
        view.update(cx, |main, cx| {
            main.deliver_still_resample_for_test(current_generation, 100, 100, cx)
        })
    });
    assert!(current_installed);
    assert_eq!(
        cx.update(|cx| view.read(cx).display_texture_size()),
        Some((100, 100))
    );

    let _ = std::fs::remove_dir_all(dir);
}

fn paint_window(cx: &mut TestAppContext, handle: WindowHandle<Root>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let _ = window.draw(cx);
    })
    .unwrap();
}

async fn open_window_sized(
    cx: &mut TestAppContext,
    path: PathBuf,
    width: f32,
    height: f32,
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(width), px(height)),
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

#[gpui::test]
async fn shortcut_sheet_scrolls_from_the_keyboard(cx: &mut TestAppContext) {
    let dir = temp_dir("shortcut-sheet-scroll");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);

    let _serial = init_app(cx, &dir);
    // A short window makes the reference sheet overflow its max height.
    let (handle, view) = open_window_sized(cx, a.clone(), 700., 300.).await;
    paint_window(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.simulate_keystrokes(handle.into(), "?");
    paint_window(cx, handle);
    assert!(cx.update(|cx| view.read(cx).shortcut_sheet_open_for_test()));

    let (offset, max) = cx.update(|cx| view.read(cx).shortcut_sheet_scroll_for_test());
    assert!(
        max > 1.0,
        "the sheet must overflow in a short window (offset={offset}, max={max})"
    );

    cx.simulate_keystrokes(handle.into(), "pagedown");
    paint_window(cx, handle);
    let (after_page, _) = cx.update(|cx| view.read(cx).shortcut_sheet_scroll_for_test());
    assert!(
        after_page < offset - 1.0,
        "PageDown must scroll the sheet down (before={offset}, after={after_page})"
    );

    cx.simulate_keystrokes(handle.into(), "down");
    paint_window(cx, handle);
    let (after_down, _) = cx.update(|cx| view.read(cx).shortcut_sheet_scroll_for_test());
    assert!(
        after_down < after_page - 1.0,
        "Down must scroll further (page={after_page}, down={after_down})"
    );

    cx.simulate_keystrokes(handle.into(), "end");
    paint_window(cx, handle);
    let (at_end, _) = cx.update(|cx| view.read(cx).shortcut_sheet_scroll_for_test());
    assert!(
        (at_end + max).abs() < 1.0,
        "End must scroll to the bottom (offset={at_end}, max={max})"
    );

    cx.simulate_keystrokes(handle.into(), "home");
    paint_window(cx, handle);
    let (at_home, _) = cx.update(|cx| view.read(cx).shortcut_sheet_scroll_for_test());
    assert!(
        at_home.abs() < 1.0,
        "Home must scroll back to the top (offset={at_home})"
    );

    // Esc still closes the sheet after keyboard scrolling.
    cx.simulate_keystrokes(handle.into(), "escape");
    paint_window(cx, handle);
    assert!(!cx.update(|cx| view.read(cx).shortcut_sheet_open_for_test()));

    let _ = std::fs::remove_dir_all(dir);
}
