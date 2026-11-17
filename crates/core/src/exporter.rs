//! Shared encoding/scaling for "Save Image As".
//!
//! The viewer works on BGRA `RenderImage`s; this module converts them to the
//! RGBA images the `image` encoders expect, applies the optional export scale,
//! and writes the requested format. All of it runs on a background executor.

use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use image::{ExtendedColorType, ImageEncoder, ImageFormat, RgbaImage};

pub const DEFAULT_JPEG_QUALITY: u8 = 92;

/// Formats offered by the export dialog, in display order.
pub const EXPORT_FORMATS: [ImageFormat; 2] = [ImageFormat::Png, ImageFormat::Jpeg];

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: ImageFormat,
    /// JPEG quality (1-100); ignored by the other formats.
    pub quality: u8,
    /// Percentage of the source size; 100 keeps the original pixels.
    pub scale_percent: u32,
    /// ICC profile describing the pixel data, embedded when the format
    /// supports it. `None` leaves the file untagged (the sRGB working space).
    pub icc: Option<Vec<u8>>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ImageFormat::Png,
            quality: DEFAULT_JPEG_QUALITY,
            scale_percent: 100,
            icc: None,
        }
    }
}

pub fn format_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpg",
        _ => "png",
    }
}

pub fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "JPEG",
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
    let (width, height) = rgba.dimensions();
    let icc = options.icc.as_deref();
    let encoded = match options.format {
        ImageFormat::Png => {
            let mut encoder = image::codecs::png::PngEncoder::new(&mut output);
            embed_icc(&mut encoder, icc)?;
            encoder.write_image(rgba.as_raw(), width, height, ExtendedColorType::Rgba8)
        }
        ImageFormat::Jpeg => {
            // JPEG has no alpha channel; convert instead of letting the encoder
            // guess what to do with the fourth component.
            let rgb = image::DynamicImage::ImageRgba8(rgba.clone()).into_rgb8();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut output,
                options.quality.clamp(1, 100),
            );
            embed_icc(&mut encoder, icc)?;
            encoder.write_image(rgb.as_raw(), width, height, ExtendedColorType::Rgb8)
        }
        _ => return Err(crate::i18n::t("Unsupported image format.").to_string()),
    };
    encoded.map_err(|error| format!("could not encode image: {error}"))?;
    Ok(output.into_inner())
}

fn embed_icc(encoder: &mut impl ImageEncoder, icc: Option<&[u8]>) -> Result<(), String> {
    let Some(icc) = icc else {
        return Ok(());
    };
    encoder
        .set_icc_profile(icc.to_vec())
        .map_err(|error| format!("could not embed the color profile: {error}"))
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

/// Write `bytes` through a sibling temp file and rename it into place, so an
/// interrupted write can never truncate the file it replaces.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
    })?;
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let temp = directory.join(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // Keep the original's mode; File::create would otherwise reset it.
        if let Ok(metadata) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&temp, metadata.permissions());
        }
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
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
    fn embeds_the_supplied_color_profile() {
        use image::ImageDecoder as _;

        let icc = b"test-color-profile".to_vec();
        for format in EXPORT_FORMATS {
            let options = ExportOptions {
                format,
                icc: Some(icc.clone()),
                ..ExportOptions::default()
            };
            let bytes = encode_rgba(&sample(), options).expect("format should encode");
            let mut decoder = image::ImageReader::with_format(Cursor::new(&bytes), format)
                .into_decoder()
                .expect("bytes should decode");
            let embedded = decoder.icc_profile().expect("profile should be readable");
            assert_eq!(embedded.as_deref(), Some(icc.as_slice()), "{format:?}");
        }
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

    #[test]
    fn atomic_write_replaces_the_file_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-write-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image.png");
        std::fs::write(&path, b"old").unwrap();

        write_atomic(&path, b"new").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("image.png")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_failure_leaves_the_original_untouched() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-write-atomic-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("image.png");
        std::fs::write(&path, b"old").unwrap();

        // A directory in place of the temp file makes the rename fail.
        assert!(write_atomic(&path.join("child"), b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
