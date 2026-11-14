//! Decode size limits and the large-still proxy path.
//!
//! Stills above the adaptive proxy budget are downscaled for display (JPEG via
//! reduced DCT scaling, other formats after decoding); the full resolution is
//! reloaded when the user zooms in far enough to need it. The single-decode
//! limit scales with physical memory, bounded like qView's Qt allocation
//! ceiling.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, metadata::Orientation};

use super::DecodedFrame;
use crate::errors::ImageError;

/// qView sets Qt's allocation limit to 8192 MiB. Use the same ceiling for a
/// single decoded frame; animated frames are checked after decoding as well.
/// A single decode may use at most a quarter of physical memory, bounded on
/// both ends. Platforms that do not expose their memory fall back to 2 GiB.
pub(super) fn max_decoded_bytes() -> u64 {
    decode_cap(crate::platform::current().total_memory())
}

fn decode_cap(total: Option<u64>) -> u64 {
    const FLOOR: u64 = 512 * 1024 * 1024;
    const CEILING: u64 = 4 * 1024 * 1024 * 1024;
    const DEFAULT: u64 = 2 * 1024 * 1024 * 1024;
    match total {
        Some(total) => (total / 4).clamp(FLOOR, CEILING),
        None => DEFAULT,
    }
}

pub(super) fn decode_limit_error(width: u32, height: u32, limit: u64) -> ImageError {
    format!(
        "image is too large to decode safely ({}x{}, limit {} MiB)",
        width,
        height,
        limit / (1024 * 1024)
    )
    .into()
}

/// Whether a scaled-decode proxy path (JPEG DCT, PNG row streaming) may run
/// before enforcing the full-decode limit. The fallback path re-checks the
/// limit if scaling is unavailable.
pub(super) fn scaled_proxy_skips_limit(allow_proxy: bool, format: ImageFormat) -> bool {
    allow_proxy && matches!(format, ImageFormat::Jpeg | ImageFormat::Png)
}

/// Static stills above this many pixels are downscaled to
/// the adaptive proxy budget for display; the full resolution is reloaded when
/// the user zooms in far enough to need it.
static PROXY_BUDGET_OVERRIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set a proxy pixel budget override for tests (`0` restores the adaptive
/// budget). Not part of the stable API.
#[doc(hidden)]
pub fn set_proxy_budget_override(pixels: u64) {
    PROXY_BUDGET_OVERRIDE.store(pixels, std::sync::atomic::Ordering::Relaxed);
}

/// Larger machines keep more detail in the proxy; the result is bounded so the
/// preview stays a small fraction of memory.
pub(super) fn proxy_pixel_budget() -> u64 {
    let override_pixels = PROXY_BUDGET_OVERRIDE.load(std::sync::atomic::Ordering::Relaxed);
    if override_pixels > 0 {
        return override_pixels;
    }
    proxy_budget_for_memory(crate::platform::current().total_memory())
}

fn proxy_budget_for_memory(total: Option<u64>) -> u64 {
    const MIN_BYTES: u64 = 48 * 1024 * 1024;
    const MAX_BYTES: u64 = 192 * 1024 * 1024;
    let total = total.unwrap_or(8 * 1024 * 1024 * 1024);
    (total / 128).clamp(MIN_BYTES, MAX_BYTES) / 4
}

/// Downscale a single still frame to the display proxy budget.
pub(super) fn apply_proxy(
    frames: &mut [DecodedFrame],
    width: u32,
    height: u32,
    allow: bool,
) -> bool {
    allow && downscale_to_budget(frames, width, height, proxy_pixel_budget())
}

/// Downscale a still frame to an explicit pixel budget.
///
/// The large-still proxy and the thumbnail path differ only in the budget they
/// pass: a thumbnail is a few hundred pixels wide, so decoding the full image
/// first would cost orders of magnitude more than the result is worth.
pub(super) fn downscale_to_budget(
    frames: &mut [DecodedFrame],
    width: u32,
    height: u32,
    budget: u64,
) -> bool {
    if frames.len() != 1 {
        return false;
    }
    let Some((proxy_width, proxy_height)) = proxy_dimensions(width, height, budget) else {
        return false;
    };
    let Some(resized) = frames[0].resized(proxy_width, proxy_height) else {
        return false;
    };
    frames[0] = resized;
    crate::log_debug!(
        "using {}x{} proxy for {}x{} image",
        proxy_width,
        proxy_height,
        width,
        height
    );
    true
}

/// Proxy dimensions for a still image, or `None` when it fits the budget or
/// the proxy would not meaningfully shrink it.
fn proxy_dimensions(width: u32, height: u32, budget: u64) -> Option<(u32, u32)> {
    let target = budget_dimensions(width, height, budget)?;
    proxy_is_worthwhile(width, height, target).then_some(target)
}

/// Whether a proxy target is worth the second allocation.
///
/// Proxying always means holding the decoded pixels and the resized copy at
/// the same time. When the budget is close to the source (a 39.8 MP photo on a
/// machine whose budget is 33.5 MP), that extra copy raises the peak more than
/// the smaller steady-state texture saves, and `jpeg-decoder` cannot use a
/// reduced DCT scale for such a target anyway. Only proxy when the result at
/// least halves the pixel count.
pub(super) fn proxy_is_worthwhile(width: u32, height: u32, target: (u32, u32)) -> bool {
    target.0 as u64 * target.1 as u64 * 2 <= width as u64 * height as u64
}

/// Dimensions that fit `pixels` into `budget`, preserving the aspect ratio.
pub(super) fn budget_dimensions(width: u32, height: u32, budget: u64) -> Option<(u32, u32)> {
    let pixels = width as u64 * height as u64;
    if pixels <= budget {
        return None;
    }
    let scale = (budget as f64 / pixels as f64).sqrt();
    let width = ((width as f64 * scale).round() as u32).max(1);
    let height = ((height as f64 * scale).round() as u32).max(1);
    Some((width, height))
}

/// Decode a JPEG at a reduced DCT size for the proxy path.
///
/// `jpeg-decoder` can skip IDCT work and output 1/8, 1/4 or 1/2 scale instead
/// of the full image, which avoids the peak allocation of decoding first and
/// resizing afterwards. CMYK and 16-bit JPEGs fall back to the normal path.
pub(super) fn decode_jpeg_scaled(bytes: &[u8], budget: u64) -> Option<Vec<DecodedFrame>> {
    use jpeg_decoder::PixelFormat;

    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let full_width = info.width as u32;
    let full_height = info.height as u32;
    let (target_width, target_height) = budget_dimensions(full_width, full_height, budget)?;
    // Same rule as `proxy_dimensions`: below a 2x reduction the extra resize
    // costs more than the smaller texture is worth.
    if !proxy_is_worthwhile(full_width, full_height, (target_width, target_height)) {
        return None;
    }
    let requested_width = u16::try_from(target_width).ok()?;
    let requested_height = u16::try_from(target_height).ok()?;
    let (scaled_width, scaled_height) = decoder.scale(requested_width, requested_height).ok()?;
    let data = decoder.decode().ok()?;

    let mut rgba = match info.pixel_format {
        PixelFormat::L8 => {
            let mut rgba = Vec::with_capacity(data.len() * 4);
            for value in data {
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
            image::RgbaImage::from_raw(scaled_width.into(), scaled_height.into(), rgba)?
        }
        PixelFormat::RGB24 => {
            let mut rgba = Vec::with_capacity((data.len() / 3) * 4);
            for pixel in data.chunks_exact(3) {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            image::RgbaImage::from_raw(scaled_width.into(), scaled_height.into(), rgba)?
        }
        _ => return None,
    };

    // `jpeg-decoder` returns unoriented pixels; apply EXIF orientation like the
    // normal decode path does.
    let orientation = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_decoder().ok())
        .and_then(|mut decoder| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms);
    let mut oriented = DynamicImage::ImageRgba8(rgba);
    oriented.apply_orientation(orientation);
    rgba = oriented.to_rgba8();

    let (width, height) = rgba.dimensions();
    if let Some((budget_width, budget_height)) = budget_dimensions(width, height, budget) {
        rgba = crate::resample::resize_bytes(
            width,
            height,
            rgba.as_raw(),
            budget_width,
            budget_height,
            crate::resample::Resample::Smooth,
        )?;
    }
    let (width, height) = rgba.dimensions();
    crate::log_debug!(
        "jpeg proxy {}x{} for {}x{}",
        width,
        height,
        full_width,
        full_height
    );
    let frame = DecodedFrame::from_rgba(width, height, rgba.into_raw())?;
    Some(vec![frame])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_cap_scales_with_memory_and_stays_bounded() {
        assert_eq!(decode_cap(None), 2 * 1024 * 1024 * 1024);
        assert_eq!(decode_cap(Some(4 * 1024 * 1024 * 1024)), 1024 * 1024 * 1024);
        assert_eq!(decode_cap(Some(1024 * 1024 * 1024)), 512 * 1024 * 1024);
        assert_eq!(
            decode_cap(Some(128 * 1024 * 1024 * 1024)),
            4 * 1024 * 1024 * 1024
        );
    }

    #[test]
    fn scaled_proxy_paths_can_skip_the_full_decode_limit() {
        assert!(scaled_proxy_skips_limit(true, ImageFormat::Jpeg));
        assert!(scaled_proxy_skips_limit(true, ImageFormat::Png));
        assert!(!scaled_proxy_skips_limit(false, ImageFormat::Jpeg));
        assert!(!scaled_proxy_skips_limit(true, ImageFormat::WebP));
    }

    #[test]
    fn budget_dimensions_fit_the_pixel_budget() {
        assert_eq!(budget_dimensions(100, 100, 10_000), None);
        let (width, height) = budget_dimensions(1000, 500, 10_000).unwrap();
        assert!(width as u64 * height as u64 <= 10_000 + 2 * 1000);
        assert!((width as f32 / height as f32 - 2.0).abs() < 0.05);
    }

    #[test]
    fn jpeg_scaled_decode_respects_the_budget() {
        let path = std::env::temp_dir().join(format!(
            "picviewer-proxy-test-{}.jpg",
            std::process::id()
        ));
        image::RgbImage::from_pixel(200, 100, image::Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let frames = decode_jpeg_scaled(&bytes, 2_000).expect("scaled JPEG decode");
        let (width, height) = frames[0].dimensions();
        assert!(width < 200);
        assert!(width as u64 * height as u64 <= 2_000 + 2 * 200);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn proxy_dimensions_respect_the_budget() {
        let budget = 16 * 1024 * 1024;
        assert_eq!(proxy_dimensions(3000, 3000, budget), None);

        let (width, height) = proxy_dimensions(8000, 6000, budget).unwrap();
        assert!(width < 8000 && height < 6000);
        assert!((width as f32 / height as f32 - 4.0 / 3.0).abs() < 0.01);
        assert!(width as u64 * height as u64 <= budget + 2 * 8000);
    }

    #[test]
    fn proxy_is_skipped_when_the_budget_barely_shrinks_the_image() {
        // A 39.8 MP camera JPEG against a ~33.5 MP budget is only 16% smaller:
        // the resized copy would raise the decode peak, so decode in full.
        assert_eq!(proxy_dimensions(7728, 5152, 33_550_000), None);
        // Clearly halving the pixel count is where the proxy pays off.
        assert!(proxy_dimensions(8000, 6000, 20_000_000).is_some());
    }

    #[test]
    fn proxy_budget_scales_with_memory() {
        assert_eq!(
            proxy_budget_for_memory(Some(8 * 1024 * 1024 * 1024)),
            16 * 1024 * 1024
        );
        assert_eq!(
            proxy_budget_for_memory(Some(16 * 1024 * 1024 * 1024)),
            32 * 1024 * 1024
        );
        assert_eq!(
            proxy_budget_for_memory(Some(64 * 1024 * 1024 * 1024)),
            48 * 1024 * 1024
        );
        assert_eq!(
            proxy_budget_for_memory(Some(2 * 1024 * 1024 * 1024)),
            12 * 1024 * 1024
        );
    }
}