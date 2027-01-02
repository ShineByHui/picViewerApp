//! Background "Save Image As" writer.

use super::dialogs::open_alert;
use gpui_kit::App;
use std::path::PathBuf;

use crate::{
    exporter::ExportOptions,
    image_document::{CropArea, ImageDocument, ImageOrientation},
};

/// Callback run on the UI thread once an export has been written to disk,
/// with the final path (the extension is chosen at write time).
pub type ExportCompletion = Box<dyn FnOnce(&mut App, &std::path::Path)>;

/// How a clean source-file decode maps onto the exported image.
///
/// `orientation` is the viewer orientation baked into the displayed document;
/// `crop` is the selection rectangle in those oriented pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct SourceReplay {
    pub orientation: ImageOrientation,
    pub crop: Option<CropArea>,
}

/// Pixels and profile to encode for an export.
///
/// The working-space pixels are what the viewer shows, but exporting them is
/// destructive for a wide-gamut source: everything outside the working space
/// was already clipped during decode, so no choice of tag brings it back.
///
/// A still image whose encoding can be preserved is re-decoded untouched and
/// rotated (the policy lives in `image_document::load_preserved_source`), so
/// the encoded values match the source and travel with its own profile.
/// Everything else falls back to the working space: animated images (replaying
/// every frame costs more than the export itself), in-memory sources and any
/// decode failure.
fn export_pixels(
    document: &ImageDocument,
    frame: usize,
    scale_percent: u32,
    replay: SourceReplay,
) -> Result<(image::RgbaImage, Option<Vec<u8>>), String> {
    if !document.is_animated()
        && let Some(path) = document.origin.file_path()
        && let Some((rgba, icc)) = source_space_pixels(path, replay, scale_percent)
    {
        return Ok((rgba, icc));
    }
    let document = document
        .full_resolution(replay.orientation)
        .map_err(|error| error.to_string())?;
    let rgba = document
        .frame_rgba(frame)
        .ok_or_else(|| crate::i18n::t("Could not read the current image.").to_string())?;
    let rgba = crate::exporter::scale_rgba(&rgba, scale_percent);
    Ok((rgba, crate::image_document::working_space_icc()))
}

/// Re-decode `path` untouched, replay the source orientation and crop, scale,
/// and return the encoded values together with the profile that describes them.
///
/// `None` means there is nothing to preserve; the caller keeps the
/// working-space pixels it already has.
fn source_space_pixels(
    path: &std::path::Path,
    replay: SourceReplay,
    scale_percent: u32,
) -> Option<(image::RgbaImage, Option<Vec<u8>>)> {
    let (mut document, icc) =
        crate::image_document::load_preserved_source(path, replay.orientation)?;
    if let Some(area) = replay.crop {
        document = document.cropped(area).ok()?;
    }
    let rgba = document.frame_rgba(0)?;
    Some((crate::exporter::scale_rgba(&rgba, scale_percent), icc))
}

/// Encode (and optionally scale) the current frame, then write it to `path`.
#[allow(clippy::too_many_arguments)]
pub fn start_export(
    cx: &mut App,
    document: ImageDocument,
    frame: usize,
    path: PathBuf,
    mut options: ExportOptions,
    source_replay: SourceReplay,
    inherit_metadata_from: Option<PathBuf>,
    after_export: Option<ExportCompletion>,
) {
    let path = crate::exporter::with_extension(&path, options.format);
    let saved_path = path.clone();
    let sanitize_exif = options.sanitize_exif;
    let task = cx.background_executor().spawn(async move {
        // Probe on the worker: a network share can stall on `exists`.
        let target_existed = path.exists();
        let (rgba, icc) = export_pixels(&document, frame, options.scale_percent, source_replay)?;
        // The dialog passes the working-space profile as a fallback; the pixels
        // above may instead be the source's own encoding.
        options.icc = icc;
        // The caller decides whether EXIF travels with the pixels (the export
        // dialog's checkbox, on unless the user turns it off).
        let bytes = crate::exporter::encode_rgba(&rgba, options)?;
        crate::exporter::write_atomic(&path, &bytes)
            .map_err(|error| crate::i18n::tf("Could not save image: {}", &[&error.to_string()]))?;
        // A brand-new file has no metadata of its own; inherit the source's
        // tags/ACL. Replacing an existing file already keeps that file's own.
        // A sanitized sharing copy does not inherit them: xattrs can carry
        // Finder tags, quarantine provenance or where-from URLs.
        if !target_existed
            && !sanitize_exif
            && let Some(source) = inherit_metadata_from
        {
            crate::exporter::copy_file_metadata(&source, &path);
        }
        Ok::<(), String>(())
    });
    cx.spawn(async move |cx| match task.await {
        Ok(()) => {
            if let Some(after_export) = after_export {
                cx.update(|cx| after_export(cx, &saved_path));
            }
        }
        Err(error) => {
            cx.update(|cx| open_alert(cx, error));
        }
    })
    .detach();
}
