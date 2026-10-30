//! Shared encoding/scaling for "Save Image As".
//!
//! The viewer works on BGRA `RenderImage`s; this module converts them to the
//! RGBA images the `image` encoders expect, applies the optional export scale,
//! and writes the requested format. All of it runs on a background executor.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

use image::{ImageFormat, RgbaImage};

pub const DEFAULT_JPEG_QUALITY: u8 = 92;

/// Formats offered by the export dialog, in display order.
pub const EXPORT_FORMATS: [ImageFormat; 3] =
    [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP];

#[derive(Clone, Copy, Debug)]
pub struct ExportOptions {
    pub format: ImageFormat,
    /// JPEG quality (1-100); ignored by the other formats.
    pub quality: u8,
    /// Percentage of the source size; 100 keeps the original pixels.
    pub scale_percent: u32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ImageFormat::Png,
            quality: DEFAULT_JPEG_QUALITY,
            scale_percent: 100,
        }
    }
}

pub fn format_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpg",
        ImageFormat::WebP => "webp",
        _ => "png",
    }
}

pub fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::WebP => "WebP",
        _ => "PNG",
    }
}

/// Replace (or add) the extension so it matches the chosen format. The native
/// save panel already filters by extension; this covers the GPUI fallback.
pub fn with_extension(path: &Path, format: ImageFormat) -> PathBuf {
    let mut path = path.to_path_buf();
    path.set_extension(format_extension(format));
    path
}

pub fn encode_rgba(rgba: &RgbaImage, options: ExportOptions) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    let encoded =
        match options.format {
            ImageFormat::Png => image::DynamicImage::ImageRgba8(rgba.clone())
                .write_to(&mut output, ImageFormat::Png),
            ImageFormat::Jpeg => {
                // JPEG has no alpha channel; convert instead of letting the encoder
                // guess what to do with the fourth component.
                let rgb = image::DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
                image::codecs::jpeg::JpegEncoder::new_with_quality(
                    &mut output,
                    options.quality.clamp(1, 100),
                )
                .encode_image(&rgb)
            }
            ImageFormat::WebP => image::DynamicImage::ImageRgba8(rgba.clone())
                .write_to(&mut output, ImageFormat::WebP),
            _ => return Err(crate::i18n::t("Unsupported image format.").to_string()),
        };
    encoded.map_err(|error| format!("could not encode image: {error}"))?;
    Ok(output.into_inner())
}

/// Scale by `percent`, keeping the aspect ratio. 100% returns a copy so callers
/// can treat both paths uniformly.
pub fn scale_rgba(rgba: &RgbaImage, percent: u32) -> RgbaImage {
    let percent = percent.clamp(10, 400);
    if percent == 100 {
        return rgba.clone();
    }
    let width = (rgba.width() as u64 * percent as u64 / 100).max(1) as u32;
    let height = (rgba.height() as u64 * percent as u64 / 100).max(1) as u32;
    image::imageops::resize(rgba, width, height, image::imageops::FilterType::Lanczos3)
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
        for format in EXPORT_FORMATS {
            let options = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            let bytes = encode_rgba(&sample(), options).expect("format should encode");
            let decoded =
                image::load_from_memory_with_format(&bytes, format).expect("bytes should decode");
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
    }

    #[test]
    fn rejects_unsupported_formats() {
        let options = ExportOptions {
            format: ImageFormat::Bmp,
            ..ExportOptions::default()
        };
        assert!(encode_rgba(&sample(), options).is_err());
    }

    #[test]
    fn extension_follows_the_format() {
        assert_eq!(
            with_extension(Path::new("a.backup"), ImageFormat::Png),
            PathBuf::from("a.png")
        );
        assert_eq!(
            with_extension(Path::new("a.png"), ImageFormat::Jpeg),
            PathBuf::from("a.jpg")
        );
        assert_eq!(
            with_extension(Path::new("a"), ImageFormat::WebP),
            PathBuf::from("a.webp")
        );
    }

    #[test]
    fn scaling_keeps_the_aspect_ratio() {
        let scaled = scale_rgba(&sample(), 200);
        assert_eq!(scaled.dimensions(), (6, 4));
        let scaled = scale_rgba(&sample(), 50);
        assert_eq!(scaled.dimensions(), (1, 1));
        let same = scale_rgba(&sample(), 100);
        assert_eq!(same.dimensions(), (3, 2));
    }
}
