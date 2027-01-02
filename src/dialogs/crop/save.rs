use super::{CropPhase, CropWindow};
use gpui_kit::{Context, Window};
use std::path::PathBuf;

/// Formats whose overwrite path re-encodes in-place. WebP is excluded: the
/// `image` crate only has a lossless encoder, which can balloon a lossy source.
pub(super) fn overwrite_format(path: &std::path::Path) -> Option<image::ImageFormat> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(image::ImageFormat::Png),
        "jpg" | "jpeg" => Some(image::ImageFormat::Jpeg),
        _ => None,
    }
}

/// Whether the file on disk still matches what was decoded when it was opened.
pub(super) fn disk_changed(
    metadata: Option<&std::fs::Metadata>,
    size: u64,
    modified: Option<std::time::SystemTime>,
) -> bool {
    !metadata.is_some_and(|metadata| metadata.len() == size && metadata.modified().ok() == modified)
}

/// Failure of the background encode/prepare step, split so the UI can show a
/// translated message for the common case.
enum OverwriteError {
    ReadOnly,
    CropUnreadable,
    Encode(String),
}

/// Re-cut the crop from a decode that skipped the ICC transform.
///
/// The review document holds pixels in the window working space (sRGB on
/// Windows/Linux, Display P3 on macOS). Writing those back would retag the file
/// and, on a wide-gamut source, clip everything outside the working space. This
/// re-decodes the file untouched and replays the same orientation and crop
/// rectangle, so the encoded values stay as the original.
///
/// Returns `None` when there is nothing to preserve (the policy lives in
/// `image_document::load_preserved_source`), when the crop rectangle is
/// unknown, or when the re-decode fails; the caller then falls back to the
/// working-space pixels it already holds.
fn source_space_crop(
    path: &std::path::Path,
    orientation: crate::image_document::ImageOrientation,
    area: Option<crate::image_document::CropArea>,
) -> Option<(image::RgbaImage, Option<Vec<u8>>)> {
    // Check the rectangle first: an unknown selection must not pay for a
    // second decode.
    let area = area?;
    let (document, icc) = crate::image_document::load_preserved_source(path, orientation)?;
    Some((document.cropped(area).ok()?.frame_rgba(0)?, icc))
}

impl CropWindow {
    pub(super) fn save_review_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.phase.is_review() {
            return;
        }
        let document = self.document.clone();
        let source = self.base_document.origin.file_path().map(PathBuf::from);
        let main = self.main.clone();
        let handle = window.window_handle();
        // Focused Save As exports the cropped document; a source-space re-decode
        // must replay the same orientation and selection rectangle.
        let source_replay = crate::windows::SourceReplay {
            orientation: self.orientation,
            crop: self.applied_area,
        };
        // Keep the review on screen until the export actually succeeds; a
        // cancelled or failed dialog leaves the user right where they were.
        crate::windows::open_export_window(
            cx,
            document,
            source,
            0,
            source_replay,
            Some("-cropped"),
            Some(Box::new(
                move |cx: &mut gpui_kit::App, saved: &std::path::Path| {
                    let _ =
                        handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
                    crate::windows::set_crop_active(cx, false);
                    if let Some(main) = main.upgrade() {
                        main.update(cx, |main, cx| main.open_baked_crop(saved.to_path_buf(), cx));
                    }
                },
            )),
        );
        cx.notify();
    }

    pub(super) fn overwrite_path(&self) -> Option<(PathBuf, image::ImageFormat)> {
        let path = self.base_document.origin.file_path()?.to_path_buf();
        let format = overwrite_format(&path)?;
        Some((path, format))
    }

    pub(super) fn overwrite_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != CropPhase::Review {
            return;
        }
        let Some((path, format)) = self.overwrite_path() else {
            return;
        };
        let document = self.document.clone();
        let area = self.applied_area;
        let orientation = self.orientation;
        let handle = window.window_handle();
        // Encode first so the confirmation can show the real resulting size.
        let working_icc = crate::image_document::working_space_icc();
        let quality = crate::app_state::state(cx)
            .prefs
            .export_jpeg_quality
            .clamp(1, 100);
        // Freeze the session identity at click time: the reused window may be
        // reset for another image before the encode finishes.
        let main = self.main.clone();
        let expected_size = self.base_document.meta.file_size;
        let expected_modified = self.base_document.meta.modified;
        let exif = self.base_document.meta.exif.clone();
        self.overwrite_generation = self.overwrite_generation.wrapping_add(1);
        let generation = self.overwrite_generation;
        self.phase = CropPhase::PreparingOverwrite;
        cx.notify();
        let encode_task = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                // One stat covers the read-only check, the old size and the
                // "changed on disk" test; network shares can block here.
                let metadata = std::fs::metadata(&path).ok();
                if metadata
                    .as_ref()
                    .is_some_and(|metadata| metadata.permissions().readonly())
                {
                    return Err(OverwriteError::ReadOnly);
                }
                let original_size = metadata.as_ref().map(|metadata| metadata.len());
                let changed_on_disk =
                    disk_changed(metadata.as_ref(), expected_size, expected_modified);
                let is_symlink = std::fs::symlink_metadata(&path)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false);
                let (rgba, icc) = match source_space_crop(&path, orientation, area) {
                    Some((rgba, icc)) => (rgba, icc),
                    None => (
                        document
                            .frame_rgba(0)
                            .ok_or(OverwriteError::CropUnreadable)?,
                        working_icc,
                    ),
                };
                let bytes = crate::exporter::encode_rgba(
                    &rgba,
                    crate::exporter::ExportOptions {
                        format,
                        quality,
                        scale_percent: 100,
                        icc,
                        exif,
                        // Overwriting the source in place keeps its metadata
                        // intact; sharing sanitization is a Save As choice.
                        sanitize_exif: false,
                    },
                )
                .map_err(OverwriteError::Encode)?;
                Ok::<_, OverwriteError>((bytes, original_size, changed_on_disk, is_symlink))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = encode_task.await;
            // Windows/Linux destroy the window on close; do not pop a dialog
            // that has nowhere to appear.
            if handle.update(cx, |_, _, _| ()).is_err() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if this.overwrite_generation != generation {
                    return;
                }
                this.phase = CropPhase::Review;
                cx.notify();
                let (bytes, original_size, changed_on_disk, is_symlink) = match result {
                    Ok(encoded) => encoded,
                    Err(OverwriteError::ReadOnly) => {
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("The file is read-only.").to_string(),
                        );
                        return;
                    }
                    Err(OverwriteError::CropUnreadable) => {
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("Could not read the cropped image.").to_string(),
                        );
                        return;
                    }
                    Err(OverwriteError::Encode(detail)) => {
                        crate::log_debug!("crop overwrite encode failed: {detail}");
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("Could not encode the image.").to_string(),
                        );
                        return;
                    }
                };
                let new_size = bytes.len() as u64;
                let jpeg_quality = (format == image::ImageFormat::Jpeg).then_some(quality);
                crate::windows::open_overwrite_confirmation(
                    cx,
                    path.clone(),
                    original_size,
                    new_size,
                    jpeg_quality,
                    changed_on_disk,
                    is_symlink,
                    move |cx| {
                        // Hide before the write starts so the review toolbar
                        // cannot start a second overwrite while this one runs.
                        crate::windows::set_crop_active(cx, false);
                        let _ = handle
                            .update(cx, |_, window, _| crate::ui::window::hide_window(window));
                        let target = path.clone();
                        let adopt = path.clone();
                        let write_task = cx.background_executor().spawn(async move {
                            crate::exporter::write_atomic(&target, &bytes).map_err(|error| {
                                crate::i18n::tf("Could not save image: {}", &[&error.to_string()])
                            })
                        });
                        cx.spawn(async move |cx| {
                            let result = write_task.await;
                            cx.update(|cx| match result {
                                Ok(()) => {
                                    if let Some(main) = main.upgrade() {
                                        main.update(cx, |main, cx| main.open_baked_crop(adopt, cx));
                                    }
                                }
                                Err(error) => {
                                    let _ = handle.update(cx, |_, window, _| {
                                        crate::ui::window::show_window(window)
                                    });
                                    crate::windows::open_alert(cx, error);
                                }
                            });
                        })
                        .detach();
                    },
                );
            });
        })
        .detach();
    }
}
