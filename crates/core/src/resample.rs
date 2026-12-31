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

/// Shrink ratios (per axis) above which a smooth downscale runs in two stages.
///
/// A direct Lanczos3 convolution stretches its kernel support to `3 × ratio`
/// source pixels per axis, so very large shrinks get expensive. Measured on a
/// 40 MP frame (8000×5000, i7-13620H, single-threaded `fast_image_resize`):
/// the two-stage box + Lanczos3 path is 1.41× slower than direct Lanczos3 at
/// 4×, 1.18× at 5×, ~equal at 7×, then 0.93× at 8×, 0.83× at 10× and 0.56×
/// at 20× — the box prefilter and its intermediate buffer only pay off clearly
/// from about 10×. Typical fit-to-window shrinks (40 MP into a ~1200 px
/// viewport is about 6.7×) therefore stay on the single-pass path.
#[cfg(feature = "fast-resize")]
const TWO_STAGE_RATIO: f32 = 10.0;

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

/// Pixel budget for CPU-resampling one animated frame. Frames are pre-resampled
/// on the background executor as playback advances; beyond this size drawing
/// the full frame and letting the GPU scale it is cheaper.
pub const ANIMATION_RESAMPLE_BUDGET: u64 = 4_000_000;

/// Default frames pre-resampled ahead of the playhead.
const ANIMATION_RESAMPLE_LOOKAHEAD: usize = 2;
/// Upper bound when a frame takes longer to resample than its delay.
const ANIMATION_RESAMPLE_LOOKAHEAD_MAX: usize = 4;

/// Whether a display-sized animation frame fits the CPU resampling budget.
pub fn animation_target_within_budget(width: u32, height: u32) -> bool {
    (width as u64).saturating_mul(height as u64) <= ANIMATION_RESAMPLE_BUDGET
}

/// Adaptive prefetch window for animation frames.
///
/// `delay_ms` is the frame's base delay and `speed` the playback percentage.
/// Without a measurement, or when resampling is faster than the frame delay,
/// the default window is enough; a slow resample looks proportionally further
/// ahead so the next frame is ready before its timer fires.
pub fn animation_lookahead(resample_ms: Option<f64>, delay_ms: f64, speed: i32) -> usize {
    let Some(resample_ms) = resample_ms else {
        return ANIMATION_RESAMPLE_LOOKAHEAD;
    };
    let effective_delay = (delay_ms * 100.0 / speed.max(1) as f64).max(10.0);
    let ahead = (resample_ms / effective_delay).ceil() as usize + 1;
    ahead.clamp(
        ANIMATION_RESAMPLE_LOOKAHEAD,
        ANIMATION_RESAMPLE_LOOKAHEAD_MAX,
    )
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
        let algorithm = match resample {
            Resample::Smooth => ResizeAlg::Convolution(FilterType::Lanczos3),
            Resample::Nearest => ResizeAlg::Nearest,
        };
        let options = ResizeOptions::new().resize_alg(algorithm);
        let scale_x = source_width as f32 / width as f32;
        let scale_y = source_height as f32 / height as f32;
        let two_stage = matches!(resample, Resample::Smooth)
            && scale_x > TWO_STAGE_RATIO
            && scale_y > TWO_STAGE_RATIO;
        RESIZER
            .with(|resizer| {
                let mut resizer = resizer.borrow_mut();
                let pixels = if two_stage {
                    resize_two_stage(
                        &mut resizer,
                        &source_view,
                        (source_width, source_height),
                        (width, height),
                    )
                } else {
                    let mut destination = Image::new(width, height, PixelType::U8x4);
                    match resizer.resize(&source_view, &mut destination, &options) {
                        Ok(()) => Some(destination.into_vec()),
                        Err(_) => None,
                    }
                };
                // Hand back scratch that is bigger than the reuse is worth: one
                // full-resolution resize leaves a frame-sized buffer behind, and
                // the thread-local keeps it alive until the process exits.
                if resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                    resizer.reset_internal_buffers();
                }
                pixels
            })
            .and_then(|pixels| RgbaImage::from_raw(width, height, pixels))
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

/// Two-stage smooth downscale for high shrink ratios: box-average down to
/// twice the target, then Lanczos3 to the final size.
///
/// Both stages average the four channels alike on straight-alpha frames, the
/// same treatment the single-stage Lanczos3 path gives them; the box prefilter
/// is compact and non-negative, so it does not widen edge bleeding.
///
/// Only called when both axes shrink by more than [`TWO_STAGE_RATIO`], so the
/// intermediate image is strictly larger than the target and smaller than the
/// source; returns `None` if either step fails or the intermediate size would
/// not be strictly larger.
#[cfg(feature = "fast-resize")]
fn resize_two_stage(
    resizer: &mut fast_image_resize::Resizer,
    source: &fast_image_resize::images::ImageRef<'_>,
    source_size: (u32, u32),
    target: (u32, u32),
) -> Option<Vec<u8>> {
    use fast_image_resize::{
        FilterType, PixelType, ResizeAlg, ResizeOptions,
        images::{Image, ImageRef},
    };

    let (source_width, source_height) = source_size;
    let (width, height) = target;
    let mid_width = width.saturating_mul(2).min(source_width);
    let mid_height = height.saturating_mul(2).min(source_height);
    if mid_width <= width || mid_height <= height {
        return None;
    }
    let mut middle = Image::new(mid_width, mid_height, PixelType::U8x4);
    let prefilter = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Box));
    resizer.resize(source, &mut middle, &prefilter).ok()?;

    let middle_view =
        ImageRef::new(mid_width, mid_height, middle.buffer(), PixelType::U8x4).ok()?;
    let mut destination = Image::new(width, height, PixelType::U8x4);
    let finish = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    resizer
        .resize(&middle_view, &mut destination, &finish)
        .ok()?;
    Some(destination.into_vec())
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

    #[cfg(feature = "fast-resize")]
    #[test]
    fn smooth_high_ratio_downscale_keeps_solid_colour_and_size() {
        // A 16x shrink on both axes takes the two-stage box + Lanczos3 path.
        let source = solid(512, 512, [10, 20, 30, 255]);
        let resized = resize_rgba(&source, 32, 32, Resample::Smooth).unwrap();
        assert_eq!(resized.dimensions(), (32, 32));
        assert!(
            resized
                .pixels()
                .all(|pixel| *pixel == Rgba([10, 20, 30, 255])),
            "a solid colour must survive both stages unchanged"
        );
    }

    #[cfg(feature = "fast-resize")]
    #[test]
    fn smooth_two_stage_downscale_preserves_the_mean() {
        let mut source = RgbaImage::new(256, 256);
        for (x, y, pixel) in source.enumerate_pixels_mut() {
            let value = ((x * 7 + y * 13 + (x * y) / 11) % 256) as u8;
            *pixel = Rgba([value, 255 - value, value / 2, 255]);
        }
        let channel_mean = |image: &RgbaImage, channel: usize| -> f64 {
            image
                .pixels()
                .map(|pixel| f64::from(pixel.0[channel]))
                .sum::<f64>()
                / (image.width() * image.height()) as f64
        };
        // A 32x shrink on both axes runs the box prefilter then Lanczos3.
        let resized = resize_rgba(&source, 8, 8, Resample::Smooth).unwrap();
        assert_eq!(resized.dimensions(), (8, 8));
        for channel in 0..3 {
            let before = channel_mean(&source, channel);
            let after = channel_mean(&resized, channel);
            assert!(
                (before - after).abs() < 2.0,
                "channel {channel} mean drifted from {before:.2} to {after:.2}"
            );
        }
    }

    #[cfg(feature = "fast-resize")]
    #[test]
    #[ignore = "manual perf probe"]
    fn bench_two_stage_vs_single_pass() {
        use fast_image_resize::{
            FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
            images::{Image, ImageRef},
        };
        use std::time::Instant;

        let (source_width, source_height) = (8_000u32, 5_000u32);
        let (width, height) = (1_600u32, 1_000u32);
        let source = resample_fixture(source_width, source_height);
        let source_view =
            ImageRef::new(source_width, source_height, &source, PixelType::U8x4).unwrap();
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));

        // 1.0.64 path: one direct Lanczos3 convolution from 8000 px to 1600 px.
        let mut single_resizer = Resizer::new();
        let single_once = |resizer: &mut Resizer| -> Vec<u8> {
            let mut destination = Image::new(width, height, PixelType::U8x4);
            resizer
                .resize(&source_view, &mut destination, &options)
                .unwrap();
            if resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                resizer.reset_internal_buffers();
            }
            destination.into_vec()
        };
        // The two-stage algorithm itself, called explicitly so this probe
        // keeps comparing the algorithms regardless of TWO_STAGE_RATIO.
        let mut stage_resizer = Resizer::new();
        let two_once = |resizer: &mut Resizer| -> Vec<u8> {
            let out = resize_two_stage(
                resizer,
                &source_view,
                (source_width, source_height),
                (width, height),
            )
            .unwrap();
            if resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                resizer.reset_internal_buffers();
            }
            out
        };

        let single_warm = single_once(&mut single_resizer);
        let mut single_times: Vec<std::time::Duration> = (0..7)
            .map(|_| {
                let started = Instant::now();
                let out = single_once(&mut single_resizer);
                std::hint::black_box(&out);
                started.elapsed()
            })
            .collect();
        single_times.sort();

        let two_warm = two_once(&mut stage_resizer);
        let mut two_times: Vec<std::time::Duration> = (0..7)
            .map(|_| {
                let started = Instant::now();
                let out = two_once(&mut stage_resizer);
                std::hint::black_box(&out);
                started.elapsed()
            })
            .collect();
        two_times.sort();

        println!(
            "resample 40MP -> 1.6MP (5x both axes): single-pass Lanczos3 {:?}, two-stage {:?} ({:.1}% slower)",
            single_times[3],
            two_times[3],
            (two_times[3].as_secs_f64() - single_times[3].as_secs_f64())
                / single_times[3].as_secs_f64()
                * 100.0
        );

        // Quality: per-channel MAE / PSNR and distribution of differences.
        let mut sum = 0u64;
        let mut squared = 0u64;
        let mut max_diff = 0u8;
        let mut over_4 = 0u64;
        let mut count = 0u64;
        for (a, b) in single_warm.chunks_exact(4).zip(two_warm.chunks_exact(4)) {
            for (left, right) in a.iter().zip(b) {
                let diff = left.abs_diff(*right);
                sum += u64::from(diff);
                squared += u64::from(diff) * u64::from(diff);
                max_diff = max_diff.max(diff);
                if diff > 4 {
                    over_4 += 1;
                }
                count += 1;
            }
        }
        let mae = sum as f64 / count as f64;
        let mse = squared as f64 / count as f64;
        let psnr = if mse > 0.0 {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        } else {
            f64::INFINITY
        };
        println!(
            "  quality vs single-pass: MAE {:.2}/255, PSNR {:.2} dB, max diff {}, samples >4 steps: {:.2}%",
            mae,
            psnr,
            max_diff,
            over_4 as f64 / count as f64 * 100.0
        );

        // Save the two outputs and a 3-panel crop (single | two-stage | 8x diff)
        // under target/opt-bench for visual inspection.
        let out_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/opt-bench");
        std::fs::create_dir_all(&out_dir).unwrap();
        let single = RgbaImage::from_raw(width, height, single_warm).unwrap();
        let two_stage = RgbaImage::from_raw(width, height, two_warm).unwrap();
        single
            .save(out_dir.join("resample-single-lanczos3.png"))
            .unwrap();
        two_stage
            .save(out_dir.join("resample-two-stage.png"))
            .unwrap();
        let crop_x = 600u32;
        let crop_y = 350u32;
        let (crop_w, crop_h) = (400u32, 300u32);
        let mut compare = RgbaImage::new(crop_w * 3 + 8, crop_h);
        for y in 0..crop_h {
            for x in 0..crop_w {
                let left = single.get_pixel(crop_x + x, crop_y + y);
                let right = two_stage.get_pixel(crop_x + x, crop_y + y);
                compare.put_pixel(x, y, *left);
                compare.put_pixel(crop_w + 4 + x, y, *right);
                let diff = Rgba([
                    left[0].abs_diff(right[0]).saturating_mul(8),
                    left[1].abs_diff(right[1]).saturating_mul(8),
                    left[2].abs_diff(right[2]).saturating_mul(8),
                    255,
                ]);
                compare.put_pixel(crop_w * 2 + 8 + x, y, diff);
            }
        }
        compare.save(out_dir.join("resample-compare.png")).unwrap();
        println!("  images: {}", out_dir.display());
    }

    #[cfg(feature = "fast-resize")]
    #[test]
    #[ignore = "manual perf probe"]
    fn bench_resample_ratio_sweep() {
        use fast_image_resize::{
            FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
            images::{Image, ImageRef},
        };
        use std::time::Instant;
        let (source_width, source_height) = (8_000u32, 5_000u32);
        let source = resample_fixture(source_width, source_height);
        let source_view =
            ImageRef::new(source_width, source_height, &source, PixelType::U8x4).unwrap();
        let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
        let mut single_resizer = Resizer::new();
        let mut stage_resizer = Resizer::new();
        for (width, height) in [
            (2_000u32, 1_250u32),
            (1_600, 1_000),
            (1_143, 714),
            (1_000, 625),
            (889, 556),
            (800, 500),
            (667, 417),
            (400, 250),
        ] {
            let mut single_times = Vec::new();
            let mut two_times = Vec::new();
            let mut production_times = Vec::new();
            for _ in 0..5 {
                let started = Instant::now();
                let mut dest = Image::new(width, height, PixelType::U8x4);
                single_resizer
                    .resize(&source_view, &mut dest, &options)
                    .unwrap();
                std::hint::black_box(&dest);
                single_times.push(started.elapsed());
                if single_resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                    single_resizer.reset_internal_buffers();
                }

                let started = Instant::now();
                let out = resize_two_stage(
                    &mut stage_resizer,
                    &source_view,
                    (source_width, source_height),
                    (width, height),
                )
                .unwrap();
                std::hint::black_box(&out);
                two_times.push(started.elapsed());
                if stage_resizer.size_of_internal_buffers() > MAX_CACHED_SCRATCH {
                    stage_resizer.reset_internal_buffers();
                }

                let started = Instant::now();
                let out = resize_bytes(
                    source_width,
                    source_height,
                    &source,
                    width,
                    height,
                    Resample::Smooth,
                )
                .unwrap();
                std::hint::black_box(&out);
                production_times.push(started.elapsed());
            }
            single_times.sort();
            two_times.sort();
            production_times.sort();
            let ratio = source_width as f32 / width as f32;
            println!(
                "ratio {:>4.1}x -> {}x{}: single {:?}, two-stage {:?} ({:.2}x), production {:?}",
                ratio,
                width,
                height,
                single_times[2],
                two_times[2],
                two_times[2].as_secs_f64() / single_times[2].as_secs_f64(),
                production_times[2]
            );
        }
    }

    #[cfg(feature = "fast-resize")]
    fn resample_fixture(width: u32, height: u32) -> Vec<u8> {
        let mut source = vec![0u8; width as usize * height as usize * 4];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let offset = (y * width as usize + x) * 4;
                let base_r = (x * 255 / width as usize) as u8;
                let base_g = (y * 255 / height as usize) as u8;
                // Fine 3 px stripes and deterministic noise: more high
                // frequency than a typical photo, so filter differences show.
                let stripes = if (x / 3 + y / 3) % 2 == 0 { 36u8 } else { 0 };
                let hash = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) as u32;
                let noise = ((hash >> 24) & 0x1f) as u8;
                source[offset] = base_r.wrapping_add(stripes).wrapping_add(noise);
                source[offset + 1] = base_g.wrapping_add(stripes).wrapping_add(noise);
                source[offset + 2] = base_r.wrapping_add(base_g) / 2;
                source[offset + 3] = 255;
            }
        }
        source
    }

    #[test]
    fn animation_lookahead_grows_with_resample_cost() {
        assert_eq!(animation_lookahead(None, 100.0, 100), 2);
        assert_eq!(animation_lookahead(Some(5.0), 100.0, 100), 2);
        // 150 ms per frame against a 100 ms budget: current + two ahead.
        assert_eq!(animation_lookahead(Some(150.0), 100.0, 100), 3);
        assert_eq!(animation_lookahead(Some(2_000.0), 100.0, 100), 4);
    }

    #[test]
    fn animation_lookahead_follows_speed_and_short_delays() {
        // 200% playback halves the frame delay, so the same resample looks
        // two frames further ahead.
        assert_eq!(animation_lookahead(Some(120.0), 100.0, 200), 4);
        // A 10 ms frame has a 10 ms floor even at 1000% speed.
        assert_eq!(animation_lookahead(Some(25.0), 10.0, 1_000), 4);
        assert_eq!(animation_lookahead(Some(40.0), 500.0, 100), 2);
        assert!(animation_target_within_budget(2_000, 2_000));
        assert!(!animation_target_within_budget(2_001, 2_000));
    }
}
