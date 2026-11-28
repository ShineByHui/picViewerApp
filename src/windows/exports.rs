//! Background "Save Image As" writer.

use super::*;

use crate::{exporter::ExportOptions, image_document::ImageDocument};

/// Callback run on the UI thread once an export has been written to disk,
/// with the final path (the extension is chosen at write time).
pub type ExportCompletion = Box<dyn FnOnce(&mut App, &std::path::Path)>;

/// Pixels and profile to encode for an export.
///
/// The working-space pixels are what the viewer shows, but exporting them is
/// destructive for a wide-gamut source: everything outside the working space
/// was already clipped during decode, so no choice of tag brings it back.
///
/// A still image whose file carries an RGB profile is re-decoded without the
/// ICC transform and the rotation is replayed, so the encoded values match the
/// source and travel with the source profile. That includes sRGB and untagged
/// files: on macOS the working space is P3, so exporting the working-space
/// pixels would silently turn an sRGB file into a P3 one. Everything else falls
/// back to the working space: grayscale/CMYK profiles (the decode already
/// produced RGB, so the old profile no longer describes the bytes), animated
/// images (replaying every frame costs more than the export itself), in-memory
/// sources and any decode failure.
fn export_pixels(
    document: &ImageDocument,
    frame: usize,
    rotation: u16,
    scale_percent: u32,
) -> Result<(image::RgbaImage, Option<Vec<u8>>), String> {
    if !document.is_animated()
        && let Some(path) = document.origin.file_path()
        && let Some((rgba, icc)) = source_space_pixels(path, rotation, scale_percent)
    {
        return Ok((rgba, icc));
    }
    let document = document
        .full_resolution(rotation)
        .map_err(|error| error.to_string())?;
    let rgba = document
        .frame_rgba(frame)
        .ok_or_else(|| crate::i18n::t("Could not read the current image.").to_string())?;
    let rgba = crate::exporter::scale_rgba(&rgba, scale_percent);
    Ok((rgba, crate::image_document::working_space_icc()))
}

/// Re-decode `path` untouched and replay the rotation, returning the encoded
/// values together with the profile that describes them.
///
/// `None` means there is nothing to preserve; the caller keeps the
/// working-space pixels it already has.
fn source_space_pixels(
    path: &std::path::Path,
    rotation: u16,
    scale_percent: u32,
) -> Option<(image::RgbaImage, Option<Vec<u8>>)> {
    let icc = crate::image_document::embedded_profile(path);
    // Grayscale/CMYK sources are decoded into RGB, so their profile no longer
    // describes the bytes; nothing about the source encoding can be kept.
    if !crate::image_document::can_preserve_source_space(icc.as_deref()) {
        return None;
    }
    // An sRGB or untagged file only needs the extra decode when the working
    // space is wider than sRGB (macOS). Elsewhere the working-space pixels
    // already are the source values, and re-decoding would only cost time.
    let source_is_srgb = icc
        .as_deref()
        .is_none_or(crate::image_document::is_srgb_profile);
    if source_is_srgb && crate::image_document::working_profile().name == "sRGB" {
        return None;
    }
    let document = ImageDocument::load_source_space(path).ok()?;
    let document = document.rotated(rotation).ok()?;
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
    rotation: u16,
    inherit_metadata_from: Option<PathBuf>,
    after_export: Option<ExportCompletion>,
) {
    let path = crate::exporter::with_extension(&path, options.format);
    let saved_path = path.clone();
    let task = cx.background_executor().spawn(async move {
        // Probe on the worker: a network share can stall on `exists`.
        let target_existed = path.exists();
        let (rgba, icc) = export_pixels(&document, frame, rotation, options.scale_percent)?;
        // The dialog passes the working-space profile as a fallback; the pixels
        // above may instead be the source's own encoding.
        options.icc = icc;
        let bytes = crate::exporter::encode_rgba(&rgba, options)?;
        crate::exporter::write_atomic(&path, &bytes)
            .map_err(|error| crate::i18n::tf("Could not save image: {}", &[&error.to_string()]))?;
        // A brand-new file has no metadata of its own; inherit the source's
        // tags/ACL. Replacing an existing file already keeps that file's own.
        if !target_existed && let Some(source) = inherit_metadata_from {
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
