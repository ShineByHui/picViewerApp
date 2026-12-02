//! Drag the current image out of the window as a real file drop.
//!
//! GPUI promotes an in-window drag to a platform drag once the pointer leaves
//! the window (`promote_external_drag_to_platform`). The platform half is
//! implemented on macOS and on Linux/Wayland; the Windows backend reports
//! `can_start_external_drag() == false`, so `Platform::supports_file_drag_out()`
//! returns false there and the gesture is not offered at all — no drag source,
//! no badge, and the left button keeps its plain meaning.
//!
//! Three gestures share the left button, so the rule is explicit:
//!
//! * ⌘/Ctrl + drag moves the window (handled in `view.rs` before anything else)
//! * a drag while the image is zoomed in pans it (no drag source is attached)
//! * a drag while the whole image fits exports it once the pointer leaves
//!
//! While the drag stays inside the window, a small generic image badge follows
//! the pointer — the way Finder shows a file proxy. Once the pointer leaves,
//! the platform draws the real file icon and this badge is gone.

use super::*;
use gpui_kit::{
    Div, ExternalDragPayload, FileDragPaths, Render, Stateful, StatefulInteractiveElement,
};

/// Size of the badge that follows the pointer. Kept close to the glyph size so
/// the badge does not read as a mostly-transparent plate.
const PREVIEW_SIZE: f32 = 76.0;

/// Value carried by the in-window drag. The external payload is derived from
/// it when the pointer leaves the window.
pub(super) struct DraggedImage {
    path: PathBuf,
}

/// Follows the pointer while the drag is in flight.
struct DragPreview {
    /// Pointer offset inside the image element when the drag started. GPUI puts
    /// this element's origin at `mouse - offset`, so the badge has to shift
    /// back by the same amount to sit under the cursor.
    offset: Point<Pixels>,
    /// Hidden for ⌘/Ctrl + drag: that gesture moves the window, and GPUI starts
    /// a drag regardless of modifiers, so a visible badge there would flash on
    /// every window move.
    hidden: bool,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = self.hidden;
        let offset = self.offset;
        div().w(px(0.)).h(px(0.)).when(!hidden, |element| {
            // Centred on the cursor. This is the placement that reads correctly
            // on screen; shifting towards the pointer's lower right (the way
            // Finder does it) lands the badge far away from the cursor here,
            // because the preview root is already positioned by GPUI.
            let left = offset.x.as_f32() - PREVIEW_SIZE / 2.0;
            let top = offset.y.as_f32() - PREVIEW_SIZE / 2.0;
            element.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .size(px(PREVIEW_SIZE))
                    .rounded(px(12.))
                    // A dark scrim plus a pale glyph reads on both light and
                    // dark images without pulling attention away from the photo.
                    .bg(gpui_kit::rgba(0x00000066))
                    .border_1()
                    .border_color(gpui_kit::rgba(0xFFFFFF40))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::ui::widgets::icon(icons::IMAGE, 80.0, 0xFFFFFF)),
            )
        })
    }
}

/// Whether a drag on the image should export the file.
///
/// Only when the whole image fits: otherwise dragging pans, and stealing that
/// gesture would break the more common interaction.
///
/// The one-pixel slack matters: fit-to-window computes the display size by
/// dividing by the viewport, so the two can differ by a fraction and an exactly
/// fitting image would otherwise be judged "zoomed" and silently get no drag
/// source at all.
pub(super) fn can_drag_out(
    display_width: f32,
    display_height: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> bool {
    const SLACK: f32 = 1.0;
    display_width <= viewport_width + SLACK && display_height <= viewport_height + SLACK
}

impl MainWindow {
    /// Attach the drag source to the image element.
    ///
    /// Takes a `Stateful` element because `on_drag` only does something on an
    /// element that has an id: GPUI registers the mouse listeners through the
    /// element state `id()` creates. Calling `on_drag` on a plain `Div`
    /// compiles and then silently never fires.
    ///
    /// Returns the element unchanged when this platform cannot promote the drag
    /// (Windows: `can_start_external_drag()` is false), or when the image came
    /// from the clipboard, a URL or a crop preview: there is no file to hand to
    /// another application, and a badge that never becomes a drop would only
    /// promise a gesture the backend silently ignores.
    pub(super) fn attach_image_drag(&self, element: Stateful<Div>) -> Stateful<Div> {
        if !crate::platform::current().supports_file_drag_out() {
            return element;
        }
        let Some(path) = self.session.file_path().map(Path::to_path_buf) else {
            return element;
        };
        element
            .on_drag(DraggedImage { path }, |_value, offset, window, cx| {
                let modifiers = window.modifiers();
                let hidden = modifiers.platform || modifiers.control;
                cx.new(|_| DragPreview { offset, hidden })
            })
            .external_drag_payload::<DraggedImage>(|value, _, _| {
                crate::log_debug!(
                    "external drag payload requested for {}",
                    value.path.display()
                );
                Some(ExternalDragPayload::Files(FileDragPaths::new([(
                    value.path.clone(),
                    false,
                )])))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::can_drag_out;

    #[test]
    fn a_fully_visible_image_can_be_dragged_out() {
        assert!(can_drag_out(400.0, 300.0, 800.0, 600.0));
        // Exactly filling the viewport still counts as fully visible.
        assert!(can_drag_out(800.0, 600.0, 800.0, 600.0));
        // Fit-to-window rounding can leave the display a fraction too large.
        assert!(can_drag_out(800.5, 600.4, 800.0, 600.0));
    }

    #[test]
    fn a_zoomed_image_pans_instead() {
        // Wider than the viewport beyond the rounding slack: keep panning.
        assert!(!can_drag_out(802.0, 600.0, 800.0, 600.0));
        // Taller than the viewport beyond the rounding slack.
        assert!(!can_drag_out(800.0, 602.0, 800.0, 600.0));
    }
}
