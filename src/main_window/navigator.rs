//! Picview-style overview thumbnail ("navigator"): while the image is zoomed
//! past the window, a small copy of the whole frame sits in the bottom-right
//! corner with a white rectangle marking the visible region. Dragging the
//! rectangle — or clicking elsewhere in the thumbnail — pans the main view.
//!
//! The thumbnail is resampled on the background executor; large animation
//! frames start from the display-sized copy the playback pipeline already
//! keeps, and the full-resolution frame is never uploaded to the atlas for it.

use super::{
    DragState, InputSettings, InteractiveElement, IntoElement, MainWindow, OverlayInsets,
    ParentElement, RenderSettings, Styled, StyledImage, TextureSlot, viewer_size,
};
use crate::app_state;
use crate::frame_bridge::gpu;
use gpui_kit::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels,
    Priority, RenderImage, Size, Task, Window, div, img, px, rgb,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// Minimum spacing between navigator rebuilds driven only by an animation
/// frame change. The overview is for panning, so 10 fps is plenty; without
/// this each playback frame rescaled the full-resolution picture.
const ANIMATION_THUMB_INTERVAL: Duration = Duration::from_millis(100);

/// Window over which the debug counters are aggregated into one line. Lets a
/// real playback session answer "how many resizes per second did the overview
/// need?" before the throttle interval is tuned.
const STATS_INTERVAL: Duration = Duration::from_secs(1);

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
    thumb: TextureSlot<ThumbKey>,
    pending: Option<ThumbKey>,
    generation: u64,
    task: Option<Task<()>>,
    /// When the last thumbnail rebuild was started, to throttle animation
    /// frames.
    last_rebuild: Option<Instant>,
    /// Pending notify that re-runs the sync after the throttle window.
    throttle_timer: Option<Task<()>>,
    /// Request / resize counters for `PICVIEWER_LOG=debug`.
    stats: NavigatorStats,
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
        if value.is_none() {
            // There is no overview to refresh any more: a pending late rebuild
            // belongs to the picture that just went away. Dropping the task
            // cancels it, so it cannot fire a stale notify after a switch.
            self.throttle_timer = None;
        }
        self.thumb.replace(value, cx);
    }
}

/// Per-second counters for `PICVIEWER_LOG=debug`: how many resizes the
/// unthrottled build would have started versus how many actually ran. Cheap
/// enough to keep on the hot path (a few integer adds per animation frame).
#[derive(Default)]
struct NavigatorStats {
    since: Option<Instant>,
    /// Key changes that reached the rebuild path.
    requests: u64,
    /// Of those, changes caused only by a new animation frame.
    frame_requests: u64,
    /// Resizes actually started on the background executor.
    rebuilds: u64,
    /// Requests suppressed by the animation throttle.
    throttled: u64,
}

impl NavigatorStats {
    fn note_request(&mut self, now: Instant, frame_only: bool) {
        self.since.get_or_insert(now);
        self.requests += 1;
        self.frame_requests += u64::from(frame_only);
    }

    fn note_rebuild(&mut self) {
        self.rebuilds += 1;
    }

    fn note_throttled(&mut self) {
        self.throttled += 1;
    }

    /// Emit at most one line per [`STATS_INTERVAL`], then reset. The throttle
    /// timer calls this too, giving a paused animation one last chance to
    /// report a window that just elapsed; shorter windows stay silent.
    fn report(&mut self, now: Instant) {
        let Some(since) = self.since else {
            return;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed < STATS_INTERVAL {
            return;
        }
        let secs = elapsed.as_secs_f32();
        crate::log_debug!(
            "navigator {:.1}s: {} key changes ({} animation frames, {:.0}/s), {} resizes ({:.0}/s), {} throttled",
            secs,
            self.requests,
            self.frame_requests,
            self.frame_requests as f32 / secs,
            self.rebuilds,
            self.rebuilds as f32 / secs,
            self.throttled,
        );
        *self = Self::default();
    }
}

/// The key differs only in the animation frame: picture, orientation and
/// texture density are unchanged.
fn frame_only_change(cached: ThumbKey, key: ThumbKey) -> bool {
    cached.same_picture(key)
        && cached.device_width == key.device_width
        && cached.device_height == key.device_height
        && cached.frame != key.frame
}

/// Whether a rebuild is driven only by an animation frame change and happened
/// too recently. Picture, rotation or density changes never throttle.
fn frame_update_is_throttled(
    cached: Option<ThumbKey>,
    key: ThumbKey,
    last_rebuild: Option<Instant>,
    now: Instant,
) -> bool {
    let Some(cached) = cached else {
        return false;
    };
    frame_only_change(cached, key)
        && last_rebuild
            .is_some_and(|last| now.saturating_duration_since(last) < ANIMATION_THUMB_INTERVAL)
}

/// Thumbnail size in logical pixels: the whole image inside a square box.
fn logical_size(image_width: u32, image_height: u32) -> (f32, f32) {
    let longest = image_width.max(image_height).max(1) as f32;
    let factor = NAV_MAX_EDGE / longest;
    (image_width as f32 * factor, image_height as f32 * factor)
}

/// Source pixels above which the navigator starts from the display-sized frame
/// instead of the full-resolution one.
const LARGE_FRAME_PIXELS: u64 = 4_000_000;

/// Whether the display-sized copy is worth using as the navigator's source:
/// the original must be large enough for the sampling cost to matter, and the
/// copy at least four times smaller (otherwise the saving is noise).
fn use_display_frame(source: (u32, u32), display: (u32, u32)) -> bool {
    let source_pixels = u64::from(source.0) * u64::from(source.1);
    let display_pixels = u64::from(display.0) * u64::from(display.1);
    source_pixels > LARGE_FRAME_PIXELS && display_pixels.saturating_mul(4) <= source_pixels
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
    pub(super) fn sync_navigator(
        &mut self,
        settings: &RenderSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = &self.session.document else {
            self.navigator.set_thumb(None, cx);
            return;
        };
        if !settings.navigator_enabled || self.culling.active {
            self.navigator.set_thumb(None, cx);
            return;
        }
        if self.playback.active {
            // The navigator is hidden while a slideshow runs; rebuilding its
            // thumbnail would only resample frames for an invisible image.
            // Dropping the stale thumb also frees its texture; the first sync
            // after the slideshow stops rebuilds it.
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
            token: self.session.load.token(),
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
        let now = Instant::now();
        let cached = self.navigator.thumb.as_ref().map(|(cached, _)| *cached);
        // One line per second with PICVIEWER_LOG=debug: compare the animation
        // frame rate against the resize rate before tuning the interval.
        let frame_only = cached.is_some_and(|cached| frame_only_change(cached, key));
        // Flush the previous (complete) window first: this request's throttle
        // / rebuild outcome must be counted in the same second as its request.
        self.navigator.stats.report(now);
        self.navigator.stats.note_request(now, frame_only);
        if frame_update_is_throttled(cached, key, self.navigator.last_rebuild, now) {
            self.navigator.stats.note_throttled();
            // Schedule one late rebuild: a paused animation must still end on
            // its last frame even if no further redraws arrive.
            if self.navigator.throttle_timer.is_none() {
                // frame_update_is_throttled only returns true when
                // last_rebuild is Some; the fallback is purely defensive.
                let elapsed =
                    now.saturating_duration_since(self.navigator.last_rebuild.unwrap_or(now));
                let wait = ANIMATION_THUMB_INTERVAL.saturating_sub(elapsed);
                #[cfg(debug_assertions)]
                {
                    self.render_effects.navigator_tasks += 1;
                }
                self.navigator.throttle_timer = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        this.navigator.throttle_timer = None;
                        this.navigator.stats.report(Instant::now());
                        cx.notify();
                    });
                }));
            }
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
        let Some(full) = document
            .frame_image(wanted)
            .or_else(|| document.first_render())
        else {
            return;
        };
        // The playback pipeline already keeps a display-sized copy of recent
        // animation frames, and its CPU bytes are readable. Starting from that
        // copy costs a fraction of resampling the full frame down to 100 px on
        // every tick. Small images and cache misses keep the full frame; this
        // only borrows the existing cache and never grows it.
        let source = self
            .resample
            .cached_animation_frame(wanted)
            .filter(|display| use_display_frame(full.size(), display.size()))
            .unwrap_or(full);
        self.navigator.last_rebuild = Some(now);
        self.navigator.stats.note_rebuild();
        self.navigator.pending = Some(key);
        self.navigator.generation = self.navigator.generation.wrapping_add(1);
        #[cfg(debug_assertions)]
        {
            self.render_effects.navigator_tasks += 1;
        }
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
        self.interrupt_view_motion(cx);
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
        let input = InputSettings::from_settings(app_state::state(cx).settings());
        let viewport = viewer_size(input.menu_bar_enabled, input.hide_titlebar, window);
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
            let mut target = self.viewport.view;
            target.center_on(
                rel_x / thumb_scale,
                rel_y / thumb_scale,
                viewport.width.as_f32(),
                viewport.height.as_f32(),
                image_width,
                image_height,
            );
            self.animate_view_pan_to(target, cx);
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
        // A drag replaces a click-to-jump transition with direct positioning.
        self.viewport.cancel_motion();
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
        let input = InputSettings::from_settings(app_state::state(cx).settings());
        let viewport = viewer_size(input.menu_bar_enabled, input.hide_titlebar, window);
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
        overlay: &OverlayInsets,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !settings.navigator_enabled
            || self.playback.active
            || self.compare.active
            || self.culling.active
        {
            return None;
        }
        let document = self.session.document.as_ref()?;
        let image_width = document.meta.width as f32;
        let image_height = document.meta.height as f32;
        let view = self.viewport.effective_view();
        let (display_width, display_height) = view.display_size(image_width, image_height);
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
            token: self.session.load.token(),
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
        let (rect_x, rect_y, rect_w, rect_h) = view.visible_rect(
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
                .bottom(px(overlay.bottom.max(NAV_MARGIN)))
                .right(px(NAV_MARGIN + overlay.right))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn key(frame: usize, device: u32) -> ThumbKey {
        ThumbKey {
            token: 7,
            rotation: 0,
            width: 6000,
            height: 4200,
            frame,
            device_width: device,
            device_height: device,
        }
    }

    #[test]
    fn animation_frames_are_throttled_but_picture_changes_are_not() {
        let now = Instant::now();
        let recent = Some(now);
        let cached = key(1, 400);

        assert!(frame_update_is_throttled(
            Some(cached),
            key(2, 400),
            recent,
            now
        ));
        assert!(!frame_update_is_throttled(
            Some(cached),
            key(2, 400),
            None,
            now
        ));
        assert!(!frame_update_is_throttled(
            Some(cached),
            key(2, 400),
            Some(now - ANIMATION_THUMB_INTERVAL),
            now
        ));
        // One millisecond before the interval is still throttled.
        assert!(frame_update_is_throttled(
            Some(cached),
            key(2, 400),
            Some(now - (ANIMATION_THUMB_INTERVAL - Duration::from_millis(1))),
            now
        ));

        // A density, rotation or picture change rebuilds immediately.
        assert!(!frame_update_is_throttled(
            Some(cached),
            key(2, 800),
            recent,
            now
        ));
        let mut rotated = key(2, 400);
        rotated.rotation = 90;
        assert!(!frame_update_is_throttled(
            Some(cached),
            rotated,
            recent,
            now
        ));
        let mut other_picture = key(2, 400);
        other_picture.token = 8;
        assert!(!frame_update_is_throttled(
            Some(cached),
            other_picture,
            recent,
            now
        ));

        assert!(!frame_update_is_throttled(None, key(2, 400), recent, now));
    }

    #[test]
    fn frame_only_change_requires_identical_geometry() {
        let cached = key(1, 400);
        assert!(frame_only_change(cached, key(2, 400)));
        assert!(!frame_only_change(cached, key(1, 400)));
        assert!(!frame_only_change(cached, key(2, 800)));
        let mut rotated = key(2, 400);
        rotated.rotation = 90;
        assert!(!frame_only_change(cached, rotated));
        let mut resized = key(2, 400);
        resized.width = 3000;
        assert!(!frame_only_change(cached, resized));
    }

    #[test]
    fn navigator_stats_aggregate_one_second_then_reset() {
        let now = Instant::now();
        let mut stats = NavigatorStats::default();
        stats.note_request(now, true);
        stats.note_request(now, true);
        stats.note_request(now, false);
        stats.note_rebuild();
        stats.note_throttled();
        stats.report(now);
        assert_eq!(
            (
                stats.requests,
                stats.frame_requests,
                stats.rebuilds,
                stats.throttled
            ),
            (3, 2, 1, 1)
        );
        stats.report(now + STATS_INTERVAL);
        assert_eq!(stats.requests, 0);
        assert_eq!(stats.since, None);
    }

    #[test]
    fn display_frame_is_only_used_for_large_sources() {
        // 42 MP source with a ~1.9 MP display copy: worth switching.
        assert!(use_display_frame((6000, 7000), (1600, 1200)));
        // A 2 MP source is cheap enough to sample directly.
        assert!(!use_display_frame((1600, 1200), (800, 600)));
        // A copy that is barely smaller saves nothing.
        assert!(!use_display_frame((6000, 7000), (5000, 6000)));
        // Equal sizes never switch.
        assert!(!use_display_frame((6000, 7000), (6000, 7000)));
    }
}
