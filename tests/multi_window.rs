//! Multi-window behavior: shared decode jobs/caches and dialog rebuilds.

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
use picviewer::{app_state::AppState, main_window::MainWindow};

fn write_png(path: &PathBuf, color: [u8; 4]) {
    write_png_sized(path, 8, 6, color);
}

fn write_png_sized(path: &PathBuf, width: u32, height: u32, color: [u8; 4]) {
    ImageBuffer::from_pixel(width, height, Rgba(color))
        .save(path)
        .unwrap();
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

/// The real `open_main_window` registers the entity; tests creating windows
/// directly must do the same for cache-owner fallback to find a live window.
fn register(cx: &mut TestAppContext, handle: WindowHandle<Root>, view: &Entity<MainWindow>) {
    cx.update(|cx| {
        let state = cx.global_mut::<AppState>();
        state.windows.main_windows.push(view.clone());
        state
            .windows
            .window_entities
            .insert(handle.window_id(), view.entity_id());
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

/// Two requests in one tick must share one main window: creation is a task, so
/// the registry is still empty when the second caller looks at it.
#[gpui::test]
async fn repeated_main_window_requests_in_one_tick_open_one_window(cx: &mut TestAppContext) {
    let dir = temp_dir("open-twice");
    let _serial = init_app(cx, &dir);

    cx.update(|cx| {
        picviewer::windows::open_main_window(cx, None);
        picviewer::windows::open_main_window(cx, None);
    });
    cx.run_until_parked();

    let windows = cx.update(|cx| cx.global::<AppState>().windows.main_windows.len());
    assert_eq!(windows, 1, "the pending main window must be reused");
    let _ = std::fs::remove_dir_all(dir);
}

/// Distinct files requested in the same tick (multi-select Open, drag-drop, CLI
/// arguments) must each get their own window instead of being dropped by the
/// in-progress guard.
#[gpui::test]
async fn several_file_requests_in_one_tick_open_one_window_each(cx: &mut TestAppContext) {
    let dir = temp_dir("open-many");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let c = dir.join("c.png");
    write_png(&a, [255, 0, 0, 255]);
    write_png(&b, [0, 255, 0, 255]);
    write_png(&c, [0, 0, 255, 255]);
    let _serial = init_app(cx, &dir);

    cx.update(|cx| {
        picviewer::windows::open_main_window(cx, Some(a.clone()));
        picviewer::windows::open_main_window(cx, Some(b.clone()));
        picviewer::windows::open_main_window(cx, Some(c.clone()));
    });
    wait_until(cx, |cx| {
        cx.update(|cx| {
            let windows = cx.global::<AppState>().windows.main_windows.clone();
            windows.len() == 3
                && windows
                    .iter()
                    .all(|view| view.read_with(cx, |main, _| main.image_path_ref().is_some()))
        })
    });

    let mut opened: Vec<PathBuf> = cx.update(|cx| {
        cx.global::<AppState>()
            .windows
            .main_windows
            .iter()
            .filter_map(|view| {
                view.read_with(cx, |main, _| main.image_path_ref().map(PathBuf::from))
            })
            .collect()
    });
    opened.sort();
    let mut expected = vec![a, b, c];
    expected.sort();
    assert_eq!(opened, expected, "every requested file must open a window");

    // The close-path classification must see them as main windows.
    let handles = cx.update(|cx| cx.windows());
    assert_eq!(handles.len(), 3);
    for handle in handles {
        assert!(cx.update(|cx| picviewer::windows::is_main_window(handle, cx)));
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn shared_decode_and_cached_neighbours_survive_multiple_windows(cx: &mut TestAppContext) {
    let dir = temp_dir("shared");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png(&a, [200, 20, 20, 255]);
    write_png(&b, [20, 20, 200, 255]);

    let _serial = init_app(cx, &dir);

    // Two windows ask for the same file before either has finished decoding.
    let (first_handle, first) = open_window(cx, a.clone()).await;
    register(cx, first_handle, &first);
    let (second_handle, second) = open_window(cx, a.clone()).await;
    register(cx, second_handle, &second);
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
    let (fourth_handle, fourth) = open_window(cx, a.clone()).await;
    register(cx, fourth_handle, &fourth);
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
    let (fifth_handle, fifth) = open_window(cx, a.clone()).await;
    register(cx, fifth_handle, &fifth);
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

    let (third_handle, third) = open_window(cx, b.clone()).await;
    register(cx, third_handle, &third);
    draw(cx, third_handle);
    wait_until(cx, |cx| cx.update(|cx| third.read(cx).image_ready()));
    assert_eq!(
        cx.update(|cx| cx.global::<AppState>().decode_completions_for_test(&b)),
        1,
        "a fresh window still decodes through the shared job registry"
    );

    // A file changed on disk must replace the pinned cache entry; a later
    // window must see the new pixels without decoding a third time.
    let changed = dir.join("changed.png");
    write_png_sized(&changed, 8, 6, [10, 80, 30, 255]);
    let (changed_handle, changed_view) = open_window(cx, changed.clone()).await;
    register(cx, changed_handle, &changed_view);
    draw(cx, changed_handle);
    wait_until(cx, |cx| cx.update(|cx| changed_view.read(cx).image_ready()));
    assert_eq!(
        cx.update(|cx| cx
            .global::<AppState>()
            .decode_completions_for_test(&changed)),
        1
    );

    write_png_sized(&changed, 10, 4, [80, 10, 30, 255]);
    let (changed_two_handle, changed_two) = open_window(cx, changed.clone()).await;
    register(cx, changed_two_handle, &changed_two);
    draw(cx, changed_two_handle);
    wait_until(cx, |cx| cx.update(|cx| changed_two.read(cx).image_ready()));
    assert_eq!(
        cx.update(|cx| changed_two.read(cx).image_size_for_test()),
        (10, 4)
    );
    assert_eq!(
        cx.update(|cx| cx
            .global::<AppState>()
            .decode_completions_for_test(&changed)),
        2,
        "the changed file should be decoded once"
    );

    let (changed_three_handle, changed_three) = open_window(cx, changed.clone()).await;
    register(cx, changed_three_handle, &changed_three);
    draw(cx, changed_three_handle);
    wait_until(cx, |cx| {
        cx.update(|cx| changed_three.read(cx).image_ready())
    });
    assert_eq!(
        cx.update(|cx| changed_three.read(cx).image_size_for_test()),
        (10, 4)
    );
    assert_eq!(
        cx.update(|cx| cx
            .global::<AppState>()
            .decode_completions_for_test(&changed)),
        2,
        "a later window must reuse the replaced cache entry"
    );

    // Dialogs are rebuilt after the headless platform destroys their window.
    cx.update(picviewer::windows::open_options_window);
    cx.run_until_parked();
    let first_dialog = cx
        .update(|cx| cx.global::<AppState>().ui.dialogs.options.window)
        .expect("Settings opens");
    first_dialog
        .update(cx, |_, window, _| dismiss(window))
        .expect("dismiss Settings");
    cx.update(picviewer::windows::open_options_window);
    cx.run_until_parked();
    let second_dialog = cx
        .update(|cx| cx.global::<AppState>().ui.dialogs.options.window)
        .expect("Settings reopens after dismissal");
    assert!(
        second_dialog.update(cx, |_, _, _| ()).is_ok(),
        "the reopened Settings must not be a dead cached handle"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[gpui::test]
async fn sync_view_mirrors_zoom_across_windows(cx: &mut TestAppContext) {
    let dir = temp_dir("sync-view");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    write_png_sized(&a, 400, 300, [255, 0, 0, 255]);
    write_png_sized(&b, 400, 300, [0, 0, 255, 255]);

    let _serial = init_app(cx, &dir);

    let (handle_a, view_a) = open_window(cx, a).await;
    let (handle_b, view_b) = open_window(cx, b).await;
    register(cx, handle_a, &view_a);
    register(cx, handle_b, &view_b);
    draw(cx, handle_a);
    draw(cx, handle_b);
    wait_until(cx, |cx| {
        cx.update(|cx| view_a.read(cx).image_ready() && view_b.read(cx).image_ready())
    });

    // Sync View is off by default: zooming A leaves B where it was.
    let b_initial = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    cx.update_window(handle_a.into(), |_, window, cx| {
        view_a.update(cx, |main, cx| main.zoom_for_test(1.5, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    draw(cx, handle_a);
    let b_still = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    assert!(
        (b_still - b_initial).abs() < 0.001,
        "B must not follow while sync is off: {b_still} vs {b_initial}"
    );

    // Turning sync on aligns B to A right away.
    cx.dispatch_action(handle_a.into(), picviewer::actions::ToggleSyncView);
    draw(cx, handle_a);
    assert!(cx.update(|cx| cx.global::<AppState>().ui.sync_view));
    let a_after_toggle = cx.update(|cx| view_a.read(cx).view_scale_for_test());
    let b_after_toggle = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    assert!(
        (b_after_toggle - a_after_toggle).abs() < 0.001,
        "enabling sync must align B to A: {b_after_toggle} vs {a_after_toggle}"
    );

    // A later zoom on A mirrors to B.
    cx.update_window(handle_a.into(), |_, window, cx| {
        view_a.update(cx, |main, cx| main.zoom_for_test(2.5, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    draw(cx, handle_a);
    let a_scale = cx.update(|cx| view_a.read(cx).view_scale_for_test());
    let b_scale = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    assert!(
        (b_scale - a_scale).abs() < 0.001,
        "B must follow A's zoom: {b_scale} vs {a_scale}"
    );

    // Turning it off stops the mirroring without moving either window.
    cx.dispatch_action(handle_a.into(), picviewer::actions::ToggleSyncView);
    draw(cx, handle_a);
    assert!(!cx.update(|cx| cx.global::<AppState>().ui.sync_view));
    let b_before_off = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    cx.update_window(handle_a.into(), |_, window, cx| {
        view_a.update(cx, |main, cx| main.zoom_for_test(1.0, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    draw(cx, handle_a);
    let b_after_off = cx.update(|cx| view_b.read(cx).view_scale_for_test());
    assert!(
        (b_after_off - b_before_off).abs() < 0.001,
        "B must stay put once sync is off: {b_after_off} vs {b_before_off}"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// Two windows can hold the same normalised pan only while both can actually
/// scroll that far. The one with less room clamps locally, and that clamp must
/// stay local: broadcasting it back would drag the source window to whatever the
/// partner can show — a partner that fits its whole image has no pan at all, so
/// it would snap the source to the centre on every frame.
///
/// The windows are the same size on purpose; the asymmetry comes from the images
/// (a wide one against a square one), which does not depend on the backend
/// honouring a requested window size.
#[gpui::test]
async fn sync_view_keeps_the_source_framing_when_the_partner_clamps(cx: &mut TestAppContext) {
    let dir = temp_dir("sync-clamp");
    let wide = dir.join("wide.png");
    let square = dir.join("square.png");
    write_png_sized(&wide, 2000, 400, [40, 80, 120, 255]);
    write_png_sized(&square, 400, 400, [120, 80, 40, 255]);

    let _serial = init_app(cx, &dir);

    // Keep the windows at the size the test asks for. The default mode resizes
    // them to fit the image on launch, which would give the wide image a window
    // of its own aspect ratio and leave nothing to pan.
    cx.update(|cx| {
        cx.global_mut::<AppState>()
            .settings_mut()
            .window_resize_mode = 0;
    });

    let (source_handle, source) = open_window(cx, wide).await;
    let (partner_handle, partner) = open_window(cx, square).await;
    register(cx, source_handle, &source);
    register(cx, partner_handle, &partner);
    draw(cx, source_handle);
    draw(cx, partner_handle);
    wait_until(cx, |cx| {
        cx.update(|cx| source.read(cx).image_ready() && partner.read(cx).image_ready())
    });

    cx.dispatch_action(source_handle.into(), picviewer::actions::ToggleSyncView);
    draw(cx, source_handle);
    cx.update_window(source_handle.into(), |_, window, cx| {
        source.update(cx, |main, cx| main.zoom_for_test(1.0, window, cx));
        let _ = window.draw(cx);
    })
    .unwrap();
    draw(cx, source_handle);
    draw(cx, partner_handle);

    let source_scale = cx.update(|cx| source.read(cx).view_scale_for_test());
    let partner_scale = cx.update(|cx| partner.read(cx).view_scale_for_test());
    assert!(
        (partner_scale - source_scale).abs() < 0.001,
        "the partner must mirror the zoom: {partner_scale} vs {source_scale}"
    );
    // Precondition: at this scale the wide image is wider than any window the
    // test opens, so the source really has room to pan and the partner really
    // has none.
    assert!(
        source_scale * 2000.0 > 1000.0,
        "the wide image must overflow the window to be pannable: scale {source_scale}"
    );

    // Pan the wide image past its right edge. Only the horizontal axis is
    // driven: the square image has no room on either axis, which is the point.
    cx.update_window(source_handle.into(), |_, window, cx| {
        source.update(cx, |main, cx| main.pan_for_test(5000., 0., window, cx));
    })
    .unwrap();

    // Several frames in both directions: the partner applies and clamps, and
    // nothing it says may travel back.
    for _ in 0..3 {
        draw(cx, source_handle);
        draw(cx, partner_handle);
        cx.run_until_parked();
    }

    let (after_x, after_y) = cx.update(|cx| source.read(cx).view_pan_for_test());
    assert!(
        after_x > 1.0,
        "the partner's clamp pulled the source framing back: ({after_x}, {after_y})"
    );
    let (partner_x, partner_y) = cx.update(|cx| partner.read(cx).view_pan_for_test());
    assert!(
        partner_x.abs() < 0.5 && partner_y.abs() < 0.5,
        "the square image has nothing to pan: {partner_x}, {partner_y}"
    );

    // Leave the process-wide state the way the other tests expect to find it.
    cx.dispatch_action(source_handle.into(), picviewer::actions::ToggleSyncView);
    cx.update(|cx| {
        cx.global_mut::<AppState>()
            .settings_mut()
            .window_resize_mode = 1;
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// Turning Sync View on with a single window has nothing to mirror, so the
/// window must explain why via a toast instead of silently doing nothing.
#[gpui::test]
async fn sync_view_toasts_when_only_one_window_is_open(cx: &mut TestAppContext) {
    let dir = temp_dir("sync-view-single");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a).await;
    register(cx, handle, &view);
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::ToggleSyncView);
    draw(cx, handle);

    assert!(cx.update(|cx| cx.global::<AppState>().ui.sync_view));
    assert_eq!(
        cx.update(|cx| view.read(cx).toast_text_for_test()),
        Some(picviewer::i18n::t("Sync View requires at least two windows.").to_string()),
        "enabling Sync View alone must explain that two windows are needed"
    );

    // Turning it off does not raise the warning again.
    cx.dispatch_action(handle.into(), picviewer::actions::ToggleSyncView);
    draw(cx, handle);
    assert!(!cx.update(|cx| cx.global::<AppState>().ui.sync_view));
    assert_eq!(
        cx.update(|cx| view.read(cx).toast_text_for_test()),
        Some(picviewer::i18n::t("Sync View requires at least two windows.").to_string())
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// Tools-menu actions that cannot run must say so rather than silently doing
/// nothing (the macOS menu keeps them clickable instead of greying them out).
#[gpui::test]
async fn unavailable_tools_action_shows_toast(cx: &mut TestAppContext) {
    let dir = temp_dir("tools-unavailable");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a).await;
    register(cx, handle, &view);
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));

    cx.dispatch_action(handle.into(), picviewer::actions::Pause);
    draw(cx, handle);
    assert_eq!(
        cx.update(|cx| view.read(cx).toast_text_for_test()),
        Some(picviewer::i18n::t("This option is unavailable.").to_string()),
        "Pause on a still image must explain that the option is unavailable"
    );

    let _ = std::fs::remove_dir_all(dir);
}

/// The native Window menu must list every open main window even when the
/// window was opened empty and the image arrived later.
#[gpui::test]
async fn window_menu_lists_open_main_windows(cx: &mut TestAppContext) {
    let dir = temp_dir("window-menu");
    let a = dir.join("a.png");
    write_png(&a, [255, 0, 0, 255]);
    let _serial = init_app(cx, &dir);

    let (handle, view) = open_window(cx, a).await;
    register(cx, handle, &view);
    draw(cx, handle);
    wait_until(cx, |cx| cx.update(|cx| view.read(cx).image_ready()));
    cx.update(picviewer::windows::refresh_menus);
    assert!(
        cx.update(|cx| picviewer::windows::is_main_window(handle.into(), cx)),
        "the handle must resolve back to its MainWindow through the Root wrapper"
    );
    // Window-menu switching looks up the handle by entity id; exercise it
    // with a second window so an empty handle list cannot slip through.
    let b = dir.join("b.png");
    write_png(&b, [0, 0, 255, 255]);
    let (handle_b, view_b) = open_window(cx, b).await;
    register(cx, handle_b, &view_b);
    draw(cx, handle_b);
    cx.update(|cx| {
        cx.global_mut::<AppState>().windows.active_main = Some(view.clone());
    });
    cx.update(|cx| picviewer::windows::focus_main_window(cx, 1));
    assert_eq!(
        cx.update(|cx| {
            cx.global::<AppState>()
                .windows
                .active_main
                .as_ref()
                .map(|view| view.entity_id())
        }),
        Some(view_b.entity_id()),
        "focus_main_window must find the target window handle and activate it"
    );
    cx.update(|cx| {
        cx.global_mut::<AppState>().windows.active_main = Some(view.clone());
    });

    let menus = cx.update(|cx| picviewer::app_menu::build(cx));
    let window_name = picviewer::i18n::t("Window");
    let window_menu = menus
        .iter()
        .find(|menu| menu.name == window_name)
        .expect("the native menu bar must have a Window menu");
    let action_count = window_menu
        .items
        .iter()
        .filter(|item| matches!(item, gpui_kit::MenuItem::Action { .. }))
        .count();
    assert!(
        action_count >= 4,
        "Window menu needs Minimize, Zoom, Bring All to Front and the window entry, got {action_count}"
    );

    let _ = std::fs::remove_dir_all(dir);
}
