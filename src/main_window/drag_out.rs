//! Drag the current image out of the window as a real file drop.
//!
//! GPUI promotes an in-window drag to a platform drag once the pointer leaves
//! the window (`promote_external_drag_to_platform`). The platform half is
//! implemented on macOS and on Linux/Wayland; the Windows backend reports
//! `can_start_external_drag() == false`, so dragging out there is a no-op
//! rather than an error.
//!
//! Three gestures share the left button, so the rule is explicit:
//!
//! * ⌘/Ctrl + drag moves the window (handled in `view.rs` before anything else)
//! * a drag while the image is zoomed in pans it (no drag source is attached)
//! * a drag while the whole image fits exports it once the pointer leaves
//!
//! The drag preview is deliberately invisible. GPUI starts an in-window drag as
//! soon as the pointer moves and does not look at modifiers, so a visible
//! preview would flash on every window-move and on every no-op drag. Once the
//! pointer leaves the window the platform draws the real file icon.

use super::*;
use gpui_kit::{
    Div, ExternalDragPayload, FileDragPaths, Render, Stateful, StatefulInteractiveElement,
};

/// Value carried by the in-window drag. The external payload is derived from
/// it when the pointer leaves the window.
pub(super) struct DraggedImage {
    path: PathBuf,
}

/// Invisible drag preview; see the module comment.
struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size(px(0.))
    }
}

/// Whether a drag on the image should export the file.
///
/// Only when the whole image fits: otherwise dragging pans, and stealing that
/// gesture would break the more common interaction.
pub(super) fn can_drag_out(
    display_width: f32,
    display_height: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> bool {
    display_width <= viewport_width && display_height <= viewport_height
}

impl MainWindow {
    /// Attach the drag source to the image element.
    ///
    /// Takes a `Stateful` element because `on_drag` only does something on an
    /// element that has an id: GPUI registers the mouse listeners through the
    /// element state that `id()` creates. Calling `on_drag` on a plain `Div`
    /// compiles and then silently never fires.
    ///
    /// Returns the element unchanged when the image came from the clipboard, a
    /// URL or a crop preview: there is no file to hand to another application.
    pub(super) fn attach_image_drag(&self, element: Stateful<Div>) -> Stateful<Div> {
        let Some(path) = self.session.file_path().map(Path::to_path_buf) else {
            return element;
        };
        element
            .on_drag(DraggedImage { path }, |_value, _offset, _window, cx| {
                cx.new(|_| DragPreview)
            })
            .external_drag_payload::<DraggedImage>(|value, _, _| {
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
    }

    #[test]
    fn a_zoomed_image_pans_instead() {
        // Wider than the viewport: dragging must keep panning.
        assert!(!can_drag_out(801.0, 600.0, 800.0, 600.0));
        // Taller than the viewport.
        assert!(!can_drag_out(800.0, 601.0, 800.0, 600.0));
    }
}
