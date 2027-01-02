//! Cursor-following magnifier (loupe).
//!
//! Toggled from View → Loupe or the fixed `l` key. It magnifies the texture
//! already on screen around the pointer without changing the viewer's own
//! zoom/pan state, so closing it leaves the image exactly where it was.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, Bounds, Context, Corners, Keystroke, RenderImage, Size, Window, canvas, div, point,
    px, rgb, size,
};

use super::{IntoElement, MainWindow, OverlayInsets, ParentElement, Styled, viewer_inset};
use crate::action_scope::UiMode;
use crate::app_state;

/// Magnification relative to what the main viewer is currently displaying.
const LOUPE_SCALE: f32 = 2.5;
/// Lens radius in logical pixels (diameter is twice this).
const LOUPE_RADIUS: f32 = 68.0;

#[derive(Default)]
pub(super) struct LoupeState {
    pub(super) active: bool,
    /// Last pointer position in viewer-local logical pixels.
    pub(super) pointer: Option<(f32, f32)>,
}

impl MainWindow {
    pub(super) fn toggle_loupe(&mut self, cx: &mut Context<Self>) {
        // Loupe is a viewer-only aid: the grid overlay and culling lists hide
        // the viewer, and compare splits it into two panes.
        if self.ui_mode() != UiMode::Viewer || self.compare.active {
            return;
        }
        self.loupe.active = !self.loupe.active;
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(crate) fn handle_loupe_key(
        &mut self,
        keystroke: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.modifiers.modified() || keystroke.key.as_str() != "l" {
            return false;
        }
        if self.context_menu.is_some()
            || self.chrome.menu_bar.is_some()
            || self.gallery.active
            || self.compare.active
        {
            return false;
        }
        if !self.loupe.active && self.session.document.is_none() {
            return false;
        }
        self.toggle_loupe(cx);
        true
    }

    /// Track the pointer while the loupe is active. Coordinates are converted
    /// from window space into the viewer area (below the title/menu bars).
    pub(super) fn update_loupe_pointer(
        &mut self,
        window: &Window,
        pointer: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let (menu_bar_enabled, hide_titlebar) = {
            let settings = app_state::state(cx).settings();
            (settings.menu_bar_enabled, settings.hide_titlebar)
        };
        let inset = viewer_inset(window, menu_bar_enabled, hide_titlebar);
        let local = (pointer.0, pointer.1 - inset);
        if self.loupe.pointer != Some(local) {
            self.loupe.pointer = Some(local);
            // Track the pointer even while the loupe is off so toggling it on
            // at a stationary cursor shows the lens immediately.
            if self.loupe.active {
                cx.notify();
            }
        }
    }

    /// Build the circular magnifier overlay for the current frame, if the
    /// pointer is over the displayed image and not under a floating panel.
    pub(super) fn render_loupe(
        &self,
        texture: &Arc<RenderImage>,
        viewport_size: Size<gpui_kit::Pixels>,
        origin: (f32, f32),
        display: (f32, f32),
        overlay: &OverlayInsets,
    ) -> Option<AnyElement> {
        if !self.loupe.active {
            return None;
        }
        let (pointer_x, pointer_y) = self.loupe.pointer?;
        let view_w = viewport_size.width.as_f32();
        let view_h = viewport_size.height.as_f32();
        // Keep the lens out from under the sidebar, inspector and quick bar.
        if pointer_x < overlay.left
            || pointer_x > view_w - overlay.right
            || pointer_y < 0.0
            || pointer_y > view_h - overlay.bottom
        {
            return None;
        }
        let (origin_x, origin_y) = origin;
        let (display_w, display_h) = display;
        if display_w <= 0.0 || display_h <= 0.0 {
            return None;
        }
        if pointer_x < origin_x
            || pointer_x > origin_x + display_w
            || pointer_y < origin_y
            || pointer_y > origin_y + display_h
        {
            return None;
        }
        let u = ((pointer_x - origin_x) / display_w).clamp(0.0, 1.0);
        let v = ((pointer_y - origin_y) / display_h).clamp(0.0, 1.0);
        let diameter = LOUPE_RADIUS * 2.0;
        let min_left = overlay.left.max(0.0);
        let max_left = (view_w - overlay.right - diameter).max(min_left);
        let left = (pointer_x - LOUPE_RADIUS).clamp(min_left, max_left);
        let max_top = (view_h - overlay.bottom - diameter).max(0.0);
        let top = (pointer_y - LOUPE_RADIUS).clamp(0.0, max_top);

        let scaled_w = display_w * LOUPE_SCALE;
        let scaled_h = display_h * LOUPE_SCALE;
        let image_left = LOUPE_RADIUS - u * scaled_w;
        let image_top = LOUPE_RADIUS - v * scaled_h;

        // GPUI's `overflow_hidden` only clips to a rectangle, so a rounded
        // container still lets a square image show through the corners. Paint
        // the texture directly with circular corner radii on the lens bounds
        // (the GPU sprite path clips to the radius), then overlay the ring.
        let texture = texture.clone();
        let lens = canvas(
            move |_, _, _| {},
            move |bounds, _, window, _| {
                let image_bounds = Bounds {
                    origin: point(
                        bounds.origin.x + px(image_left),
                        bounds.origin.y + px(image_top),
                    ),
                    size: size(px(scaled_w.max(1.0)), px(scaled_h.max(1.0))),
                };
                let _ = window.paint_image(
                    bounds,
                    image_bounds,
                    Corners::all(px(LOUPE_RADIUS)),
                    texture.clone(),
                    0,
                    false,
                );
            },
        )
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w(px(diameter))
        .h(px(diameter));

        let ring = div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(diameter))
            .h(px(diameter))
            .rounded(px(LOUPE_RADIUS))
            .border_2()
            .border_color(gpui_kit::rgba(0xFFFFFFE6));

        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(diameter))
                .h(px(diameter))
                .rounded(px(LOUPE_RADIUS))
                .overflow_hidden()
                .bg(rgb(0x000000))
                .child(lens)
                .child(ring)
                .into_any_element(),
        )
    }
}
