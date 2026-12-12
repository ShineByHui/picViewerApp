//! Headless screenshot harness used during local visual verification.
//! Enabled with `--features snapshot`; never part of the shipped application.

#![cfg(feature = "snapshot")]

use std::sync::Arc;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, Entity, HeadlessAppContext, Render, WindowBounds,
    WindowOptions, px, size,
};

pub type HeadlessContext = HeadlessAppContext;

pub fn context() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(()),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    cx.update(crate::load_fonts);
    cx.update(crate::app_state::init);
    cx
}

pub fn open<V: Render + 'static>(
    cx: &mut HeadlessAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut gpui_kit::Window, &mut App) -> Entity<V> + 'static,
) -> (AnyWindowHandle, Entity<V>) {
    // `open_window` is a task since gpui-kit 0.13. The headless dispatcher owns
    // the executor, so park it once and then poll the finished task.
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(width), px(height)),
                })),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            build,
        )
    });
    // Park until the task finishes rather than blocking on a future the
    // dispatcher has not run yet. A pending task would deadlock `block_on`.
    use futures::FutureExt as _;
    let mut opened = Box::pin(opened);
    for _ in 0..8 {
        cx.run_until_parked();
        if let Some(result) = opened.as_mut().now_or_never() {
            return result.expect("headless window");
        }
    }
    panic!("headless window did not finish opening");
}

pub fn render(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .expect("render frame");
    cx.run_until_parked();
}

/// Render two frames and return the window image without writing it to disk.
pub fn screenshot(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) -> image::RgbaImage {
    render(cx, handle);
    render(cx, handle);
    cx.capture_screenshot(handle).expect("capture screenshot")
}

pub fn capture(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, path: &str) {
    let image = screenshot(cx, handle);
    image.save(path).expect("save screenshot");
    println!("saved {path} ({}x{})", image.width(), image.height());
}

pub fn update<T: Render + 'static>(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    entity: Entity<T>,
    f: impl FnOnce(&mut T, &mut gpui_kit::Window, &mut Context<T>),
) {
    cx.update_window(handle, |_, window, cx| {
        entity.update(cx, |this, cx| {
            f(this, window, cx);
        });
    })
    .expect("update headless window");
}
