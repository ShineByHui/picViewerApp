//! Cursor-following magnifier (loupe).
//!
//! Toggled from View → Loupe or the fixed `l` key. It magnifies the texture
//! already on screen around the pointer without changing the viewer's own
//! zoom/pan state, so closing it leaves the image exactly where it was. While
//! it is on, a readout under the lens reports the source-image pixel under the
//! pointer: coordinates, an sRGB swatch/hex and RGB channels.
//!
//! The readout samples the document's decoded frame (`pixel_probe`), not the
//! resampled texture on screen, so the numbers are the image's own pixel
//! values. Decoded frames live in the window's working colour space (Display
//! P3 on macOS), so the value is converted to sRGB before it is shown; when
//! the document is a downscaled proxy the reading is marked approximate.
//!
//! While the readout is visible, `c` copies the sRGB hex (`#RRGGBB`, without
//! the approximation mark) and `Shift+C` copies the whole readout line; ⌘C /
//! Ctrl+C keeps copying the image. A toast confirms what reached the clipboard.

use std::{cell::Cell, sync::Arc};

use gpui_kit::{
    AnyElement, Bounds, ClipboardEntry, ClipboardItem, ClipboardString, Context, Corners,
    Keystroke, RenderImage, Size, Window, canvas, div, point, px, rgb, rgba, size,
};

use super::{IntoElement, MainWindow, OverlayInsets, ParentElement, Styled, viewer_inset};
use crate::action_scope::UiMode;
use crate::app_state;
use crate::image_document::working_to_srgb;
use crate::pixel_probe;

/// Magnification relative to what the main viewer is currently displaying.
const LOUPE_SCALE: f32 = 2.5;
/// Lens radius in logical pixels (diameter is twice this).
const LOUPE_RADIUS: f32 = 68.0;
/// Gap between the lens and the readout placed below or above it.
const READOUT_GAP: f32 = 6.0;
/// Space the readout keeps from the viewer edges.
const READOUT_MARGIN: f32 = 4.0;
/// Estimated readout size, used to centre it under the lens and keep it inside
/// the viewer without measuring the text first. Sized for five-digit
/// coordinates, an approximation mark and the copy-key hint; an unusually long
/// reading overhangs the estimate by a few pixels instead of shifting the lens.
const READOUT_WIDTH: f32 = 296.0;
const READOUT_HEIGHT: f32 = 24.0;

#[derive(Default)]
pub(super) struct LoupeState {
    pub(super) active: bool,
    /// Last pointer position in viewer-local logical pixels.
    pub(super) pointer: Option<(f32, f32)>,
    /// The readout painted in the last frame. Copying runs from it so the
    /// clipboard always matches the chip on screen, without re-deriving the
    /// view geometry in the key handler.
    readout: Cell<Option<LoupeReadout>>,
}

/// Colour and coordinates of the source-image pixel under the lens.
#[derive(Clone, Copy)]
struct LoupeReadout {
    x: u32,
    y: u32,
    /// sRGB bytes for the swatch, hex label and channel numbers.
    color: [u8; 3],
    /// The sampled document is a downscaled proxy, so the colour is approximate.
    approximate: bool,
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
        let modifiers = keystroke.modifiers;
        let key = keystroke.key.as_str();
        if !modifiers.modified() && key == "l" {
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
            return true;
        }
        if !self.loupe.active || key != "c" {
            return false;
        }
        // Plain `c` copies the hex colour; Shift+C copies the whole readout
        // line. Chords with Cmd/Ctrl/Alt fall through, so ⌘C keeps copying the
        // image.
        let full = modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && !modifiers.function;
        let hex_only = !modifiers.modified();
        if !(full || hex_only) {
            return false;
        }
        if self.context_menu.is_some()
            || self.chrome.menu_bar.is_some()
            || self.ui_mode() != UiMode::Viewer
            || self.compare.active
            || self.session.document.is_none()
        {
            return false;
        }
        // The readout only exists while the lens is painted over the image.
        let Some(readout) = self.loupe.readout.get() else {
            return false;
        };
        let text = copied_text(&readout, full);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::String(ClipboardString::new(text.clone()))],
        });
        self.show_toast(crate::i18n::tf("Copied {}", &[&text]), cx);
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

    /// Read the source pixel under the viewer point. `None` when there is no
    /// document frame yet or the point falls outside the drawn image box.
    fn loupe_readout(
        &self,
        origin: (f32, f32),
        display: (f32, f32),
        pointer: (f32, f32),
    ) -> Option<LoupeReadout> {
        let document = self.session.document.as_ref()?;
        let image_size = (document.meta.width, document.meta.height);
        let pixel = pixel_probe::pixel_at_point(origin, display, image_size, pointer)?;
        let frame = if document.is_animated() {
            // Read the frame currently on screen, matching what the viewer
            // paints; a lazy animation may not have it decoded yet.
            let count = document.meta.frames.max(1) as usize;
            let index = self.playback.animation_frame % count;
            document
                .frame_image(index)
                .or_else(|| document.first_render())?
        } else {
            document.first_render()?
        };
        let working = pixel_probe::sample_pixel(frame.as_ref(), image_size, pixel)?;
        Some(LoupeReadout {
            x: pixel.0,
            y: pixel.1,
            color: working_to_srgb(working),
            approximate: document.is_proxy(),
        })
    }

    /// The readout chip pinned under the lens: swatch, image coordinates, sRGB
    /// hex and channels. It flips above the lens when the bottom edge is close
    /// and stays clear of the side panels.
    fn render_loupe_readout(
        readout: LoupeReadout,
        window: &Window,
        lens: (f32, f32),
        viewport_size: Size<gpui_kit::Pixels>,
        overlay: &OverlayInsets,
    ) -> AnyElement {
        let view_w = viewport_size.width.as_f32();
        let view_h = viewport_size.height.as_f32();
        let [red, green, blue] = readout.color;
        let packed = (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
        // The swatch has to show the sRGB colour on a working-space layer
        // (Display P3 on macOS), so it goes through the window colour mapping
        // like every other UI colour.
        let swatch = crate::theme::display_color(window, packed);
        let approximation = if readout.approximate { "≈ " } else { "" };
        let hex = format!("{approximation}{}", pixel_probe::hex_string(readout.color));
        let (left, top) = readout_origin(lens, (view_w, view_h), overlay);
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(rgba(0x000000D9))
            .text_size(px(11.))
            .text_color(rgb(0xFFFFFF))
            .child(
                div()
                    .w(px(12.))
                    .h(px(12.))
                    .flex_none()
                    .rounded(px(3.))
                    .bg(rgb(swatch))
                    .border_1()
                    .border_color(rgba(0xFFFFFF66)),
            )
            .child(format!("X {}  Y {}", readout.x, readout.y))
            .child(hex)
            .child(format!("{red} {green} {blue}"))
            .child(
                div()
                    .px(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgba(0xFFFFFF40))
                    .text_size(px(9.))
                    .text_color(rgba(0xFFFFFF99))
                    .child("C"),
            )
            .into_any_element()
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
        window: &Window,
    ) -> Option<AnyElement> {
        // Cleared up front; set again only when the lens and readout are painted.
        self.loupe.readout.set(None);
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
            .border_color(rgba(0xFFFFFFE6));

        let lens_element = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(diameter))
            .h(px(diameter))
            .rounded(px(LOUPE_RADIUS))
            .overflow_hidden()
            .bg(rgb(0x000000))
            .child(lens)
            .child(ring);

        // The layer is inert (no handlers, so no hitbox): it only positions the
        // lens and readout inside the viewer without intercepting pointer input.
        let mut layer = div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(view_w))
            .h(px(view_h))
            .child(lens_element);
        let readout = self.loupe_readout(origin, display, (pointer_x, pointer_y));
        self.loupe.readout.set(readout);
        if let Some(readout) = readout {
            layer = layer.child(Self::render_loupe_readout(
                readout,
                window,
                (left, top),
                viewport_size,
                overlay,
            ));
        }
        Some(layer.into_any_element())
    }
}

/// Clipboard text for a readout: the bare sRGB hex for `c`, or the whole chip
/// line for Shift+C. The hex copy drops the `≈` marker because it is meant to
/// be pasted as a colour; the full line keeps it, like the chip.
fn copied_text(readout: &LoupeReadout, full: bool) -> String {
    if full {
        pixel_probe::readout_text((readout.x, readout.y), readout.color, readout.approximate)
    } else {
        pixel_probe::hex_string(readout.color)
    }
}

/// Top-left corner of the readout chip for a lens whose top-left is `lens`.
///
/// The chip is centred under the lens, flips above it when the bottom edge is
/// too close, and stays inside the viewer's safe area (clear of the side
/// panels and quick bar). Sizes are estimates, so a long reading overhangs the
/// estimate instead of moving the lens.
fn readout_origin(lens: (f32, f32), view: (f32, f32), overlay: &OverlayInsets) -> (f32, f32) {
    let (lens_left, lens_top) = lens;
    let (view_w, view_h) = view;
    let min_left = overlay.left.max(0.0) + READOUT_MARGIN;
    let max_left = (view_w - overlay.right - READOUT_WIDTH - READOUT_MARGIN).max(min_left);
    let left = (lens_left + LOUPE_RADIUS - READOUT_WIDTH / 2.0).clamp(min_left, max_left);
    let max_top = (view_h - overlay.bottom - READOUT_HEIGHT - READOUT_MARGIN).max(READOUT_MARGIN);
    let below = lens_top + LOUPE_RADIUS * 2.0 + READOUT_GAP;
    let top = if below <= max_top {
        below
    } else {
        (lens_top - READOUT_HEIGHT - READOUT_GAP).clamp(READOUT_MARGIN, max_top)
    };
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
    fn readout_sits_below_the_lens_centred_on_it() {
        let (left, top) = readout_origin((400.0, 200.0), (1000.0, 800.0), &overlay(0.0, 0.0, 0.0));
        assert_eq!(left, 400.0 + LOUPE_RADIUS - READOUT_WIDTH / 2.0);
        assert_eq!(top, 200.0 + LOUPE_RADIUS * 2.0 + READOUT_GAP);
    }

    #[test]
    fn readout_flips_above_the_lens_near_the_bottom_edge() {
        let view = (1000.0, 400.0);
        // Lens flush with the bottom edge: no room below.
        let lens_top = 400.0 - LOUPE_RADIUS * 2.0;
        let (_, top) = readout_origin((400.0, lens_top), view, &overlay(0.0, 0.0, 0.0));
        assert_eq!(top, lens_top - READOUT_HEIGHT - READOUT_GAP);
    }

    #[test]
    fn readout_stays_inside_the_panels_and_window_edges() {
        // Beside the sidebar the chip shifts right instead of hiding under it.
        let (left, _) = readout_origin((0.0, 100.0), (1000.0, 800.0), &overlay(260.0, 0.0, 0.0));
        assert_eq!(left, 260.0 + READOUT_MARGIN);
        // Beside the inspector the chip ends before the panel starts.
        let lens_left = 1000.0 - LOUPE_RADIUS * 2.0;
        let (left, _) = readout_origin(
            (lens_left, 100.0),
            (1000.0, 800.0),
            &overlay(0.0, 236.0, 0.0),
        );
        assert!(left + READOUT_WIDTH <= 1000.0 - 236.0 - READOUT_MARGIN + f32::EPSILON);
        // With the quick bar reserved, the flipped chip clears it as well.
        let (_, top) = readout_origin((400.0, 560.0), (1000.0, 700.0), &overlay(0.0, 0.0, 60.0));
        assert!(top + READOUT_HEIGHT <= 700.0 - 60.0 - READOUT_MARGIN + f32::EPSILON);
    }

    #[test]
    fn copied_text_is_clean_hex_or_the_line_shown_in_the_chip() {
        let readout = LoupeReadout {
            x: 1024,
            y: 768,
            color: [0x3A, 0x7B, 0xD5],
            approximate: true,
        };
        // The colour copy stays valid for pasting even when the reading is
        // approximate; the full line keeps the marker the chip shows.
        assert_eq!(copied_text(&readout, false), "#3A7BD5");
        assert_eq!(
            copied_text(&readout, true),
            "X 1024  Y 768  ≈ #3A7BD5  58 123 213"
        );
    }
}
