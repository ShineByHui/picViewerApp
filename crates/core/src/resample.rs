//! Resampling for the viewer's "filtering" and "scaling" quality settings.
//!
//! qView asks Qt to regenerate a pixmap at the current display size
//! (`scaleExpensively`) and toggles `Qt::SmoothTransformation`. GPUI always
//! uploads the full-resolution texture and lets the GPU sample it linearly, so
//! the only way to reproduce those settings is to resample on the CPU before
//! handing the image to `img()`.
//!
//! The default build uses `fast_image_resize` (SIMD on x86_64/aarch64, scalar
//! elsewhere). Building with `--no-default-features` falls back to the pure-Rust
//! `image::imageops::resize`, which produces identical geometry through a
//! simpler and slower kernel.

use std::sync::Arc;

use crate::frame::{self, FrameImage};
use image::{Frame, Rgba, RgbaImage};

// Reused across resize calls so the SIMD scratch buffers (convolution / alpha
// / super-sampling) are allocated once per worker thread instead of on every
// animation frame or zoom step. The resampler grows them as needed and keeps
// the capacity; GPUI's background executor is a thread pool, so each worker
// thread reuses its own instance.
//
// Those buffers are exactly as large as the source image, though: resampling a
// 45-megapixel photo makes the resizer hold 152 MB of scratch per worker thread,
// and because the resizer lives in a thread-local it never gives them back —
// `heaptrack` measured 753 MB still reachable at exit after four photos, one
// buffer per worker that touched a big frame. Cache the capacity only while it
// is cheap (see `MAX_CACHED_SCRATCH`), so thumbnails and animation frames keep
// their reuse but a full-resolution still does not pin a frame forever.
#[cfg(feature = "fast-resize")]
thread_local! {
    static RESIZER: std::cell::RefCell<fast_image_resize::Resizer> =
        std::cell::RefCell::new(fast_image_resize::Resizer::new());
}

/// Scratch above this size is released after the resize instead of being kept
/// for reuse. Small enough to cover every thumbnail and animation resample,
/// far below a display-sized still.
#[cfg(feature = "fast-resize")]
const MAX_CACHED_SCRATCH: usize = 8 << 20;

/// Which kernel to use. Mirrors qView's `filteringenabled`: smooth vs nearest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resample {
    /// `Qt::SmoothTransformation`
    Smooth,
    /// `Qt::FastTransformation`
    Nearest,
}

impl Resample {
    pub fn from_filtering_enabled(enabled: bool) -> Self {
        if enabled { Self::Smooth } else { Self::Nearest }
    }
}

/// qView stops regenerating the scaled pixmap past this zoom factor.
pub const MAX_SCALING_SIZE: f32 = 3.0;

/// Below this many pixels of difference the original is good enough.
pub const SCALE_TOLERANCE: f32 = 1.0;

/// Decide the size a frame should be resampled to, or `None` when the original
/// should be used as-is.
///
/// `display` is the on-screen size in device pixels (logical size multiplied by
/// the scale factor), which is what the frame is drawn at 1:1.
pub fn target_size(
    image_width: u32,
    image_height: u32,
    display: (f32, f32),
    scaling_enabled: bool,
    scaling_two_enabled: bool,
    zoom: f32,
) -> Option<(u32, u32)> {
    if !scaling_enabled || image_width == 0 || image_height == 0 {
        return None;
    }
    if zoom > MAX_SCALING_SIZE || (!scaling_two_enabled && zoom > 1.000_01) {
        return None;
    }
    let (display_width, display_height) = display;
    if display_width < 1.0 || display_height < 1.0 {
        return None;
    }
    // Keep the aspect ratio from the source image; rounding the display size
    // directly would drift when the viewport is not exactly proportional.
    let scale = (display_width / image_width as f32).min(display_height / image_height as f32);
    let width = ((image_width as f32 * scale).round() as u32).max(1);
    let height = ((image_height as f32 * scale).round() as u32).max(1);
    let difference_x = (width as f32 - image_width as f32).abs();
    let difference_y = (height as f32 - image_height as f32).abs();
    if difference_x < SCALE_TOLERANCE && difference_y < SCALE_TOLERANCE {
        return None;
    }
    Some((width, height))
}

/// Resample a single frame.
pub fn resize_frame(frame: &Frame, width: u32, height: u32, resample: Resample) -> Option<Frame> {
    let image = resize_rgba(frame.buffer(), width, height, resample)?;
    Some(Frame::from_parts(
        image,
        frame.left(),
        frame.top(),
        frame.delay(),
    ))
}

/// Resample a single decoded frame.
pub fn resize_frame_image(
    source: &dyn FrameImage,
    width: u32,
    height: u32,
    resample: Resample,
) -> Option<Arc<dyn FrameImage>> {
    let (source_width, source_height) = source.size();
    if source_width == 0 || source_height == 0 {
        return None;
    }
    let bytes = source.bgra();
    if bytes.len() != source_width as usize * source_height as usize * 4 {
        return None;
    }
    // Frames store BGRA. Resampling treats the four channels uniformly, so
    // the result is still BGRA and must not be swapped again. Pass the bytes
    // straight to the resizer: the SIMD path only needs a borrowed view, so
    // the frame is not copied just to wrap it.
    let resized = resize_bytes(source_width, source_height, bytes, width, height, resample)?;
    Some(frame::wrap(Frame::new(resized)))
}

/// The actual kernel. `image` frames store BGRA bytes; both branches operate on
/// raw 4-channel data so the channel order does not matter.
fn resize_rgba(
    source: &RgbaImage,
    width: u32,
    height: u32,
    resample: Resample,
) -> Option<RgbaImage> {
    resize_bytes(
        source.width(),
        source.height(),
        source.as_raw(),
        width,
        height,
        resample,
    )
}

/// Resize raw four-channel pixels without materialising an `RgbaImage` for the
/// source. The SIMD backend accepts a borrowed byte slice, which avoids a full
/// frame copy on every animation resample.
pub(crate) fn resize_bytes(
    source_width: u32,
    source_height: u32,
    source: &[u8],
    width: u32,
    height: u32,
    resample: Resample,
) -> Option<RgbaImage> {
    if source_width == width && source_height == height {
        return RgbaImage::from_raw(source_width, source_height, source.to_vec());
    }

    #[cfg(feature = "fast-resize")]
    {
        use fast_image_resize::{
            FilterType, PixelType, ResizeAlg, ResizeOptions,
            images::{Image, ImageRef},
        };

        let source_view =
            ImageRef::new(source_width, source_height, source, PixelType::U8x4).ok()?;
        let mut destination = Image::new(width, height, PixelType::U8x4);
        let algorithm = match resample {
            Resample::Smooth => ResizeAlg::Convolution(FilterType::Lanczos3),
            Resample::Nearest => ResizeAlg::Nearest,
        };
        let options = ResizeOptions::new().resize_alg(algorithm);
        RESIZER
            .with(|resizer| {
                let mut resizer = resizer.borrow_mut();
                let result = resizer.resize(&source_view, &mut destination, &options);
                // Hand back scratch that is bigger than the reuse is worth: one
                // full-resolution resize leaves a frame-sized buffer behind, and
                // the thread-local keeps it alive until the process exits.
                if resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                    resizer.reset_internal_buffers();
                }
                result
            })
            .ok()?;
        RgbaImage::from_raw(width, height, destination.into_vec())
    }

    #[cfg(not(feature = "fast-resize"))]
    {
        let source = RgbaImage::from_raw(source_width, source_height, source.to_vec())?;
        let filter = match resample {
            Resample::Smooth => image::imageops::FilterType::Lanczos3,
            Resample::Nearest => image::imageops::FilterType::Nearest,
        };
        let resized = image::imageops::resize(&source, width, height, filter);
        Some(resized)
    }
}

/// Convenience for tests and callers that only have raw bytes.
pub fn raw_pixel(image: &RgbaImage, x: u32, y: u32) -> Rgba<u8> {
    *image.get_pixel(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(color))
    }

    #[test]
    fn target_size_skips_matching_and_disabled_cases() {
        assert_eq!(target_size(100, 100, (100.0, 100.0), true, true, 1.0), None);
        assert_eq!(target_size(100, 100, (50.0, 50.0), false, true, 1.0), None);
        assert_eq!(target_size(100, 100, (400.0, 400.0), true, true, 4.0), None);
        assert_eq!(
            target_size(100, 100, (400.0, 400.0), true, false, 2.0),
            None
        );
        assert_eq!(
            target_size(100, 100, (50.0, 50.0), true, true, 1.0),
            Some((50, 50))
        );
    }

    #[test]
    fn target_size_keeps_the_aspect_ratio() {
        let size = target_size(400, 200, (200.0, 200.0), true, true, 1.0).unwrap();
        assert_eq!(size, (200, 100));
    }

    #[test]
    fn nearest_keeps_solid_colors() {
        let source = solid(8, 8, [10, 20, 30, 255]);
        let resized = resize_rgba(&source, 2, 2, Resample::Nearest).unwrap();
        assert_eq!(resized.dimensions(), (2, 2));
        assert_eq!(raw_pixel(&resized, 0, 0).0, [10, 20, 30, 255]);
    }

    #[test]
    fn smooth_resizes_checkerboard_to_the_requested_size() {
        let mut source = RgbaImage::new(16, 16);
        for (x, y, pixel) in source.enumerate_pixels_mut() {
            let color = if (x / 8 + y / 8) % 2 == 0 { 0 } else { 255 };
            *pixel = Rgba([color, color, color, 255]);
        }
        let resized = resize_rgba(&source, 4, 4, Resample::Smooth).unwrap();
        assert_eq!(resized.dimensions(), (4, 4));
    }

    #[test]
    fn frame_resize_preserves_delay() {
        let frame = Frame::from_parts(
            solid(4, 4, [1, 2, 3, 255]),
            0,
            0,
            image::Delay::from_numer_denom_ms(120, 1000),
        );
        let resized = resize_frame(&frame, 2, 2, Resample::Nearest).unwrap();
        assert_eq!(resized.delay(), frame.delay());
        assert_eq!(resized.buffer().dimensions(), (2, 2));
    }

    /// The viewer hands BGRA bytes to `img()`. A resampled frame replaces the
    /// full-resolution one a moment after it is first drawn, so a stray
    /// channel swap here shows up as the whole picture changing colour.
    #[test]
    fn resampling_a_frame_keeps_bgra_order() {
        for resample in [Resample::Nearest, Resample::Smooth] {
            let source = frame::wrap(Frame::new(solid(8, 8, [10, 20, 30, 255])));
            let resized = resize_frame_image(&*source, 4, 4, resample).unwrap();
            assert_eq!(
                &resized.bgra()[..4],
                &[10, 20, 30, 255],
                "resampling must not reorder channels ({resample:?})"
            );
        }
    }

    #[test]
    fn resampling_rejects_empty_frames() {
        let source = frame::wrap(Frame::new(RgbaImage::new(0, 0)));
        assert!(resize_frame_image(&*source, 2, 2, Resample::Nearest).is_none());
    }
}
