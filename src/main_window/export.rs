//! Save the current image (or animation frame) as a new file.

use std::{io::Cursor, path::Path};

use image::{ImageFormat, RgbaImage};

use super::*;

/// Formats offered by "Save Image As...". PNG keeps transparency, JPEG gets a
/// separate RGB copy because its encoder rejects alpha, WebP is lossless.
const JPEG_QUALITY: u8 = 92;

impl MainWindow {
    pub(super) fn save_image_as(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        let directory = crate::windows::dialog_directory(cx, self.session.image_path.as_deref());
        let stem = self
            .session
            .image_path
            .as_ref()
            .and_then(|path| path.file_stem().and_then(|stem| stem.to_str()))
            .unwrap_or("image");
        let suggested = format!("{stem}.png");
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |_this, cx| match receiver.await {
            Ok(Ok(Some(path))) => {
                cx.update(|cx| crate::windows::remember_dialog_directory(cx, &path));
                // Reading a lazily decoded frame and encoding a full-size image
                // both take long enough to be visible on the UI thread.
                let task = cx.background_executor().spawn(async move {
                    let format = export_format(&path)?;
                    let rgba = document.frame_rgba(frame).ok_or_else(|| {
                        crate::i18n::t("Could not read the current image.").to_string()
                    })?;
                    let bytes = encode_image(&rgba, format)?;
                    std::fs::write(&path, bytes).map_err(|error| {
                        crate::i18n::tf("Could not save image: {}", &[&error.to_string()])
                    })
                });
                if let Err(error) = task.await {
                    cx.update(|cx| crate::windows::open_alert(cx, error));
                }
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

/// Pick the encoder from the extension the user typed in the save dialog.
fn export_format(path: &Path) -> Result<ImageFormat, String> {
    let format = ImageFormat::from_path(path).map_err(|_| unsupported_format(path))?;
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP => Ok(format),
        _ => Err(unsupported_format(path)),
    }
}

fn unsupported_format(path: &Path) -> String {
    crate::i18n::tf(
        "Unsupported image format: {}. Use .png, .jpg or .webp.",
        &[&path.display().to_string()],
    )
}

fn encode_image(rgba: &RgbaImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    let encoded =
        match format {
            ImageFormat::Png => image::DynamicImage::ImageRgba8(rgba.clone())
                .write_to(&mut output, ImageFormat::Png),
            ImageFormat::Jpeg => {
                let rgb = image::DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, JPEG_QUALITY)
                    .encode_image(&rgb)
            }
            ImageFormat::WebP => image::DynamicImage::ImageRgba8(rgba.clone())
                .write_to(&mut output, ImageFormat::WebP),
            _ => return Err(crate::i18n::t("Unsupported image format.").to_string()),
        };
    encoded.map_err(|error| format!("could not encode image: {error}"))?;
    Ok(output.into_inner())
}

impl MainWindow {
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
        match crate::platform::current().pick_save_path(&directory, &suggested, &["png"]) {
            crate::platform::Picked::Selected(path) => {
                crate::windows::remember_dialog_directory(cx, &path);
                save_frame_to(document, frame, path, cx);
                return;
            }
            crate::platform::Picked::Cancelled => return,
            crate::platform::Picked::Unsupported => {}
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

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn sample() -> RgbaImage {
        RgbaImage::from_pixel(3, 2, Rgba([10, 20, 30, 255]))
    }

    #[test]
    fn encodes_supported_formats() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let bytes = encode_image(&sample(), format).expect("format should encode");
            let decoded =
                image::load_from_memory_with_format(&bytes, format).expect("bytes should decode");
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
    }

    #[test]
    fn rejects_unsupported_formats() {
        assert!(encode_image(&sample(), ImageFormat::Bmp).is_err());
        assert!(export_format(Path::new("image.bmp")).is_err());
        assert!(export_format(Path::new("image")).is_err());
    }

    #[test]
    fn export_format_follows_the_extension() {
        assert_eq!(export_format(Path::new("a.png")).unwrap(), ImageFormat::Png);
        assert_eq!(
            export_format(Path::new("a.JPG")).unwrap(),
            ImageFormat::Jpeg
        );
        assert_eq!(
            export_format(Path::new("a.webp")).unwrap(),
            ImageFormat::WebP
        );
    }
}
