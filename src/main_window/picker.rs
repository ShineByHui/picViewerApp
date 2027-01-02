//! Color picker: a pointer-following pixel readout with clipboard copy.
//!
//! Toggled from View → Color Picker or the fixed `e` key, independently of the
//! loupe, so using the magnifier alone never shows a color chip. When the loupe
//! is also on, the chip hangs below the lens to keep the magnified area clear;
//! on its own it floats just under the pointer.
//!
//! The readout samples the document's decoded frame (`pixel_probe`), not the
//! resampled texture on screen, so the numbers are the image's own pixel
//! values. Decoded frames live in the window's working colour space (Display
//! P3 on macOS), so the value is converted to sRGB before it is shown; when
//! the document is a downscaled proxy the reading is marked approximate.
//!
//! While the chip is visible, `c` copies the sRGB hex (`#RRGGBB`, without the
//! approximation mark) and `Shift+C` copies the whole readout line; ⌘C /
//! Ctrl+C keeps copying the image. A toast confirms what reached the clipboard.

use std::cell::Cell;

use gpui_kit::{
    AnyElement, ClipboardEntry, ClipboardItem, ClipboardString, Context, Keystroke, Size, Window,
    div, px, rgb, rgba,
};

use super::loupe::{LOUPE_RADIUS, image_point_at_pointer, lens_top_left};
use super::{IntoElement, MainWindow, OverlayInsets, ParentElement, Styled};
use crate::action_scope::UiMode;
use crate::image_document::working_to_srgb;
use crate::pixel_probe;

/// Gap between the chip and the lens bottom (or the pointer when no lens is
/// shown).
const READOUT_GAP: f32 = 6.0;
/// Distance from the pointer to the chip on its own (no lens).
const POINTER_GAP: f32 = 16.0;
/// Space the chip keeps from the viewer edges.
const READOUT_MARGIN: f32 = 4.0;
/// Estimated chip size, used to centre it and keep it inside the viewer
/// without measuring the text first. Sized for five-digit coordinates, an
/// approximation mark and the copy-key hint; an unusually long reading
/// overhangs the estimate by a few pixels instead of shifting anything.
const READOUT_WIDTH: f32 = 296.0;
const READOUT_HEIGHT: f32 = 24.0;

#[derive(Default)]
pub(super) struct PickerState {
    pub(super) active: bool,
    /// The readout painted in the last frame. Copying runs from it so the
    /// clipboard always matches the chip on screen, without re-deriving the
    /// view geometry in the key handler.
    readout: Cell<Option<PickerReadout>>,
}

/// Colour and coordinates of the source-image pixel under the pointer.
#[derive(Clone, Copy)]
struct PickerReadout {
    x: u32,
    y: u32,
    /// sRGB bytes for the swatch, hex label and channel numbers.
    color: [u8; 3],
    /// The sampled document is a downscaled proxy, so the colour is approximate.
    approximate: bool,
}

impl PickerState {
    /// Drop the previous frame's readout before rendering. `render_picker`
    /// fills it again only when the chip is actually painted, so a hidden chip
    /// (new document still loading, menu cover, compare, ...) can never leave a
    /// stale reading for the copy keys to pick up.
    pub(super) fn begin_frame(&self) {
        self.readout.set(None);
    }
}

impl MainWindow {
    pub(super) fn toggle_color_picker(&mut self, cx: &mut Context<Self>) {
        // The picker reads the single-image viewer; gallery, culling and
        // compare cover or split it.
        if self.ui_mode() != UiMode::Viewer || self.compare.active {
            return;
        }
        self.picker.active = !self.picker.active;
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(crate) fn handle_picker_key(
        &mut self,
        keystroke: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = keystroke.modifiers;
        let key = keystroke.key.as_str();
        if !modifiers.modified() && key == "e" {
            if self.context_menu.is_some()
                || self.chrome.menu_bar.is_some()
                || self.gallery.active
                || self.compare.active
            {
                return false;
            }
            if !self.picker.active && self.session.document.is_none() {
                return false;
            }
            self.toggle_color_picker(cx);
            return true;
        }
        if !self.picker.active || key != "c" {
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
        // The copy keys belong to the picker while it is on: consume them even
        // when the pointer is off the image so `c` cannot toggle Compare.
        let Some(readout) = self.picker.readout.get() else {
            return true;
        };
        let text = copied_text(&readout, full);
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::String(ClipboardString::new(text.clone()))],
        });
        self.show_toast(crate::i18n::tf("Copied {}", &[&text]), cx);
        true
    }

    /// Read the source pixel under the viewer point. `None` when there is no
    /// document frame yet or the point falls outside the drawn image box.
    fn picker_readout(
        &self,
        origin: (f32, f32),
        display: (f32, f32),
        pointer: (f32, f32),
    ) -> Option<PickerReadout> {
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
        Some(PickerReadout {
            x: pixel.0,
            y: pixel.1,
            color: working_to_srgb(working),
            approximate: document.is_proxy(),
        })
    }

    /// The readout chip: swatch, image coordinates, sRGB hex, channels and the
    /// `C` copy hint.
    fn render_picker_chip(
        readout: PickerReadout,
        window: &Window,
        left: f32,
        top: f32,
    ) -> AnyElement {
        let [red, green, blue] = readout.color;
        let packed = (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue);
        // The swatch has to show the sRGB colour on a working-space layer
        // (Display P3 on macOS), so it goes through the window colour mapping
        // like every other UI colour.
        let swatch = crate::theme::display_color(window, packed);
        let approximation = if readout.approximate { "≈ " } else { "" };
        let hex = format!("{approximation}{}", pixel_probe::hex_string(readout.color));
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

    /// Build the readout chip when the picker is on and the pointer is on the
    /// image. `PickerState::begin_frame` clears the cached readout each frame,
    /// so only a painted chip leaves one behind.
    pub(super) fn render_picker(
        &self,
        viewport_size: Size<gpui_kit::Pixels>,
        origin: (f32, f32),
        display: (f32, f32),
        overlay: &OverlayInsets,
        window: &Window,
    ) -> Option<AnyElement> {
        if !self.picker.active {
            return None;
        }
        let pointer = self.viewer_pointer?;
        let view = (viewport_size.width.as_f32(), viewport_size.height.as_f32());
        image_point_at_pointer(pointer, view, origin, display, overlay)?;
        let readout = self.picker_readout(origin, display, pointer)?;
        self.picker.readout.set(Some(readout));
        let (left, top) = if self.loupe.active {
            let lens = lens_top_left(pointer, view, overlay);
            readout_origin_near_lens(lens, view, overlay)
        } else {
            readout_origin_near_pointer(pointer, view, overlay)
        };
        Some(Self::render_picker_chip(readout, window, left, top))
    }
}

/// Clipboard text for a readout: the bare sRGB hex for `c`, or the whole chip
/// line for Shift+C. The hex copy drops the `≈` marker because it is meant to
/// be pasted as a colour; the full line keeps it, like the chip.
fn copied_text(readout: &PickerReadout, full: bool) -> String {
    if full {
        pixel_probe::readout_text((readout.x, readout.y), readout.color, readout.approximate)
    } else {
        pixel_probe::hex_string(readout.color)
    }
}

/// Top-left corner of the chip when hung from the loupe lens at `lens`: centred
/// under the lens, flipped above it when the bottom edge is too close, and
/// kept inside the viewer's safe area.
fn readout_origin_near_lens(
    lens: (f32, f32),
    view: (f32, f32),
    overlay: &OverlayInsets,
) -> (f32, f32) {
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

/// Top-left corner of the chip when no lens is shown: centred just below the
/// pointer, flipped above it near the bottom edge, and kept inside the safe
/// area.
fn readout_origin_near_pointer(
    pointer: (f32, f32),
    view: (f32, f32),
    overlay: &OverlayInsets,
) -> (f32, f32) {
    let (pointer_x, pointer_y) = pointer;
    let (view_w, view_h) = view;
    let min_left = overlay.left.max(0.0) + READOUT_MARGIN;
    let max_left = (view_w - overlay.right - READOUT_WIDTH - READOUT_MARGIN).max(min_left);
    let left = (pointer_x - READOUT_WIDTH / 2.0).clamp(min_left, max_left);
    let max_top = (view_h - overlay.bottom - READOUT_HEIGHT - READOUT_MARGIN).max(READOUT_MARGIN);
    let below = pointer_y + POINTER_GAP;
    let top = if below <= max_top {
        below
    } else {
        (pointer_y - POINTER_GAP - READOUT_HEIGHT).clamp(READOUT_MARGIN, max_top)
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
        let (left, top) =
            readout_origin_near_lens((400.0, 200.0), (1000.0, 800.0), &overlay(0.0, 0.0, 0.0));
        assert_eq!(left, 400.0 + LOUPE_RADIUS - READOUT_WIDTH / 2.0);
        assert_eq!(top, 200.0 + LOUPE_RADIUS * 2.0 + READOUT_GAP);
    }

    #[test]
    fn readout_flips_above_the_lens_near_the_bottom_edge() {
        let view = (1000.0, 400.0);
        // Lens flush with the bottom edge: no room below.
        let lens_top = 400.0 - LOUPE_RADIUS * 2.0;
        let (_, top) = readout_origin_near_lens((400.0, lens_top), view, &overlay(0.0, 0.0, 0.0));
        assert_eq!(top, lens_top - READOUT_HEIGHT - READOUT_GAP);
    }

    #[test]
    fn readout_stays_inside_the_panels_and_window_edges() {
        // Beside the sidebar the chip shifts right instead of hiding under it.
        let (left, _) =
            readout_origin_near_lens((0.0, 100.0), (1000.0, 800.0), &overlay(260.0, 0.0, 0.0));
        assert_eq!(left, 260.0 + READOUT_MARGIN);
        // Beside the inspector the chip ends before the panel starts.
        let lens_left = 1000.0 - LOUPE_RADIUS * 2.0;
        let (left, _) = readout_origin_near_lens(
            (lens_left, 100.0),
            (1000.0, 800.0),
            &overlay(0.0, 236.0, 0.0),
        );
        assert!(left + READOUT_WIDTH <= 1000.0 - 236.0 - READOUT_MARGIN + f32::EPSILON);
        // With the quick bar reserved, the flipped chip clears it as well.
        let (_, top) =
            readout_origin_near_lens((400.0, 560.0), (1000.0, 700.0), &overlay(0.0, 0.0, 60.0));
        assert!(top + READOUT_HEIGHT <= 700.0 - 60.0 - READOUT_MARGIN + f32::EPSILON);
    }

    #[test]
    fn standalone_readout_floats_below_the_pointer_and_flips_near_the_bottom() {
        let view = (1000.0, 800.0);
        let (left, top) =
            readout_origin_near_pointer((500.0, 300.0), view, &overlay(0.0, 0.0, 0.0));
        assert_eq!(left, 500.0 - READOUT_WIDTH / 2.0);
        assert_eq!(top, 300.0 + POINTER_GAP);

        // Pointer close to the bottom edge: chip flips above the pointer.
        let (_, top) = readout_origin_near_pointer((500.0, 780.0), view, &overlay(0.0, 0.0, 0.0));
        assert_eq!(top, 780.0 - POINTER_GAP - READOUT_HEIGHT);

        // Near the side edges the chip stays inside the viewer's safe area.
        let (left, _) = readout_origin_near_pointer((10.0, 300.0), view, &overlay(260.0, 0.0, 0.0));
        assert_eq!(left, 260.0 + READOUT_MARGIN);
        let (left, _) =
            readout_origin_near_pointer((990.0, 300.0), view, &overlay(0.0, 236.0, 0.0));
        assert!(left + READOUT_WIDTH <= 1000.0 - 236.0 - READOUT_MARGIN + f32::EPSILON);
    }

    #[test]
    fn copied_text_is_clean_hex_or_the_line_shown_in_the_chip() {
        let readout = PickerReadout {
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
