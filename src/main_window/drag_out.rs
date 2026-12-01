//! Drag the current image out of the window as a real file drop.
//!
//! GPUI promotes an in-window drag to a platform drag once the pointer leaves
//! the window (`promote_external_drag_to_platform`). The platform half is
//! implemented on macOS and on Linux/Wayland; the Windows backend reports
//! `can_start_external_drag() == false`, so dragging out there is a no-op
//! rather than an error.
//!
//! The drag source is only attached while the image is fully visible inside
//! the viewport: once it is zoomed in, dragging means panning, and stealing
//! that gesture would break the more common interaction.

use super::*;
use gpui_kit::{Div, ExternalDragPayload, FileDragPaths, InteractiveElement, Render};

/// Value carried by the in-window drag. The external payload is derived from
/// it when the pointer leaves the window.
pub(super) struct DraggedImage {
    path: PathBuf,
    label: String,
}

/// Follows the pointer while the drag is in flight. A plain label rather than a
/// thumbnail: the image is already on screen, and decoding a second texture for
/// the cursor would cost a frame.
struct DragPreview {
    label: String,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(gpui_kit::rgba(0x000000CC))
            .text_size(px(12.))
            .text_color(rgb(0xFFFFFF))
            .child(self.label.clone())
    }
}

impl MainWindow {
    /// Attach the drag source to the image element.
    ///
    /// Returns the element unchanged when the image came from the clipboard, a
    /// URL or a crop preview: there is no file to hand to another application.
    pub(super) fn attach_image_drag(&self, mut element: Div) -> Div {
        let Some(path) = self.session.file_path().map(Path::to_path_buf) else {
            return element;
        };
        let label = self.session.title_text.to_string();
        // `Div` only exposes the builder form of these two through `Stateful`,
        // so go through its interactivity directly.
        element.interactivity().on_drag(
            DraggedImage { path, label },
            |value, _offset, _window, cx| {
                cx.new(|_| DragPreview {
                    label: value.label.clone(),
                })
            },
        );
        element
            .interactivity()
            .external_drag_payload::<DraggedImage>(|value, _, _| {
                Some(ExternalDragPayload::Files(FileDragPaths::new([(
                    value.path.clone(),
                    false,
                )])))
            });
        element
    }
}
