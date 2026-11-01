//! Image loading, decoding and metadata.
//!
//! The UI used to rely on GPUI's `img(path)` loader. The viewer now needs the
//! metadata up front (for fit/zoom and File Info), a readable error state, and
//! a decoded image it can keep around for preloading. This module owns that
//! work; decoding happens on a background thread from `MainWindow`.

use std::{
    borrow::Cow,
    fs,
    io::{BufRead, Cursor, Seek},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

mod animation_scan;
mod apng;
mod color;
mod detect;
mod foreign;
mod meta;
mod render;
mod static_decode;
mod svg;

pub(crate) use apng::ApngFrames;
use apng::{PNG_SIGNATURE, compose_apng_frame, is_apng, parse_apng};
#[cfg(test)]
use apng::{png_chunks, push_png_chunk};
pub use color::{ColorProfile, ColorSpaceMode, apply_color_conversion, target_profile};
use color::{
    apply_color_conversion_decoded, embedded_icc, icc_transform, make_frame_processor,
    resolve_icc_pair,
};

use crate::animation::{DEFAULT_LAZY_THRESHOLD, FrameProcessorFactory, FrameStore, LazyAnimation};
use crate::errors::{ImageError, ImageErrorKind};
use gpui_kit::{DevicePixels, RenderImage, Size, SvgRenderer, SvgSize};
use image::{
    DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

pub(crate) use animation_scan::*;
pub use detect::{format_mime, is_image_path, sniff_image};
pub(crate) use detect::{is_avif, is_heic, is_jp2, is_jxl, is_svg, special_mime};
pub(crate) use foreign::*;
pub use meta::ImageMeta;
pub use render::render_image_from_rgba;
pub(crate) use render::{DecodedFrame, render_decoded_frames, render_frames, swap_rgba_to_bgra};
pub(crate) use static_decode::*;
pub(crate) use svg::*;

/// qView sets Qt's allocation limit to 8192 MiB. Use the same ceiling for a
/// single decoded frame; animated frames are checked after decoding as well.
/// A single decode may use at most a quarter of physical memory, bounded on
/// both ends. Platforms that do not expose their memory fall back to 2 GiB.
fn max_decoded_bytes() -> u64 {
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

fn decode_limit_error(width: u32, height: u32, limit: u64) -> ImageError {
    format!(
        "image is too large to decode safely ({}x{}, limit {} MiB)",
        width,
        height,
        limit / (1024 * 1024)
    )
    .into()
}

/// Whether the scaled JPEG proxy path may run before enforcing the full-decode
/// limit. The fallback path re-checks the limit if scaling is unavailable.
fn jpeg_proxy_skips_limit(allow_proxy: bool, format: ImageFormat) -> bool {
    allow_proxy && format == ImageFormat::Jpeg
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
fn proxy_pixel_budget() -> u64 {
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
fn apply_proxy(frames: &mut [DecodedFrame], width: u32, height: u32, allow: bool) -> bool {
    if !allow || frames.len() != 1 {
        return false;
    }
    let Some((proxy_width, proxy_height)) = proxy_dimensions(width, height, proxy_pixel_budget())
    else {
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
fn proxy_is_worthwhile(width: u32, height: u32, target: (u32, u32)) -> bool {
    target.0 as u64 * target.1 as u64 * 2 <= width as u64 * height as u64
}

/// Dimensions that fit `pixels` into `budget`, preserving the aspect ratio.
fn budget_dimensions(width: u32, height: u32, budget: u64) -> Option<(u32, u32)> {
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
fn decode_jpeg_scaled(bytes: &[u8], budget: u64) -> Option<Vec<DecodedFrame>> {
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

/// Animated images are kept fully decoded in memory, so their budget has to be
/// enforced *while* decoding. qView plays them lazily through `QMovie`, which
/// is why it needs no equivalent limit.
const MAX_ANIMATION_FRAMES: usize = 10_000;
/// 2 GiB matches the extended preload cache budget and leaves headroom on
/// machines that also hold still images and textures.
const MAX_ANIMATION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Byte source for a decode. `Bytes` is for images already in memory
/// (clipboard, downloads, tests); `path` is still used for the display name,
/// format hints and the document path.
enum ImageSource<'a> {
    File { path: &'a Path },
    Bytes { path: &'a Path, bytes: &'a [u8] },
}

/// Where a memory-backed document came from, shown in File Info.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemorySource {
    Clipboard,
    Download,
    Other,
}

impl MemorySource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Clipboard => "Clipboard",
            Self::Download => "Download",
            Self::Other => "Memory",
        }
    }
}

/// Where a document came from. Memory documents (clipboard/downloads) have no
/// filesystem path, so path-based actions must be disabled for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentOrigin {
    File(PathBuf),
    Memory { name: String, source: MemorySource },
}

impl DocumentOrigin {
    pub fn file_path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
            Self::Memory { .. } => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::File(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default(),
            Self::Memory { name, .. } => name,
        }
    }
}

/// A fully decoded image. `render` is ready for GPUI's `img()` element.
#[derive(Clone)]
pub struct ImageDocument {
    /// Whether the pixels came from a file or from memory.
    pub origin: DocumentOrigin,
    pub name: String,
    pub meta: ImageMeta,
    /// One `RenderImage` per frame (or a lazily decoded store for big
    /// animations). Frame lookups hand out `Arc` clones, never pixel copies.
    frames: FrameStore,
    /// Dimensions actually stored in `frames`; smaller than `meta` for a proxy.
    decoded_width: u32,
    decoded_height: u32,
    /// True when `frames` is a downscaled stand-in for a larger file.
    is_proxy: bool,
    /// Frame delays in milliseconds, used by the viewer's animation controls.
    pub delays: Vec<u32>,
    /// Color conversion mode the pixels were decoded with. Cached documents
    /// must only be reused for the same mode, like qView's cache key.
    pub color_mode: ColorSpaceMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageTransform {
    Rotate90,
    Rotate180,
    Rotate270,
    Mirror,
    Flip,
}

impl ImageTransform {
    /// Transform that reproduces an accumulated rotation in degrees. Anything
    /// that is not a quarter turn leaves the image untouched.
    pub fn for_rotation(degrees: u16) -> Option<Self> {
        match degrees % 360 {
            90 => Some(Self::Rotate90),
            180 => Some(Self::Rotate180),
            270 => Some(Self::Rotate270),
            _ => None,
        }
    }
}

impl ImageDocument {
    /// Single owner of the document layout, so every decode path produces the
    /// same shape (and future fields only have to be added here).
    fn from_parts(
        path: PathBuf,
        name: String,
        meta: ImageMeta,
        frames: FrameStore,
        delays: Vec<u32>,
        color_mode: ColorSpaceMode,
    ) -> Self {
        let (decoded_width, decoded_height) = frames
            .first()
            .and_then(|image| {
                let size = image.size(0);
                Some((
                    u32::try_from(size.width.0).ok()?,
                    u32::try_from(size.height.0).ok()?,
                ))
            })
            .unwrap_or((meta.width, meta.height));
        Self {
            origin: DocumentOrigin::File(path),
            name,
            meta,
            frames,
            decoded_width,
            decoded_height,
            is_proxy: false,
            delays,
            color_mode,
        }
    }

    fn with_origin(mut self, origin: DocumentOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Decode an image with color conversion disabled.
    pub fn load(path: &Path) -> Result<Self, ImageError> {
        Self::load_with(path, ColorSpaceMode::Disabled)
    }

    /// Decode an image, converting into `mode`'s target color space when the
    /// decoder exposes an ICC profile.
    pub fn load_with(path: &Path, mode: ColorSpaceMode) -> Result<Self, ImageError> {
        Self::load_with_inner(path, mode, DEFAULT_LAZY_THRESHOLD, None, true)
            .map_err(|error| error.or_kind(ImageErrorKind::Decode))
    }

    /// Same as [`ImageDocument::load_with`], but reuses a header probe the
    /// caller already performed (preloading probes for size before decoding).
    pub fn load_with_known_meta(
        path: &Path,
        mode: ColorSpaceMode,
        meta: ImageMeta,
    ) -> Result<Self, ImageError> {
        Self::load_with_inner(path, mode, DEFAULT_LAZY_THRESHOLD, Some(meta), true)
            .map_err(|error| error.or_kind(ImageErrorKind::Decode))
    }

    /// Decode without the proxy path; used to restore full detail for export,
    /// copy and the zoom-triggered upgrade.
    pub fn load_full(path: &Path, mode: ColorSpaceMode) -> Result<Self, ImageError> {
        Self::load_with_inner(path, mode, DEFAULT_LAZY_THRESHOLD, None, false)
            .map_err(|error| error.or_kind(ImageErrorKind::Decode))
    }

    /// `lazy_threshold` is the decoded size above which an animated GIF/WebP is
    /// decoded on demand instead of fully materialised. Tests lower it to
    /// exercise the lazy path with tiny fixtures.
    #[cfg(test)]
    fn load_with_threshold(
        path: &Path,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
    ) -> Result<Self, ImageError> {
        Self::load_with_inner(path, mode, lazy_threshold, None, true)
    }

    /// Decode bytes that are already in memory. The file at `path` is never
    /// opened; the path only supplies the name and format hints.
    pub fn load_from_bytes(
        path: &Path,
        bytes: &[u8],
        mode: ColorSpaceMode,
    ) -> Result<Self, ImageError> {
        Self::load_from_bytes_with_source(path, bytes, mode, MemorySource::Other)
    }

    /// Same as [`ImageDocument::load_from_bytes`], but records which in-memory
    /// source the bytes came from for File Info.
    pub fn load_from_bytes_with_source(
        path: &Path,
        bytes: &[u8],
        mode: ColorSpaceMode,
        source: MemorySource,
    ) -> Result<Self, ImageError> {
        Self::load_from_source(
            ImageSource::Bytes { path, bytes },
            mode,
            DEFAULT_LAZY_THRESHOLD,
            None,
            false,
        )
        .map_err(|error| error.or_kind(ImageErrorKind::Decode))
        .map(|document| {
            let name = document.name.clone();
            document.with_origin(DocumentOrigin::Memory { name, source })
        })
    }

    fn load_with_inner(
        path: &Path,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
        known_meta: Option<ImageMeta>,
        allow_proxy: bool,
    ) -> Result<Self, ImageError> {
        Self::load_from_source(
            ImageSource::File { path },
            mode,
            lazy_threshold,
            known_meta,
            allow_proxy,
        )
    }

    fn load_from_source(
        source: ImageSource<'_>,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
        known_meta: Option<ImageMeta>,
        allow_proxy: bool,
    ) -> Result<Self, ImageError> {
        // Map the file instead of reading a second copy into the heap; lazy
        // animations copy the bytes into their worker only when needed.
        let mapping;
        let fallback;
        let (path, bytes, in_memory) = match source {
            ImageSource::File { path } => {
                let file = fs::File::open(path).map_err(|err| {
                    ImageError::new(ImageErrorKind::Io, format!("could not read file: {err}"))
                })?;
                mapping = unsafe { memmap2::Mmap::map(&file).ok() };
                match &mapping {
                    Some(mapping) => (path, &mapping[..], false),
                    None => {
                        fallback = fs::read(path).map_err(|err| {
                            ImageError::new(
                                ImageErrorKind::Io,
                                format!("could not read file: {err}"),
                            )
                        })?;
                        (path, &fallback[..], false)
                    }
                }
            }
            ImageSource::Bytes { path, bytes } => (path, bytes, true),
        };
        let mut meta = match known_meta {
            Some(meta) => meta,
            None if in_memory => ImageMeta::read_bytes(path, bytes)?,
            None => ImageMeta::read_with_bytes(path, bytes)?,
        };
        let decode_limit = max_decoded_bytes();
        let exceeds_limit = meta.width as u64 * meta.height as u64 * 4 > decode_limit;
        // JPEG proxies decode at a reduced DCT size, so they can safely handle a
        // source larger than the full-decode limit; the fallback below re-checks
        // when the scaled decode is not possible (CMYK/16-bit/corrupt).
        if exceeds_limit && !jpeg_proxy_skips_limit(allow_proxy, meta.format) {
            return Err(decode_limit_error(meta.width, meta.height, decode_limit));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();

        register_decoder_hooks();
        if is_heic(path) {
            let (mut frames, icc) = decode_heic(bytes)?;
            if let Some(target) = target_profile(mode) {
                apply_color_conversion_decoded(&mut frames, icc.as_deref(), &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode, allow_proxy);
        }
        if is_avif(path) {
            let mut frames = decode_avif(bytes)?;
            if let Some(target) = target_profile(mode) {
                apply_color_conversion_decoded(&mut frames, None, &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode, allow_proxy);
        }
        if is_jxl(path) || is_jp2(path) {
            let frames = decode_hooked(bytes)?;
            return finish_single_frame(path, name, meta, frames, mode, allow_proxy);
        }
        if meta.is_svg {
            let frame = decode_svg(bytes)?;
            meta.frames = 1;
            return Ok(Self::from_parts(
                path.to_path_buf(),
                name,
                meta,
                render_decoded_frames(vec![frame]),
                vec![0],
                mode,
            ));
        }

        let format =
            image::guess_format(bytes).map_err(|err| format!("unrecognized image data: {err}"))?;
        let icc = embedded_icc(bytes, format);
        let target = target_profile(mode);
        let icc_pair = target
            .as_ref()
            .and_then(|target| resolve_icc_pair(icc.as_deref(), target));

        // Large JPEGs can decode at a reduced DCT size; this avoids the peak
        // allocation of decoding the full image before downscaling.
        if allow_proxy
            && format == ImageFormat::Jpeg
            && let Some(mut frames) = decode_jpeg_scaled(bytes, proxy_pixel_budget())
        {
            if let Some(target) = &target {
                apply_color_conversion_decoded(&mut frames, icc.as_deref(), target)?;
            }
            let (width, height) = frames[0].dimensions();
            let full_dimensions = (meta.width, meta.height);
            meta.format = format;
            meta.frames = 1;
            meta.mime_override = special_mime(path);
            let mut document = Self::from_parts(
                path.to_path_buf(),
                name,
                meta,
                render_decoded_frames(frames),
                vec![0],
                mode,
            );
            document.is_proxy = (width, height) != full_dimensions;
            return Ok(document);
        }
        if exceeds_limit {
            return Err(decode_limit_error(meta.width, meta.height, decode_limit));
        }

        // GIF and animated WebP are streamed here; APNG is handled by its own
        // lazy path further down because its frames must be composited first.
        let streamed_animation = matches!(format, ImageFormat::Gif)
            || (format == ImageFormat::WebP && webp_is_animated(bytes));
        if streamed_animation {
            // Large animations can learn frame count/delays by walking the
            // container instead of decoding every pixel. Only the first window
            // is decoded for the seed.
            if let Some(info) = animation_metadata(bytes, format) {
                let decoded_bytes = (info.width as u64)
                    .saturating_mul(info.height as u64)
                    .saturating_mul(4)
                    .saturating_mul(info.frame_count as u64);
                if decoded_bytes > MAX_ANIMATION_BYTES {
                    return Err(format!(
                        "animated image is too large to decode safely ({} frames, {} MiB, limit {} MiB)",
                        info.frame_count,
                        decoded_bytes / (1024 * 1024),
                        MAX_ANIMATION_BYTES / (1024 * 1024)
                    ).into());
                }
                if decoded_bytes > lazy_threshold {
                    let frame_count = info.frame_count;
                    let seed = decode_animation_prefix(
                        bytes,
                        format,
                        crate::animation::WINDOW.min(frame_count),
                        icc_pair.as_ref(),
                    )?;
                    meta.format = format;
                    meta.width = info.width;
                    meta.height = info.height;
                    meta.frames = frame_count as u32;
                    meta.mime_override = special_mime(path);
                    let lazy = LazyAnimation::new(
                        Arc::<[u8]>::from(bytes),
                        format,
                        make_frame_processor(icc_pair),
                        frame_count as u32,
                        seed,
                    );
                    return Ok(Self::from_parts(
                        path.to_path_buf(),
                        name,
                        meta,
                        FrameStore::Lazy(lazy),
                        info.delays,
                        mode,
                    ));
                }
            }

            let scan = scan_image_animation(bytes, format, lazy_threshold, icc_pair.as_ref())?;
            let (width, height) = (scan.width, scan.height);
            let frame_count = scan.frame_count;
            let decoded_bytes = (width as u64)
                .saturating_mul(height as u64)
                .saturating_mul(4)
                .saturating_mul(frame_count as u64);
            if decoded_bytes > MAX_ANIMATION_BYTES {
                return Err(format!(
                    "animated image is too large to decode safely ({} frames, {} MiB, limit {} MiB)",
                    frame_count,
                    decoded_bytes / (1024 * 1024),
                    MAX_ANIMATION_BYTES / (1024 * 1024)
                ).into());
            }

            meta.format = format;
            meta.width = width;
            meta.height = height;
            meta.frames = frame_count as u32;
            meta.mime_override = special_mime(path);
            let delays = scan.delays;

            if scan.lazy {
                let lazy = LazyAnimation::new(
                    Arc::<[u8]>::from(bytes),
                    format,
                    make_frame_processor(icc_pair),
                    frame_count as u32,
                    scan.frames,
                );
                return Ok(Self::from_parts(
                    path.to_path_buf(),
                    name,
                    meta,
                    FrameStore::Lazy(lazy),
                    delays,
                    mode,
                ));
            }

            // `scan_image_animation` already produced BGRA frames.
            return Ok(Self::from_parts(
                path.to_path_buf(),
                name,
                meta,
                render_frames(scan.frames),
                delays,
                mode,
            ));
        }

        // APNG: frame controls are parsed up front (delays/frame count need no
        // pixels); oversized animations decode only the first window and let
        // the worker produce the rest.
        if format == ImageFormat::Png && is_apng(bytes) {
            let source = parse_apng(bytes)?;
            let frame_count = source.frames.len();
            let (width, height) = (source.header.width, source.header.height);
            let canvas_bytes = (width as u64)
                .saturating_mul(height as u64)
                .saturating_mul(4);
            let lazy = canvas_bytes.saturating_mul(frame_count as u64) > lazy_threshold;
            let delays: Vec<u32> = source.frames.iter().map(|frame| frame.delay_ms).collect();
            let transform = icc_pair
                .as_ref()
                .and_then(|(source, target)| icc_transform(source, target));

            let decode_count = if lazy {
                crate::animation::WINDOW.min(frame_count)
            } else {
                frame_count
            };
            let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 0]));
            let mut frames = Vec::with_capacity(decode_count);
            for index in 0..decode_count {
                let control = source.frames[index].clone();
                let mut frame = compose_apng_frame(bytes, &source, &control, &mut canvas)?;
                // Composed frames are RGBA; qcms expects BGRA.
                swap_rgba_to_bgra(frame.buffer_mut());
                if let Some(transform) = &transform {
                    transform.apply(frame.buffer_mut().as_mut());
                }
                frames.push(frame);
            }

            meta.format = format;
            meta.width = width;
            meta.height = height;
            meta.frames = frame_count as u32;
            meta.mime_override = special_mime(path);

            if lazy {
                let lazy = LazyAnimation::new(
                    Arc::<[u8]>::from(bytes),
                    format,
                    make_frame_processor(icc_pair),
                    frame_count as u32,
                    frames,
                );
                return Ok(Self::from_parts(
                    path.to_path_buf(),
                    name,
                    meta,
                    FrameStore::Lazy(lazy),
                    delays,
                    mode,
                ));
            }
            return Ok(Self::from_parts(
                path.to_path_buf(),
                name,
                meta,
                render_frames(frames),
                delays,
                mode,
            ));
        }

        let mut frames = decode_static(bytes, format)?;
        if let Some(target) = target {
            apply_color_conversion_decoded(&mut frames, icc.as_deref(), &target)?;
        }
        let Some(first) = frames.first() else {
            return Err("image contained no frames".to_string().into());
        };
        let (width, height) = first.dimensions();
        let decoded_bytes = (width as u64)
            .saturating_mul(height as u64)
            .saturating_mul(4)
            .saturating_mul(frames.len() as u64);
        let decode_limit = max_decoded_bytes();
        if decoded_bytes > decode_limit {
            return Err(format!(
                "image is too large to decode safely ({}x{}, limit {} MiB)",
                width,
                height,
                decode_limit / (1024 * 1024)
            )
            .into());
        }

        let frame_count = frames.len();
        let delays = vec![0; frame_count];

        meta.format = format;
        meta.width = width;
        meta.height = height;
        meta.frames = frame_count as u32;
        meta.mime_override = special_mime(path);

        let proxied = apply_proxy(&mut frames, width, height, allow_proxy);
        let mut document = Self::from_parts(
            path.to_path_buf(),
            name,
            meta,
            render_decoded_frames(frames),
            delays,
            mode,
        );
        document.is_proxy = proxied;
        Ok(document)
    }

    /// Apply a persisted rotation (0/90/180/270) to every frame. Used by the
    /// background loader so rotating does not block the UI thread.
    pub fn rotated(self, degrees: u16) -> Result<Self, ImageError> {
        match ImageTransform::for_rotation(degrees) {
            Some(transform) => self.transformed(transform),
            None => Ok(self),
        }
    }

    /// Approximate decoded memory held by this document.
    pub fn memory_estimate(&self) -> u64 {
        self.frames.memory_estimate()
    }

    /// Every texture this document currently owns.
    ///
    /// GPUI keeps a painted image in the window's sprite atlas until
    /// `drop_image` is called; releasing the document must hand these back so
    /// the GPU memory goes with them.
    pub(crate) fn render_images(&self) -> Vec<Arc<RenderImage>> {
        self.frames.images()
    }

    /// Frames a lazy decoder evicted since the last call.
    pub(crate) fn take_evicted_images(&self) -> Vec<Arc<RenderImage>> {
        self.frames.take_evicted()
    }

    /// Whether the frames are a downscaled proxy of a larger file.
    pub fn is_proxy(&self) -> bool {
        self.is_proxy
    }

    /// Proxy samples per source pixel (1.0 for full-resolution documents).
    pub fn proxy_scale(&self) -> f32 {
        if self.meta.width == 0 {
            return 1.0;
        }
        (self.decoded_width as f32 / self.meta.width as f32).min(1.0)
    }

    /// Whether the current zoom needs more detail than the proxy holds.
    pub fn needs_full_resolution(&self, scale: f32, pixel_ratio: f32) -> bool {
        self.is_proxy && self.meta.width > 0 && scale * pixel_ratio > self.proxy_scale() * 1.1
    }

    /// Reload the original file at full resolution. Used by export, copy and
    /// the zoom-triggered upgrade; returns the document unchanged when it is
    /// not a proxy.
    pub fn full_resolution(&self, rotation: u16) -> Result<Self, ImageError> {
        if !self.is_proxy {
            return Ok(self.clone());
        }
        let Some(path) = self.origin.file_path() else {
            return Ok(self.clone());
        };
        Self::load_full(path, self.color_mode)?.rotated(rotation)
    }

    /// The frame handed to `img()` for still images.
    pub fn first_render(&self) -> Option<Arc<RenderImage>> {
        self.frames.first()
    }

    /// Ask a lazily decoded animation to decode ahead of the playhead.
    pub fn prefetch_frame(&self, index: usize) {
        self.frames.prefetch(index);
    }

    /// Whether frames are decoded on demand instead of kept fully in memory.
    pub fn is_lazily_decoded(&self) -> bool {
        matches!(self.frames, FrameStore::Lazy(_))
    }

    /// Whether `index` can be rendered without waiting for the decoder.
    pub fn frame_ready(&self, index: usize) -> bool {
        self.frames.is_ready(index)
    }

    /// Return a transformed copy (rotation/mirror/flip). Animated frame delays
    /// are preserved.
    pub fn transformed(&self, transform: ImageTransform) -> Result<Self, ImageError> {
        let frames = self.frames.transformed(transform).ok_or_else(|| {
            ImageError::new(
                ImageErrorKind::Transform,
                "could not read a frame for transformation",
            )
        })?;

        let mut meta = self.meta.clone();
        let (mut decoded_width, mut decoded_height) = (self.decoded_width, self.decoded_height);
        if matches!(
            transform,
            ImageTransform::Rotate90 | ImageTransform::Rotate270
        ) {
            std::mem::swap(&mut meta.width, &mut meta.height);
            std::mem::swap(&mut decoded_width, &mut decoded_height);
        }
        meta.is_svg = false;
        Ok(Self {
            origin: self.origin.clone(),
            name: self.name.clone(),
            meta,
            frames,
            decoded_width,
            decoded_height,
            is_proxy: self.is_proxy,
            delays: self.delays.clone(),
            color_mode: self.color_mode,
        })
    }

    /// Render a single frame for the viewer's animation controls. Frames are
    /// stored individually (or fetched from the lazy window), so this is an
    /// `Arc` clone, not a pixel copy.
    pub fn frame_image(&self, index: usize) -> Option<Arc<RenderImage>> {
        self.frames.frame(index)
    }

    /// Encode one frame as PNG.
    pub fn frame_png_bytes(&self, index: usize) -> Option<Vec<u8>> {
        let rgba = self.frame_rgba(index)?;
        let mut output = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut output, ImageFormat::Png)
            .ok()?;
        Some(output.into_inner())
    }

    pub fn frame_rgba(&self, index: usize) -> Option<image::RgbaImage> {
        // Save/Copy need one exact frame, so block for lazily decoded ones.
        let frame = self.frames.frame_blocking(index)?;
        let size = frame.size(0);
        let width = u32::try_from(size.width.0).ok()?;
        let height = u32::try_from(size.height.0).ok()?;
        let mut rgba = frame.as_bytes(0)?.to_vec();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        image::RgbaImage::from_raw(width, height, rgba)
    }

    /// Encode the first frame as PNG for the clipboard.
    pub fn png_bytes(&self) -> Option<Vec<u8>> {
        self.frame_png_bytes(0)
    }

    pub fn is_animated(&self) -> bool {
        self.meta.frames > 1
    }

    /// Frame count as reported by the decoder; `None` for images without
    /// multi-frame information.
    pub fn frame_count(&self) -> Option<u32> {
        self.is_animated().then_some(self.meta.frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    static PROXY_BUDGET_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct ProxyBudgetTest;

    impl ProxyBudgetTest {
        fn new(pixels: u64) -> Self {
            set_proxy_budget_override(pixels);
            Self
        }
    }

    impl Drop for ProxyBudgetTest {
        fn drop(&mut self) {
            set_proxy_budget_override(0);
        }
    }

    fn temp_path(extension: &str) -> PathBuf {
        // Tests run in parallel; the wall clock alone can hand the same
        // nanosecond to two threads, which made them overwrite each other's
        // fixtures (a GIF test occasionally reading a PNG, and vice versa).
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "picviewer-image-test-{}-{}-{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            serial,
            extension
        ))
    }

    #[test]
    fn reads_png_metadata_and_decodes() {
        let path = temp_path("png");
        let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
        image.save(&path).unwrap();

        let meta = ImageMeta::read(&path).unwrap();
        assert_eq!((meta.width, meta.height), (7, 3));
        assert_eq!(meta.frames, 1);

        let document = ImageDocument::load(&path).unwrap();
        assert_eq!((document.meta.width, document.meta.height), (7, 3));
        assert_eq!(document.frame_count(), None);
        assert_eq!(document.first_render().unwrap().size(0).width.0, 7);
        assert_eq!(document.first_render().unwrap().size(0).height.0, 3);

        let _ = fs::remove_file(path);
    }

    #[test]
    fn loads_from_memory_and_preserves_channel_order() {
        let bytes = {
            let image = ImageBuffer::from_pixel(2, 1, Rgba([200u8, 100, 50, 255]));
            let mut output = std::io::Cursor::new(Vec::new());
            image.write_to(&mut output, ImageFormat::Png).unwrap();
            output.into_inner()
        };
        let path = temp_path("png");
        let document =
            ImageDocument::load_from_bytes(&path, &bytes, ColorSpaceMode::Disabled).unwrap();
        assert_eq!((document.meta.width, document.meta.height), (2, 1));
        assert!(matches!(document.origin, DocumentOrigin::Memory { .. }));
        assert_eq!(document.origin.file_path(), None);
        let rgba = document.frame_rgba(0).unwrap();
        assert_eq!(rgba.get_pixel(0, 0), &Rgba([200, 100, 50, 255]));

        let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
        assert!(matches!(rotated.origin, DocumentOrigin::Memory { .. }));
    }

    #[test]
    fn file_documents_report_a_real_path() {
        let path = temp_path("png");
        ImageBuffer::from_pixel(2, 2, Rgba([1u8, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert_eq!(document.origin.file_path(), Some(path.as_path()));
        assert_eq!(
            document.origin.name(),
            path.file_name().unwrap().to_str().unwrap()
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decoded_frame_swaps_rgba_to_bgra() {
        let mut frame = DecodedFrame::from_rgba(1, 1, vec![1, 2, 3, 4]).unwrap();
        assert_eq!(frame.bgra_mut(), &[3, 2, 1, 4]);
        assert!(DecodedFrame::from_rgba(2, 2, vec![0; 3]).is_none());
    }

    #[test]
    fn transforms_swap_dimensions_for_quarter_turns() {
        let path = temp_path("png");
        let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
        image.save(&path).unwrap();
        let document = ImageDocument::load(&path).unwrap();

        let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
        assert_eq!((rotated.meta.width, rotated.meta.height), (3, 7));
        let mirrored = document.transformed(ImageTransform::Mirror).unwrap();
        assert_eq!((mirrored.meta.width, mirrored.meta.height), (7, 3));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn gif_frame_delays_are_interpreted_as_milliseconds() {
        use image::{Delay, Frame, ImageBuffer, Rgba};

        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let make = |color| {
                Frame::from_parts(
                    ImageBuffer::from_pixel(2, 2, Rgba(color)),
                    0,
                    0,
                    // 100 ms, the unit `numer_denom_ms` reports back.
                    Delay::from_numer_denom_ms(100, 1),
                )
            };
            encoder
                .encode_frames(vec![make([255, 0, 0, 255]), make([0, 0, 255, 255])])
                .unwrap();
        }
        let path = temp_path("gif");
        fs::write(&path, &bytes).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        // A 100 ms frame must stay 100 ms; the old conversion multiplied by
        // 1000 and turned it into 100 seconds.
        assert_eq!(document.delays, vec![100, 100]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decodes_animated_gif_and_frame_images() {
        use image::{Delay, Frame, ImageBuffer, Rgba};

        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let make = |color| {
                Frame::from_parts(
                    ImageBuffer::from_pixel(4, 3, Rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1000),
                )
            };
            encoder
                .encode_frames(vec![make([255, 0, 0, 255]), make([0, 0, 255, 255])])
                .unwrap();
        }
        let path = temp_path("gif");
        fs::write(&path, &bytes).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert!(document.is_animated());
        assert_eq!(document.meta.frames, 2);
        assert_eq!(document.delays.len(), 2);
        let frame = document.frame_image(1).unwrap();
        assert_eq!(frame.size(0).width.0, 4);
        assert_eq!(frame.size(0).height.0, 3);
        assert!(document.frame_png_bytes(1).is_some());
        let _ = fs::remove_file(path);
    }

    /// One frame of the synthesised APNG used by the tests.
    struct ApngTestFrame {
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        x: u32,
        y: u32,
        delay_ms: u16,
        dispose: u8,
        blend: u8,
    }

    /// Build an APNG by wrapping still PNG frames in animation chunks.
    fn apng_bytes(canvas: (u32, u32), frames: &[ApngTestFrame]) -> Vec<u8> {
        apng_bytes_declaring(canvas, frames, frames.len() as u32)
    }

    /// Like [`apng_bytes`], but writes an arbitrary `acTL` frame count so
    /// oversized declarations can be tested cheaply.
    fn apng_bytes_declaring(
        canvas: (u32, u32),
        frames: &[ApngTestFrame],
        declared_frames: u32,
    ) -> Vec<u8> {
        let encode = |width: u32, height: u32, pixels: Vec<u8>| -> Vec<u8> {
            let buffer = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, pixels)
                .expect("frame buffer size");
            let mut out = Vec::new();
            image::DynamicImage::ImageRgba8(buffer)
                .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
                .unwrap();
            out
        };
        let idat_of = |png: &[u8]| -> Vec<u8> {
            let mut data = Vec::new();
            for chunk in png_chunks(png).unwrap() {
                if &chunk.kind == b"IDAT" {
                    data.extend_from_slice(chunk.data);
                }
            }
            data
        };

        let mut out = Vec::new();
        out.extend_from_slice(&PNG_SIGNATURE);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&canvas.0.to_be_bytes());
        ihdr[4..8].copy_from_slice(&canvas.1.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        let mut actl = [0u8; 8];
        actl[0..4].copy_from_slice(&declared_frames.to_be_bytes());
        push_png_chunk(&mut out, b"acTL", &actl);

        for (index, frame) in frames.iter().enumerate() {
            let mut control = Vec::new();
            control.extend_from_slice(&(index as u32).to_be_bytes());
            control.extend_from_slice(&frame.width.to_be_bytes());
            control.extend_from_slice(&frame.height.to_be_bytes());
            control.extend_from_slice(&frame.x.to_be_bytes());
            control.extend_from_slice(&frame.y.to_be_bytes());
            control.extend_from_slice(&frame.delay_ms.to_be_bytes());
            control.extend_from_slice(&1000u16.to_be_bytes());
            control.push(frame.dispose);
            control.push(frame.blend);
            push_png_chunk(&mut out, b"fcTL", &control);

            let png = encode(frame.width, frame.height, frame.pixels.clone());
            let data = idat_of(&png);
            if index == 0 {
                push_png_chunk(&mut out, b"IDAT", &data);
            } else {
                let mut fdat = Vec::new();
                fdat.extend_from_slice(&(index as u32 + 1).to_be_bytes());
                fdat.extend_from_slice(&data);
                push_png_chunk(&mut out, b"fdAT", &fdat);
            }
        }
        push_png_chunk(&mut out, b"IEND", &[]);
        out
    }

    fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&color);
        }
        pixels
    }

    #[test]
    fn decodes_animated_apng_with_delays() {
        // (pixels, width, height, x, y, delay_ms, dispose, blend)
        let apng = apng_bytes(
            (4, 3),
            &[
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 250,
                    dispose: 0,
                    blend: 0,
                },
            ],
        );
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let document = ImageDocument::load(&path).unwrap();

        assert!(document.is_animated());
        assert_eq!(document.meta.frames, 2);
        assert_eq!((document.meta.width, document.meta.height), (4, 3));
        assert_eq!(document.delays, vec![100, 250]);

        // Second frame is BGRA blue, not the first frame's red.
        let frame = document.frame_image(1).unwrap();
        let bytes = frame.as_bytes(0).unwrap();
        assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);

        // Frames are stored individually: looking one up is an Arc clone, and
        // distinct frames are distinct allocations.
        let first_again = document.frame_image(0).unwrap();
        let first = document.frame_image(0).unwrap();
        assert!(Arc::ptr_eq(&first, &first_again));
        assert!(!Arc::ptr_eq(&first, &frame));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn composites_apng_subframes_with_over_blend() {
        // A full red canvas, then a half-transparent green 2x2 patch at (1,1).
        let apng = apng_bytes(
            (4, 4),
            &[
                ApngTestFrame {
                    pixels: solid_rgba(4, 4, [255, 0, 0, 255]),
                    width: 4,
                    height: 4,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
                ApngTestFrame {
                    pixels: solid_rgba(2, 2, [0, 255, 0, 128]),
                    width: 2,
                    height: 2,
                    x: 1,
                    y: 1,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 1,
                },
            ],
        );
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let document = ImageDocument::load(&path).unwrap();

        let frame = document.frame_image(1).unwrap();
        let bytes = frame.as_bytes(0).unwrap();
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let offset = ((y * 4 + x) * 4) as usize;
            bytes[offset..offset + 4].try_into().unwrap()
        };
        // Outside the patch the red background is untouched (BGRA).
        assert_eq!(pixel(0, 0), [0, 0, 255, 255]);
        // Inside the patch green is blended over red.
        let blended = pixel(1, 1);
        assert_eq!(blended[3], 255);
        assert!((blended[0] as i32).abs() <= 2, "blue={}", blended[0]);
        assert!((blended[1] as i32 - 128).abs() <= 2, "green={}", blended[1]);
        assert!((blended[2] as i32 - 127).abs() <= 2, "red={}", blended[2]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn maps_persisted_rotation_to_transform() {
        assert!(ImageTransform::for_rotation(0).is_none());
        assert!(matches!(
            ImageTransform::for_rotation(90),
            Some(ImageTransform::Rotate90)
        ));
        assert!(matches!(
            ImageTransform::for_rotation(180),
            Some(ImageTransform::Rotate180)
        ));
        assert!(matches!(
            ImageTransform::for_rotation(270),
            Some(ImageTransform::Rotate270)
        ));
        // Degrees wrap around the circle.
        assert!(matches!(
            ImageTransform::for_rotation(450),
            Some(ImageTransform::Rotate90)
        ));
        assert!(ImageTransform::for_rotation(360).is_none());
    }

    #[test]
    fn rotated_documents_swap_dimensions() {
        let path = temp_path("png");
        let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
        image.save(&path).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        let rotated = document.rotated(90).unwrap();
        assert_eq!((rotated.meta.width, rotated.meta.height), (3, 7));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn static_png_still_decodes_as_one_frame() {
        let path = temp_path("png");
        let buffer = image::ImageBuffer::from_pixel(3, 2, image::Rgba([1u8, 2, 3, 255]));
        image::DynamicImage::ImageRgba8(buffer).save(&path).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert!(!document.is_animated());
        assert_eq!(document.meta.frames, 1);
        let _ = fs::remove_file(path);
    }

    fn animated_gif_bytes(frames: usize) -> Vec<u8> {
        use image::{Delay, Frame, ImageBuffer, Rgba};

        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            let list: Vec<Frame> = (0..frames)
                .map(|index| {
                    let color = [(index * 30) as u8, 40, 210, 255];
                    Frame::from_parts(
                        ImageBuffer::from_pixel(4, 3, Rgba(color)),
                        0,
                        0,
                        Delay::from_numer_denom_ms(100, 1),
                    )
                })
                .collect();
            encoder.encode_frames(list).unwrap();
        }
        bytes
    }

    fn push_riff_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(fourcc);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    }

    #[test]
    fn apng_parser_survives_truncated_and_mutated_input() {
        let bytes = apng_bytes(
            (4, 3),
            &[0, 1, 2].map(|index| ApngTestFrame {
                pixels: solid_rgba(4, 3, [index * 60, 10, 200, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            }),
        );

        for end in (0..=bytes.len()).step_by(19) {
            let _ = parse_apng(&bytes[..end]);
            let _ = is_apng(&bytes[..end]);
        }

        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..300 {
            let mut copy = bytes.clone();
            for _ in 0..3 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let index = (state as usize) % copy.len();
                copy[index] ^= ((state >> 33) as u8) | 1;
            }
            let _ = parse_apng(&copy);
        }
    }

    #[test]
    fn gif_metadata_survives_truncated_and_mutated_input() {
        let bytes = animated_gif_bytes(4);
        for end in (0..=bytes.len()).step_by(11) {
            let _ = gif_animation_meta(&bytes[..end]);
        }
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        for _ in 0..300 {
            let mut copy = bytes.clone();
            for _ in 0..3 {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let index = (state as usize) % copy.len();
                copy[index] ^= ((state >> 33) as u8) | 1;
            }
            let _ = gif_animation_meta(&copy);
        }
    }

    #[test]
    fn gif_metadata_matches_the_decoded_timeline() {
        let bytes = animated_gif_bytes(5);
        let meta = gif_animation_meta(&bytes).expect("GIF metadata");
        assert_eq!(meta.frame_count, 5);
        assert_eq!(meta.delays, vec![100; 5]);
        assert_eq!((meta.width, meta.height), (4, 3));

        let path = temp_path("gif");
        fs::write(&path, &bytes).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert_eq!(document.delays, meta.delays);
        assert_eq!(document.meta.frames, meta.frame_count as u32);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn webp_metadata_reads_vp8x_and_anmf() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"WEBP");

        let mut vp8x = vec![0u8; 10];
        vp8x[0] = 0x02; // animation flag
        vp8x[4..7].copy_from_slice(&9u32.to_le_bytes()[0..3]); // canvas 10x7
        vp8x[7..10].copy_from_slice(&6u32.to_le_bytes()[0..3]);
        push_riff_chunk(&mut bytes, b"VP8X", &vp8x);

        let mut anmf = vec![0u8; 16];
        anmf[12..15].copy_from_slice(&250u32.to_le_bytes()[0..3]);
        push_riff_chunk(&mut bytes, b"ANMF", &anmf);
        anmf[12..15].copy_from_slice(&0u32.to_le_bytes()[0..3]);
        push_riff_chunk(&mut bytes, b"ANMF", &anmf);

        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());

        let meta = webp_animation_meta(&bytes).expect("WebP metadata");
        assert_eq!((meta.width, meta.height), (10, 7));
        assert_eq!(meta.frame_count, 2);
        assert_eq!(meta.delays, vec![250, 100]);
    }

    #[test]
    fn large_animations_are_decoded_lazily() {
        let bytes = animated_gif_bytes(8);
        let path = temp_path("gif");
        fs::write(&path, &bytes).unwrap();

        // Default threshold: the whole animation fits, so it stays eager.
        let eager = ImageDocument::load(&path).unwrap();
        assert!(!eager.is_lazily_decoded());
        assert_eq!(eager.meta.frames, 8);

        // A one-byte threshold forces the lazy path.
        let lazy = ImageDocument::load_with_threshold(&path, ColorSpaceMode::Disabled, 1).unwrap();
        assert!(lazy.is_lazily_decoded());
        assert_eq!(lazy.meta.frames, 8);
        assert_eq!((lazy.meta.width, lazy.meta.height), (4, 3));
        assert_eq!(lazy.delays, vec![100; 8]);

        // The first frames are seeded, so rendering starts immediately (BGRA).
        let first = lazy.frame_image(0).expect("seeded first frame");
        let first_pixels = first.as_bytes(0).unwrap();
        assert_eq!(&first_pixels[0..4], &[210, 40, 0, 255]);

        // Frame 7 lies beyond the seed window; `frame_rgba` blocks until the
        // worker has decoded it (this is the Save Frame As / Copy path).
        let seventh = lazy.frame_rgba(7).expect("worker decoded frame 7");
        let pixel = seventh.get_pixel(0, 0);
        assert!((pixel[0] as i32 - 210).abs() <= 3, "red={}", pixel[0]);
        assert_eq!(pixel[1], 40);
        assert_eq!(pixel[2], 210);

        // The render path always has something to show while decoding.
        lazy.prefetch_frame(6);
        assert!(lazy.frame_image(6).is_some());
        assert!(
            lazy.frame_png_bytes(7).is_some(),
            "Save Frame As encodes a lazy frame"
        );

        // Seeking backwards restarts the decoder from frame 0.
        let restart = lazy.frame_rgba(0).expect("worker restarted at frame 0");
        assert_eq!(restart.get_pixel(0, 0)[1], 40);

        // Rotating a lazy animation keeps it lazy and swaps the dimensions.
        let rotated = lazy.rotated(90).unwrap();
        assert!(rotated.is_lazily_decoded());
        assert_eq!((rotated.meta.width, rotated.meta.height), (3, 4));
        assert!(rotated.frame_image(2).is_some());
        // Frames decoded *after* the rotation are transformed by the worker.
        let rotated_seventh = rotated.frame_rgba(7).expect("rotated frame 7");
        assert_eq!(rotated_seventh.dimensions(), (3, 4));

        let _ = fs::remove_file(path);
    }

    #[test]
    fn large_apngs_are_decoded_lazily() {
        let mut list = Vec::new();
        for index in 0..8u8 {
            list.push(ApngTestFrame {
                pixels: solid_rgba(4, 3, [index * 20, 10, 200, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            });
        }
        let apng = apng_bytes((4, 3), &list);
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();

        let lazy = ImageDocument::load_with_threshold(&path, ColorSpaceMode::Disabled, 1).unwrap();
        assert!(lazy.is_lazily_decoded());
        assert_eq!(lazy.meta.frames, 8);
        assert_eq!(lazy.delays, vec![100; 8]);

        // Readiness drives the buffering indicator: the seeded window is
        // ready, later frames are not until the worker decodes them.
        assert!(lazy.frame_ready(0));
        assert!(!lazy.frame_ready(7));

        // Seeded first frame is BGRA (RGBA [0,10,200] -> [200,10,0]).
        let first = lazy.frame_image(0).unwrap();
        assert_eq!(&first.as_bytes(0).unwrap()[0..4], &[200, 10, 0, 255]);

        // Frame 7 is composed by the worker.
        let seventh = lazy.frame_rgba(7).unwrap();
        assert!(lazy.frame_ready(7));
        let pixel = seventh.get_pixel(0, 0);
        assert_eq!((pixel[0], pixel[1], pixel[2]), (140, 10, 200));

        // Rotation keeps laziness and transforms worker-decoded frames.
        let rotated = lazy.rotated(90).unwrap();
        assert!(rotated.is_lazily_decoded());
        assert_eq!((rotated.meta.width, rotated.meta.height), (3, 4));
        let rotated_seventh = rotated.frame_rgba(7).unwrap();
        assert_eq!(rotated_seventh.dimensions(), (3, 4));

        let _ = fs::remove_file(path);
    }

    /// Encode a solid RGBA PNG and return just its IDAT payload.
    fn png_idat(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let buffer = image::ImageBuffer::from_pixel(width, height, image::Rgba(color));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let mut idat = Vec::new();
        for chunk in png_chunks(&png).unwrap() {
            if &chunk.kind == b"IDAT" {
                idat.extend_from_slice(chunk.data);
            }
        }
        idat
    }

    fn apng_header(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&PNG_SIGNATURE);
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        push_png_chunk(&mut out, b"IHDR", &ihdr);
        out
    }

    fn apng_control(index: u32, width: u32, height: u32, x: u32, y: u32) -> Vec<u8> {
        let mut control = Vec::new();
        control.extend_from_slice(&index.to_be_bytes());
        control.extend_from_slice(&width.to_be_bytes());
        control.extend_from_slice(&height.to_be_bytes());
        control.extend_from_slice(&x.to_be_bytes());
        control.extend_from_slice(&y.to_be_bytes());
        control.extend_from_slice(&100u16.to_be_bytes());
        control.extend_from_slice(&1000u16.to_be_bytes());
        control.push(0);
        control.push(0);
        control
    }

    #[test]
    fn rejects_apng_frame_outside_the_canvas() {
        let apng = apng_bytes(
            (4, 3),
            &[ApngTestFrame {
                pixels: solid_rgba(4, 3, [1, 2, 3, 255]),
                width: 4,
                height: 3,
                x: 2,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            }],
        );
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let error = match ImageDocument::load(&path) {
            Ok(_) => panic!("out-of-canvas frame must be rejected"),
            Err(error) => error,
        };
        // The `png` crate rejects out-of-bounds APNG subframes before our own
        // validation runs; either message is an acceptable rejection.
        assert!(
            error.to_string().contains("outside the canvas")
                || error.to_string().contains("out-of-bounds"),
            "{error}"
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_truncated_apng() {
        let mut apng = apng_bytes(
            (4, 3),
            &[
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
            ],
        );
        // Cut into the second frame's compressed data, not just the IEND tail.
        apng.truncate(apng.len() / 2);
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        assert!(ImageDocument::load(&path).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_apng_without_pixel_data() {
        let mut apng = apng_header(4, 3);
        let mut actl = [0u8; 8];
        actl[0..4].copy_from_slice(&1u32.to_be_bytes());
        push_png_chunk(&mut apng, b"acTL", &actl);
        push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
        push_png_chunk(&mut apng, b"IEND", &[]);
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let error = match ImageDocument::load(&path) {
            Ok(_) => panic!("APNG without pixel data must be rejected"),
            Err(error) => error,
        };
        assert!(!error.to_string().is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn rejects_short_fdat_payload() {
        let mut apng = apng_header(4, 3);
        let mut actl = [0u8; 8];
        actl[0..4].copy_from_slice(&2u32.to_be_bytes());
        push_png_chunk(&mut apng, b"acTL", &actl);
        push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
        push_png_chunk(&mut apng, b"IDAT", &png_idat(4, 3, [255, 0, 0, 255]));
        push_png_chunk(&mut apng, b"fcTL", &apng_control(1, 4, 3, 0, 0));
        // fdAT must carry a 4-byte sequence number before its payload.
        push_png_chunk(&mut apng, b"fdAT", &[0, 0]);
        push_png_chunk(&mut apng, b"IEND", &[]);
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let error = match ImageDocument::load(&path) {
            Ok(_) => panic!("short fdAT must be rejected"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("truncated fdAT"), "{error}");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn accepts_idat_split_into_multiple_chunks() {
        let idat = png_idat(4, 3, [10, 20, 30, 255]);
        let (first, second) = idat.split_at(idat.len() / 2);
        let mut apng = apng_header(4, 3);
        let mut actl = [0u8; 8];
        actl[0..4].copy_from_slice(&1u32.to_be_bytes());
        push_png_chunk(&mut apng, b"acTL", &actl);
        push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
        push_png_chunk(&mut apng, b"IDAT", first);
        push_png_chunk(&mut apng, b"IDAT", second);
        push_png_chunk(&mut apng, b"IEND", &[]);

        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert_eq!(document.meta.frames, 1);
        let frame = document.frame_image(0).unwrap();
        assert_eq!(&frame.as_bytes(0).unwrap()[0..4], &[30, 20, 10, 255]);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn reports_broken_images() {
        let path = temp_path("png");
        fs::write(&path, b"this is not an image").unwrap();
        assert!(ImageMeta::read(&path).is_err());
        assert!(ImageDocument::load(&path).is_err());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decodes_svg_to_a_render_image() {
        let path = temp_path("svg");
        fs::write(
            &path,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="red"/></svg>"#,
        )
        .unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert_eq!((document.meta.width, document.meta.height), (64, 32));
        assert_eq!(document.meta.frames, 1);
        assert!(document.first_render().unwrap().size(0).width.0 > 0);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decodes_the_bundled_demo_jpeg() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let document = ImageDocument::load(&path).unwrap();
        assert!(document.meta.width > 0);
        assert!(document.meta.height > 0);
        assert_eq!(document.frame_count(), None);
    }

    #[test]
    fn parses_svg_dimensions() {
        let path = temp_path("svg");
        fs::write(
            &path,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"></svg>"#,
        )
        .unwrap();
        let meta = ImageMeta::read(&path).unwrap();
        assert_eq!((meta.width, meta.height), (120, 80));
        assert!(meta.is_svg);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn color_mode_maps_setting_values() {
        assert_eq!(ColorSpaceMode::from_setting(0), ColorSpaceMode::Disabled);
        assert_eq!(ColorSpaceMode::from_setting(1), ColorSpaceMode::AutoDetect);
        assert_eq!(ColorSpaceMode::from_setting(2), ColorSpaceMode::Srgb);
        assert_eq!(ColorSpaceMode::from_setting(3), ColorSpaceMode::DisplayP3);
        assert_eq!(ColorSpaceMode::from_setting(99), ColorSpaceMode::Disabled);
    }

    #[test]
    fn srgb_target_leaves_srgb_pixels_alone() {
        let mut frame = Frame::new(ImageBuffer::from_pixel(2, 2, Rgba([10u8, 20, 30, 255])));
        let target = ColorProfile::srgb();
        // No embedded profile and an sRGB target: no conversion is needed.
        apply_color_conversion(std::slice::from_mut(&mut frame), None, &target).unwrap();
        assert_eq!(frame.buffer().get_pixel(0, 0).0, [10, 20, 30, 255]);
    }

    #[test]
    fn sniffs_known_image_signatures() {
        assert_eq!(sniff_image(&PNG_SIGNATURE), Some("image/png"));
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xDB]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a...."), Some("image/gif"));
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBPVP8 ");
        assert_eq!(sniff_image(&webp), Some("image/webp"));
        let mut avif = vec![0, 0, 0, 0];
        avif.extend_from_slice(b"ftypavif");
        assert_eq!(sniff_image(&avif), Some("image/avif"));
        let mut heic = vec![0, 0, 0, 0];
        heic.extend_from_slice(b"ftypheic");
        assert_eq!(sniff_image(&heic), Some("image/heic"));
        assert_eq!(
            sniff_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
            Some("image/svg+xml")
        );
        assert_eq!(sniff_image(b"this is not an image"), None);
    }

    #[test]
    fn recognises_supported_extensions() {
        assert!(is_image_path(Path::new("photo.JPG")));
        assert!(is_image_path(Path::new("animation.webp")));
        assert!(is_image_path(Path::new("vector.svg")));
        assert!(!is_image_path(Path::new("notes.txt")));
        assert!(is_image_path(Path::new("photo.heic")));
        assert!(is_image_path(Path::new("photo.avif")));
        assert!(is_image_path(Path::new("photo.jxl")));
        assert!(is_image_path(Path::new("photo.jp2")));
        // Extra extensions qView advertises beyond the decoders' own lists.
        assert!(is_image_path(Path::new("vector.svgz")));
        assert!(is_image_path(Path::new("photo.heics")));
        assert!(is_image_path(Path::new("photo.heifs")));
        assert!(is_image_path(Path::new("photo.hif")));
        assert!(is_image_path(Path::new("photo.jpe")));
        assert!(is_image_path(Path::new("photo.jfi")));
    }

    #[test]
    fn rejects_apng_declaring_too_many_frames() {
        let apng = apng_bytes_declaring(
            (4, 3),
            &[ApngTestFrame {
                pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            }],
            MAX_ANIMATION_FRAMES as u32 + 1,
        );
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let error = match ImageDocument::load(&path) {
            Ok(_) => panic!("oversized frame declaration should fail"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("too many frames"), "{error}");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn ignores_bytes_after_apng_iend() {
        let mut apng = apng_bytes(
            (4, 3),
            &[
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
                ApngTestFrame {
                    pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                    width: 4,
                    height: 3,
                    x: 0,
                    y: 0,
                    delay_ms: 100,
                    dispose: 0,
                    blend: 0,
                },
            ],
        );
        // Some editors append trailers after IEND.
        apng.extend_from_slice(b"trailing junk");
        let path = temp_path("png");
        fs::write(&path, &apng).unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert!(document.is_animated());
        assert_eq!(document.meta.frames, 2);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn metadata_can_reuse_decoded_bytes() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let bytes = fs::read(&path).unwrap();
        let from_path = ImageMeta::read(&path).unwrap();
        let from_bytes = ImageMeta::read_with_bytes(&path, &bytes).unwrap();
        assert_eq!(
            (from_path.width, from_path.height),
            (from_bytes.width, from_bytes.height)
        );
        assert_eq!(from_path.format, from_bytes.format);
    }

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
    fn jpeg_proxy_path_can_skip_the_full_decode_limit() {
        assert!(jpeg_proxy_skips_limit(true, ImageFormat::Jpeg));
        assert!(!jpeg_proxy_skips_limit(false, ImageFormat::Jpeg));
        assert!(!jpeg_proxy_skips_limit(true, ImageFormat::Png));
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
        let path = temp_path("jpg");
        image::RgbImage::from_pixel(200, 100, image::Rgb([10, 20, 30]))
            .save(&path)
            .unwrap();
        let bytes = fs::read(&path).unwrap();
        let frames = decode_jpeg_scaled(&bytes, 2_000).expect("scaled JPEG decode");
        let (width, height) = frames[0].dimensions();
        assert!(width < 200);
        assert!(width as u64 * height as u64 <= 2_000 + 2 * 200);
        let _ = fs::remove_file(path);
    }

    #[test]
    #[ignore = "allocates a ~30MP JPEG"]
    fn huge_jpegs_use_scaled_decoding() {
        let _lock = PROXY_BUDGET_LOCK.lock().unwrap();
        let _budget = ProxyBudgetTest::new(4_000_000);
        let path = temp_path("jpg");
        image::RgbImage::from_pixel(6000, 5000, image::Rgb([1, 2, 3]))
            .save(&path)
            .unwrap();
        let document = ImageDocument::load(&path).unwrap();
        assert!(document.is_proxy());
        assert_eq!((document.meta.width, document.meta.height), (6000, 5000));
        assert!(
            document.decoded_width as u64 * document.decoded_height as u64 <= 4_000_000 + 2 * 7000
        );
        let full = document.full_resolution(0).unwrap();
        assert!(!full.is_proxy());
        let _ = fs::remove_file(path);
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

    #[test]
    fn proxy_documents_upgrade_and_transform() {
        let path = temp_path("png");
        let image = ImageBuffer::from_pixel(4, 3, Rgba([10u8, 20, 30, 255]));
        image.save(&path).unwrap();
        let mut document = ImageDocument::load(&path).unwrap();
        // Simulate a 4000x3000 source stored as a 2000x1500 proxy.
        document.meta.width = 4000;
        document.meta.height = 3000;
        document.decoded_width = 2000;
        document.decoded_height = 1500;
        document.is_proxy = true;

        assert!(document.is_proxy());
        assert!((document.proxy_scale() - 0.5).abs() < f32::EPSILON);
        assert!(document.needs_full_resolution(1.0, 1.0));
        assert!(!document.needs_full_resolution(0.4, 1.0));

        let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
        assert!(rotated.is_proxy());
        assert_eq!(
            (rotated.decoded_width, rotated.decoded_height),
            (1500, 2000)
        );
        assert_eq!((rotated.meta.width, rotated.meta.height), (3000, 4000));

        let full = document.full_resolution(0).unwrap();
        assert!(!full.is_proxy());
        assert_eq!((full.meta.width, full.meta.height), (4, 3));
        let _ = fs::remove_file(path);
    }

    #[test]
    #[ignore = "allocates a ~30MP fixture"]
    fn huge_stills_are_downscaled_to_a_proxy() {
        let _lock = PROXY_BUDGET_LOCK.lock().unwrap();
        let _budget = ProxyBudgetTest::new(4_000_000);
        let path = temp_path("png");
        let image = ImageBuffer::from_pixel(6000, 5000, Rgba([1u8, 2, 3, 255]));
        image.save(&path).unwrap();

        let document = ImageDocument::load(&path).unwrap();
        assert!(document.is_proxy());
        assert_eq!((document.meta.width, document.meta.height), (6000, 5000));
        assert!(
            document.decoded_width as u64 * document.decoded_height as u64 <= 4_000_000 + 2 * 6000
        );

        let full = document.full_resolution(0).unwrap();
        assert!(!full.is_proxy());
        assert_eq!((full.meta.width, full.meta.height), (6000, 5000));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn decoded_frames_can_be_downscaled_for_proxies() {
        let frame = DecodedFrame::from_rgba(4, 2, vec![0; 4 * 2 * 4]).unwrap();
        let resized = frame.resized(2, 1).unwrap();
        assert_eq!(resized.dimensions(), (2, 1));
    }
}
