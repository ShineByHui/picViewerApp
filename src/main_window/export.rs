//! "Save Image As" entry point and animation frame export.

use super::*;

impl MainWindow {
    /// Open the export options dialog; encoding happens after the user picks a
    /// path (see `windows::start_export`).
    pub(super) fn save_image_as(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        crate::windows::open_export_window(cx, document, self.session.image_path.clone(), frame);
    }

    pub(super) fn save_frame_as(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        if !document.is_animated() {
            return;
        }
        let frame = self.playback.animation_frame % document.meta.frames.max(1) as usize;
        let directory = crate::windows::dialog_directory(cx, self.session.image_path.as_deref());
        let stem = self
            .session
            .image_path
            .as_ref()
            .and_then(|path| path.file_stem().and_then(|stem| stem.to_str()))
            .unwrap_or("frame");
        let suggested = format!("{stem}-{frame}.png");
        if let Some(receiver) =
            crate::platform::current().pick_save_path(&directory, &suggested, &["png"])
        {
            cx.spawn(async move |_this, cx| {
                if let Ok(Some(path)) = receiver.await {
                    cx.update(|cx| {
                        crate::windows::remember_dialog_directory(cx, &path);
                        save_frame_to(document, frame, path, cx);
                    });
                }
            })
            .detach();
            return;
        }
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |_this, cx| match receiver.await {
            Ok(Ok(Some(path))) => {
                cx.update(|cx| {
                    crate::windows::remember_dialog_directory(cx, &path);
                    save_frame_to(document, frame, path, cx);
                });
            }
            Ok(Err(error)) => {
                cx.update(|cx| {
                    crate::windows::open_alert(
                        cx,
                        crate::i18n::tf("Could not open save dialog: {}", &[&error.to_string()]),
                    );
                });
            }
            _ => {}
        })
        .detach();
    }
}

/// Encode and write one animation frame without blocking the UI thread.
fn save_frame_to(document: ImageDocument, frame: usize, path: PathBuf, cx: &mut gpui_kit::App) {
    let task = cx.background_executor().spawn(async move {
        let Some(png) = document.frame_png_bytes(frame) else {
            return Err("Could not encode the current frame.".to_string());
        };
        std::fs::write(&path, png)
            .map_err(|error| crate::i18n::tf("Could not save frame: {}", &[&error.to_string()]))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = task.await {
            cx.update(|cx| crate::windows::open_alert(cx, error));
        }
    })
    .detach();
}
