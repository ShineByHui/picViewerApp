//! Background "Save Image As" writer.

use super::*;

use crate::{exporter::ExportOptions, image_document::ImageDocument};

/// Callback run on the UI thread once an export has been written to disk,
/// with the final path (the extension is chosen at write time).
pub type ExportCompletion = Box<dyn FnOnce(&mut App, &std::path::Path)>;

/// Encode (and optionally scale) the current frame, then write it to `path`.
pub fn start_export(
    cx: &mut App,
    document: ImageDocument,
    frame: usize,
    path: PathBuf,
    options: ExportOptions,
    rotation: u16,
    after_export: Option<ExportCompletion>,
) {
    let path = crate::exporter::with_extension(&path, options.format);
    let saved_path = path.clone();
    let task = cx.background_executor().spawn(async move {
        let document = document
            .full_resolution(rotation)
            .map_err(|error| error.to_string())?;
        let rgba = document
            .frame_rgba(frame)
            .ok_or_else(|| crate::i18n::t("Could not read the current image.").to_string())?;
        let rgba = if options.scale_percent == 100 {
            rgba
        } else {
            crate::exporter::scale_rgba(&rgba, options.scale_percent)
        };
        let bytes = crate::exporter::encode_rgba(&rgba, options)?;
        crate::exporter::write_atomic(&path, &bytes)
            .map_err(|error| crate::i18n::tf("Could not save image: {}", &[&error.to_string()]))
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
