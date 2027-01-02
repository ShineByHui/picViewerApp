//! "Save Image As" entry point and animation frame export.

use super::MainWindow;
use crate::action_scope::ActionClass;
use crate::image_document::{ImageDocument, ImageOrientation};
use gpui_kit::Context;
use std::path::{Path, PathBuf};

impl MainWindow {
    /// Open the export options dialog; encoding happens after the user picks a
    /// path (see `windows::start_export`).
    pub(super) fn save_image_as(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        crate::windows::open_export_window(
            cx,
            document,
            self.session.file_path_owned(),
            frame,
            crate::windows::SourceReplay {
                orientation: self.session.orientation,
                crop: None,
            },
            None,
            None,
        );
    }

    pub(super) fn save_frame_as(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        let Some(document) = self.session.document.clone() else {
            self.show_unavailable_toast(cx);
            return;
        };
        if self.commands.blocked() || !document.is_animated() {
            self.show_unavailable_toast(cx);
            return;
        }
        let frame = self.playback.animation_frame % document.meta.frames.max(1) as usize;
        let orientation = self.session.orientation;
        let directory = crate::windows::save_dialog_directory(cx);
        let stem = self
            .session
            .display_name()
            .and_then(|name| Path::new(name).file_stem().and_then(|stem| stem.to_str()))
            .unwrap_or("frame");
        let suggested = format!("{stem}-{frame}.png");
        if let Some(receiver) =
            crate::platform::current().pick_save_path(&directory, &suggested, &["png"])
        {
            cx.spawn(async move |_this, cx| {
                if let Ok(Some(path)) = receiver.await {
                    cx.update(|cx| {
                        crate::windows::remember_dialog_directory(cx, &path);
                        save_frame_to(document, frame, path, orientation, cx);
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
                    save_frame_to(document, frame, path, orientation, cx);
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
pub(super) fn save_frame_to(
    document: ImageDocument,
    frame: usize,
    path: PathBuf,
    orientation: ImageOrientation,
    cx: &mut gpui_kit::App,
) {
    let task = cx.background_executor().spawn(async move {
        let exif = document.meta.exif.clone();
        let document = document
            .full_resolution(orientation)
            .map_err(|error| error.to_string())?;
        // Same encoder and colour tagging as "Save Image As": the frame is in
        // the working space (Display P3 on macOS), so a bare PNG would be read
        // as sRGB by the receiving application.
        let rgba = document
            .frame_rgba(frame)
            .ok_or_else(|| crate::i18n::t("Could not encode the current frame.").to_string())?;
        let bytes = crate::exporter::encode_rgba(
            &rgba,
            crate::exporter::ExportOptions {
                format: image::ImageFormat::Png,
                icc: crate::image_document::working_space_icc(),
                exif,
                ..Default::default()
            },
        )
        .map_err(|error| crate::i18n::tf("Could not save frame: {}", &[error.as_str()]))?;
        // Write through a temp file so an interrupted save cannot truncate an
        // existing file with the same name.
        crate::exporter::write_atomic(&path, &bytes)
            .map_err(|error| crate::i18n::tf("Could not save frame: {}", &[&error.to_string()]))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = task.await {
            cx.update(|cx| crate::windows::open_alert(cx, error));
        }
    })
    .detach();
}
