//! Cursor-following magnifier (loupe).
//!
//! Toggled from View → Loupe or the fixed `l` key. It magnifies the texture
//! already on screen around the pointer without changing the viewer's own
//! zoom/pan state, so closing it leaves the image exactly where it was.
//!
//! The loupe is a pure magnifier; pixel colour and coordinates belong to the
//! separate color picker (`picker.rs`), so using the loupe alone shows no
//! readout. The lens itself is shared: it is on screen while either toggle is
//! on, because the color picker brings it along for precise pixel targeting.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, Bounds, Context, Corners, Keystroke, RenderImage, Size, canvas, div, point, px,
    rgb, rgba, size,
};

use super::{IntoElement, MainWindow, OverlayInsets, ParentElement, Styled};
use crate::action_scope::UiMode;

/// Magnification relative to what the main viewer is currently displaying.
const LOUPE_SCALE: f32 = 2.5;
/// Lens radius in logical pixels (diameter is twice this).
pub(super) const LOUPE_RADIUS: f32 = 68.0;

#[derive(Default)]
pub(super) struct LoupeState {
    pub(super) active: bool,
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
        if !lens_visible(self.loupe.active, self.picker.active) {
            return None;
        }
        let pointer = self.viewer_pointer?;
        let view = (viewport_size.width.as_f32(), viewport_size.height.as_f32());
        let (u, v) = image_point_at_pointer(pointer, view, origin, display, overlay)?;
        let (left, top) = lens_top_left(pointer, view, overlay);

        let diameter = LOUPE_RADIUS * 2.0;
        let (display_w, display_h) = display;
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
            .border_color(rgba(0xFFFFFFE6));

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

/// Whether the magnifier lens is on screen: the loupe toggle or the color
/// picker (which brings the lens along so the sampled pixel can be aimed)
/// shows it. Both toggles share one lens; it is never drawn twice.
pub(super) fn lens_visible(loupe: bool, picker: bool) -> bool {
    loupe || picker
}

/// Whether `pointer` sits in the viewer's usable area (clear of the side
/// panels and quick bar) and on the drawn image box. Returns the normalised
/// position (0..=1) inside the image, which the loupe uses to centre the
/// magnified texture and the color picker uses to confirm the pointer is over
/// an image pixel.
pub(super) fn image_point_at_pointer(
    pointer: (f32, f32),
    view: (f32, f32),
    origin: (f32, f32),
    display: (f32, f32),
    overlay: &OverlayInsets,
) -> Option<(f32, f32)> {
    let (pointer_x, pointer_y) = pointer;
    let (view_w, view_h) = view;
    // Keep the overlay out from under the sidebar, inspector and quick bar.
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
    Some((
        ((pointer_x - origin_x) / display_w).clamp(0.0, 1.0),
        ((pointer_y - origin_y) / display_h).clamp(0.0, 1.0),
    ))
}

/// Top-left corner of the lens for `pointer`, clamped inside the viewer's
/// usable area so it never slides under the side panels or quick bar.
pub(super) fn lens_top_left(
    pointer: (f32, f32),
    view: (f32, f32),
    overlay: &OverlayInsets,
) -> (f32, f32) {
    let (pointer_x, pointer_y) = pointer;
    let (view_w, view_h) = view;
    let diameter = LOUPE_RADIUS * 2.0;
    let min_left = overlay.left.max(0.0);
    let max_left = (view_w - overlay.right - diameter).max(min_left);
    let left = (pointer_x - LOUPE_RADIUS).clamp(min_left, max_left);
    let max_top = (view_h - overlay.bottom - diameter).max(0.0);
    let top = (pointer_y - LOUPE_RADIUS).clamp(0.0, max_top);
    (left, top)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay(left: f32, right: f32, bottom: f32) -> OverlayInsets {
        OverlayInsets {
            left,
            right,
            bottom,
        }
    }

    #[test]
    fn lens_is_clamped_inside_the_usable_area() {
        // Hovering close to the left sidebar keeps the lens clear of it.
        let (left, top) = lens_top_left((10.0, 100.0), (1000.0, 800.0), &overlay(260.0, 0.0, 0.0));
        assert_eq!(left, 260.0);
        assert_eq!(top, 100.0 - LOUPE_RADIUS);
        // Close to the right/bottom edges the lens stays inside the viewer.
        let (left, top) =
            lens_top_left((995.0, 795.0), (1000.0, 800.0), &overlay(0.0, 236.0, 60.0));
        assert_eq!(left, 1000.0 - 236.0 - LOUPE_RADIUS * 2.0);
        assert_eq!(top, 800.0 - 60.0 - LOUPE_RADIUS * 2.0);
    }

    #[test]
    fn lens_is_shown_by_either_toggle() {
        assert!(!lens_visible(false, false));
        assert!(lens_visible(true, false));
        assert!(lens_visible(false, true));
        assert!(lens_visible(true, true));
    }

    #[test]
    fn image_point_requires_the_pointer_over_the_image_and_clear_of_panels() {
        let o = overlay(100.0, 100.0, 50.0);
        assert_eq!(
            image_point_at_pointer(
                (200.0, 150.0),
                (1000.0, 800.0),
                (100.0, 50.0),
                (400.0, 200.0),
                &o
            ),
            Some((0.25, 0.5))
        );
        // Under the left panel, off the image and under the quick bar.
        assert_eq!(
            image_point_at_pointer(
                (50.0, 150.0),
                (1000.0, 800.0),
                (100.0, 50.0),
                (400.0, 200.0),
                &o
            ),
            None
        );
        assert_eq!(
            image_point_at_pointer(
                (600.0, 150.0),
                (1000.0, 800.0),
                (100.0, 50.0),
                (400.0, 200.0),
                &o
            ),
            None
        );
        assert_eq!(
            image_point_at_pointer(
                (200.0, 790.0),
                (1000.0, 800.0),
                (100.0, 50.0),
                (400.0, 200.0),
                &o
            ),
            None
        );
    }
}
