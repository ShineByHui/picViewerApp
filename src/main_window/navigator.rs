//! Picview-style overview thumbnail ("navigator"): while the image is zoomed
//! past the window, a small copy of the whole frame sits in the bottom-right
//! corner with a white rectangle marking the visible region. Dragging the
//! rectangle — or clicking elsewhere in the thumbnail — pans the main view.
//!
//! The thumbnail is resampled on the background executor from the document's
//! own pixels, never from the display-sized texture: zooming does not rebuild
//! it, and the full-resolution frame is not uploaded to the atlas for it.

use super::*;

/// Longest edge of the thumbnail in logical pixels (Picview's size).
const NAV_MAX_EDGE: f32 = 100.0;
/// Distance from the viewer's bottom-right corner, matching the quick bar.
const NAV_MARGIN: f32 = 12.0;
/// Black veil over the thumbnail outside the visible rectangle.
const NAV_DIM: u32 = 0x00000059;
/// White visible-region outline, in logical pixels.
const NAV_RECT_BORDER: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ThumbKey {
    token: u64,
    rotation: u16,
    width: u32,
    height: u32,
    frame: usize,
    device_width: u32,
    device_height: u32,
}

impl ThumbKey {
    /// Same picture (load, orientation, dimensions), possibly another
    /// animation frame or texture density.
    fn same_picture(self, other: Self) -> bool {
        self.token == other.token
            && self.rotation == other.rotation
            && self.width == other.width
            && self.height == other.height
    }
}

/// Thumbnail cache, drag state and laid-out bounds for one window.
#[derive(Default)]
pub(super) struct NavigatorController {
    thumb: Option<(ThumbKey, Arc<RenderImage>)>,
    pending: Option<ThumbKey>,
    generation: u64,
    task: Option<Task<()>>,
    pub(super) drag: Option<DragState>,
    /// Laid-out thumbnail bounds in window coordinates, captured during
    /// prepaint so mouse-down can map pointer positions to image pixels.
    bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl NavigatorController {
    fn set_thumb(
        &mut self,
        value: Option<(ThumbKey, Arc<RenderImage>)>,
        cx: &mut Context<MainWindow>,
    ) {
        if let Some((_, previous)) = std::mem::replace(&mut self.thumb, value) {
            release_images(vec![previous], cx);
        }
    }
}

/// Thumbnail size in logical pixels: the whole image inside a square box.
fn logical_size(image_width: u32, image_height: u32) -> (f32, f32) {
    let longest = image_width.max(image_height).max(1) as f32;
    let factor = NAV_MAX_EDGE / longest;
    (image_width as f32 * factor, image_height as f32 * factor)
}

fn device_size(image_width: u32, image_height: u32, pixel_ratio: f32) -> (u32, u32) {
    let (width, height) = logical_size(image_width, image_height);
    (
        (width * pixel_ratio).round().max(1.0) as u32,
        (height * pixel_ratio).round().max(1.0) as u32,
    )
}

impl MainWindow {
    /// Rebuild the overview thumbnail when the picture, the animation frame
    /// or the texture density changed. Cheap key check on every frame.
    pub(super) fn sync_navigator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        let Some(document) = &self.session.document else {
            self.navigator.set_thumb(None, cx);
            return;
        };
        if !settings.navigator_enabled {
            self.navigator.set_thumb(None, cx);
            return;
        }
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        let (display_width, display_height) = self
            .viewport
            .view
            .display_size(document.meta.width as f32, document.meta.height as f32);
        if display_width <= viewport.width.as_f32() + 0.5
            && display_height <= viewport.height.as_f32() + 0.5
        {
            // Fitted: nothing to navigate. Keep the cache for the next zoom-in.
            return;
        }
        let wanted = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        // Lazily decoded animations: wait until the wanted frame is in the
        // decode window. Asking `frame_image` earlier would schedule extra
        // lookahead decodes on every frame just to feed the thumbnail.
        if document.is_lazily_decoded() && !document.frame_ready(wanted) {
            return;
        }
        let (device_width, device_height) = device_size(
            document.meta.width,
            document.meta.height,
            window.scale_factor(),
        );
        let key = ThumbKey {
            token: self.session.load_token,
            rotation: self.session.rotation,
            width: document.meta.width,
            height: document.meta.height,
            frame: wanted,
            device_width,
            device_height,
        };
        if self
            .navigator
            .thumb
            .as_ref()
            .is_some_and(|(cached, _)| *cached == key)
        {
            return;
        }
        if self.navigator.pending == Some(key) {
            return;
        }
        // A different picture must not flash the previous thumbnail; another
        // frame of the same animation may keep showing until the new one lands.
        if self
            .navigator
            .thumb
            .as_ref()
            .is_some_and(|(cached, _)| !cached.same_picture(key))
        {
            self.navigator.set_thumb(None, cx);
        }
        let Some(source) = document
            .frame_image(wanted)
            .or_else(|| document.first_render())
        else {
            return;
        };
        self.navigator.pending = Some(key);
        self.navigator.generation = self.navigator.generation.wrapping_add(1);
        let generation = self.navigator.generation;
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::High, async move {
                crate::resample::resize_frame_image(
                    &*source,
                    device_width,
                    device_height,
                    crate::resample::Resample::Smooth,
                )
                .map(|frame| gpu(&frame))
            });
        self.navigator.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.navigator.generation != generation {
                    return;
                }
                this.navigator.pending = None;
                this.navigator.task = None;
                let Some(image) = result else {
                    return;
                };
                if !app_state::state(cx).settings().navigator_enabled {
                    return;
                }
                this.navigator.set_thumb(Some((key, image)), cx);
                cx.notify();
            });
        }));
    }

    /// Mouse-down on the thumbnail: jump when clicking outside the visible
    /// rectangle, then start a drag either way.
    pub(super) fn navigator_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keep the press away from the viewer's pan and double-click fullscreen.
        cx.stop_propagation();
        self.viewport.drag = None;
        let Some(bounds) = *self.navigator.bounds.borrow() else {
            return;
        };
        let Some(document) = &self.session.document else {
            return;
        };
        let image_width = document.meta.width as f32;
        let image_height = document.meta.height as f32;
        let thumb_scale = bounds.size.width.as_f32() / image_width.max(1.0);
        if thumb_scale <= 0.0 {
            return;
        }
        let rel_x = event.position.x.as_f32() - bounds.origin.x.as_f32();
        let rel_y = event.position.y.as_f32() - bounds.origin.y.as_f32();
        let settings = app_state::state(cx).settings().clone();
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        let (rect_x, rect_y, rect_w, rect_h) = self.viewport.view.visible_rect(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            image_width,
            image_height,
        );
        let inside = rel_x >= rect_x * thumb_scale
            && rel_x <= (rect_x + rect_w) * thumb_scale
            && rel_y >= rect_y * thumb_scale
            && rel_y <= (rect_y + rect_h) * thumb_scale;
        if !inside {
            self.viewport.view.center_on(
                rel_x / thumb_scale,
                rel_y / thumb_scale,
                viewport.width.as_f32(),
                viewport.height.as_f32(),
                image_width,
                image_height,
            );
        }
        self.navigator.drag = Some(DragState {
            last: event.position,
        });
        cx.notify();
    }

    /// Root-level mouse move while the thumbnail is being dragged. Returns
    /// true when the event was consumed.
    pub(super) fn navigator_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.navigator.drag else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.navigator.drag = None;
            return true;
        }
        let dx = event.position.x.as_f32() - drag.last.x.as_f32();
        let dy = event.position.y.as_f32() - drag.last.y.as_f32();
        self.navigator.drag = Some(DragState {
            last: event.position,
        });
        if dx == 0.0 && dy == 0.0 {
            return true;
        }
        let Some(document) = &self.session.document else {
            return true;
        };
        let image_width = document.meta.width as f32;
        let image_height = document.meta.height as f32;
        let (thumb_width, _) = logical_size(document.meta.width, document.meta.height);
        let thumb_scale = thumb_width / image_width.max(1.0);
        if thumb_scale <= 0.0 {
            return true;
        }
        let settings = app_state::state(cx).settings().clone();
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        // Moving the rectangle right means the image moves left.
        let factor = self.viewport.view.scale / thumb_scale;
        self.viewport.view.pan_by(
            -dx * factor,
            -dy * factor,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            image_width,
            image_height,
        );
        cx.notify();
        true
    }

    /// The bottom-right overview overlay, or None while fitted or disabled.
    pub(super) fn render_navigator(
        &self,
        settings: &RenderSettings,
        viewport_size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !settings.navigator_enabled || self.playback.active {
            return None;
        }
        let document = self.session.document.as_ref()?;
        let image_width = document.meta.width as f32;
        let image_height = document.meta.height as f32;
        let (display_width, display_height) =
            self.viewport.view.display_size(image_width, image_height);
        if display_width <= viewport_size.width.as_f32() + 0.5
            && display_height <= viewport_size.height.as_f32() + 0.5
        {
            return None;
        }
        let (key, image) = self.navigator.thumb.as_ref()?;
        let (device_width, device_height) = device_size(
            document.meta.width,
            document.meta.height,
            window.scale_factor(),
        );
        let expected = ThumbKey {
            token: self.session.load_token,
            rotation: self.session.rotation,
            width: document.meta.width,
            height: document.meta.height,
            frame: key.frame,
            device_width,
            device_height,
        };
        if !key.same_picture(expected) {
            return None;
        }
        let (thumb_width, thumb_height) = logical_size(document.meta.width, document.meta.height);
        let thumb_scale = thumb_width / image_width.max(1.0);
        let (rect_x, rect_y, rect_w, rect_h) = self.viewport.view.visible_rect(
            viewport_size.width.as_f32(),
            viewport_size.height.as_f32(),
            image_width,
            image_height,
        );
        let bx = rect_x * thumb_scale;
        let by = rect_y * thumb_scale;
        let bw = rect_w * thumb_scale;
        let bh = rect_h * thumb_scale;
        let veil = gpui_kit::rgba(NAV_DIM);
        let mut thumb = div()
            .relative()
            .w(px(thumb_width))
            .h(px(thumb_height))
            .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill));
        // Veil over everything outside the visible rectangle.
        thumb = thumb
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(thumb_width))
                    .h(px(by.max(0.)))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(by + bh))
                    .w(px(thumb_width))
                    .h(px((thumb_height - by - bh).max(0.)))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(by))
                    .w(px(bx.max(0.)))
                    .h(px(bh))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(bx + bw))
                    .top(px(by))
                    .w(px((thumb_width - bx - bw).max(0.)))
                    .h(px(bh))
                    .bg(veil),
            )
            .child(
                div()
                    .absolute()
                    .left(px(bx))
                    .top(px(by))
                    .w(px(bw.max(1.0)))
                    .h(px(bh.max(1.0)))
                    .border(px(NAV_RECT_BORDER))
                    .border_color(rgb(0xFFFFFF)),
            );
        let bounds_sink = self.navigator.bounds.clone();
        Some(
            div()
                // The thumbnail box is the only child; keep its laid-out
                // bounds for pointer-to-image mapping on mouse-down. This
                // listener lives on `Div` itself, before `.id()` makes it
                // stateful (same trick as the menu bar labels).
                .on_children_prepainted(move |children, _window, _cx| {
                    *bounds_sink.borrow_mut() = children.first().copied();
                })
                .id("navigator")
                .absolute()
                .bottom(px(NAV_MARGIN))
                .right(px(NAV_MARGIN))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.navigator_mouse_down(event, window, cx);
                    }),
                )
                .child(thumb)
                .into_any_element(),
        )
    }
}
