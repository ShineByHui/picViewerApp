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

use crate::animation::{DEFAULT_LAZY_THRESHOLD, FrameProcessorFactory, FrameStore, LazyAnimation};
use gpui_kit::{DevicePixels, RenderImage, Size, SvgRenderer, SvgSize};
use image::{
    DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

/// qView sets Qt's allocation limit to 8192 MiB. Use the same ceiling for a
/// single decoded frame; animated frames are checked after decoding as well.
const MAX_DECODED_BYTES: u64 = 8192 * 1024 * 1024;

/// Animated images are kept fully decoded in memory, so their budget has to be
/// enforced *while* decoding. qView plays them lazily through `QMovie`, which
/// is why it needs no equivalent limit.
const MAX_ANIMATION_FRAMES: usize = 10_000;
/// 2 GiB matches the extended preload cache budget and leaves headroom on
/// machines that also hold still images and textures.
const MAX_ANIMATION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// SVGs are rasterized once at load time. qView uses the largest screen
/// dimension; 4096 px is a close, memory-bounded approximation. Small SVGs are
/// upscaled at most 32x so icons do not allocate huge textures.
const SVG_TARGET_LONGEST_SIDE: f32 = 4096.0;
const SVG_MAX_UPSCALE: f32 = 32.0;

/// Metadata shared by the viewer, the title bar and the File Info dialog.
#[derive(Clone, Debug)]
pub struct ImageMeta {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
    pub is_svg: bool,
    pub mime_override: Option<&'static str>,
}

impl ImageMeta {
    /// Read image dimensions without decoding all pixels.
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::read_inner(path, None)
    }

    /// Like [`ImageMeta::read`], but reuses bytes the caller already read for
    /// decoding, so special formats are not loaded from disk twice.
    pub fn read_with_bytes(path: &Path, bytes: &[u8]) -> Result<Self, String> {
        Self::read_inner(path, Some(bytes))
    }

    fn read_inner(path: &Path, known_bytes: Option<&[u8]>) -> Result<Self, String> {
        register_decoder_hooks();
        let metadata =
            fs::metadata(path).map_err(|err| format!("could not read metadata: {err}"))?;
        let file_size = metadata.len();
        let modified = metadata.modified().ok();

        if is_avif(path) {
            let bytes = image_bytes(path, known_bytes)?;
            let decoded = avif_rust::image_from_bytes(&bytes)
                .map_err(|error| format!("AVIF decode failed: {error}"))?;
            return Ok(Self {
                format: ImageFormat::Png,
                width: u32::try_from(decoded.width).unwrap_or(0),
                height: u32::try_from(decoded.height).unwrap_or(0),
                frames: 1,
                file_size,
                modified,
                is_svg: false,
                mime_override: Some("image/avif"),
            });
        }

        if is_jxl(path) || is_jp2(path) {
            let bytes = image_bytes(path, known_bytes)?;
            let (width, height) = if is_jxl(path) {
                let image = jxl_oxide::JxlImage::builder()
                    .read(Cursor::new(bytes.as_ref()))
                    .map_err(|error| format!("JXL header error: {error}"))?;
                (image.width(), image.height())
            } else {
                let image = hayro_jpeg2000::Image::new(
                    bytes.as_ref(),
                    &hayro_jpeg2000::DecodeSettings::default(),
                )
                .map_err(|error| format!("JP2 header error: {error}"))?;
                (image.width(), image.height())
            };
            return Ok(Self {
                format: ImageFormat::Png,
                width,
                height,
                frames: 1,
                file_size,
                modified,
                is_svg: false,
                mime_override: special_mime(path),
            });
        }

        if is_heic(path) {
            let bytes = image_bytes(path, known_bytes)?;
            let info = heic_decoder::probe(&bytes)
                .map_err(|error| format!("HEIC probe failed: {error}"))?;
            return Ok(Self {
                format: ImageFormat::Png,
                width: u32::try_from(info.width).unwrap_or(0),
                height: u32::try_from(info.height).unwrap_or(0),
                frames: 1,
                file_size,
                modified,
                is_svg: false,
                mime_override: Some("image/heic"),
            });
        }

        if is_svg(path) {
            let bytes = image_bytes(path, known_bytes)?;
            let (width, height) = svg_dimensions(&bytes)?;
            return Ok(Self {
                format: ImageFormat::from_extension("svg").unwrap_or(ImageFormat::Png),
                width,
                height,
                frames: 1,
                file_size,
                modified,
                is_svg: true,
                mime_override: None,
            });
        }

        let (format, width, height, orientation) = match known_bytes {
            Some(bytes) => format_and_dimensions(ImageReader::new(Cursor::new(bytes)))?,
            None => format_and_dimensions(
                ImageReader::open(path).map_err(|err| format!("could not open image: {err}"))?,
            )?,
        };
        let (width, height) = oriented_dimensions(width, height, orientation);

        Ok(Self {
            format,
            width,
            height,
            frames: 1,
            file_size,
            modified,
            is_svg: false,
            mime_override: special_mime(path),
        })
    }
}

/// Return the file contents, reusing `known` when the caller already has them.
fn image_bytes<'a>(path: &Path, known: Option<&'a [u8]>) -> Result<Cow<'a, [u8]>, String> {
    match known {
        Some(bytes) => Ok(Cow::Borrowed(bytes)),
        None => fs::read(path)
            .map(Cow::Owned)
            .map_err(|err| format!("could not read file: {err}")),
    }
}

/// Read the format, dimensions and EXIF orientation from a reader that may be
/// either a file or an in-memory buffer.
fn format_and_dimensions<R: BufRead + Seek>(
    reader: ImageReader<R>,
) -> Result<(ImageFormat, u32, u32, Orientation), String> {
    let reader = reader
        .with_guessed_format()
        .map_err(|err| format!("could not detect image format: {err}"))?;
    let format = reader
        .format()
        .ok_or_else(|| "unsupported or unknown image format".to_string())?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("could not create decoder: {err}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let (width, height) = decoder.dimensions();
    Ok((format, width, height, orientation))
}

/// A fully decoded image. `render` is ready for GPUI's `img()` element.
#[derive(Clone)]
pub struct ImageDocument {
    pub path: PathBuf,
    pub name: String,
    pub meta: ImageMeta,
    /// One `RenderImage` per frame (or a lazily decoded store for big
    /// animations). Frame lookups hand out `Arc` clones, never pixel copies.
    frames: FrameStore,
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

/// Wrap raw RGBA pixels (e.g. an application icon) in a `RenderImage`.
pub fn render_image_from_rgba(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    if rgba.len()
        != (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
    {
        return None;
    }
    swap_rgba_to_bgra_bytes(&mut rgba);
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

fn swap_rgba_to_bgra_bytes(buffer: &mut [u8]) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

fn render_frames(frames: Vec<Frame>) -> FrameStore {
    FrameStore::All(
        frames
            .into_iter()
            .map(|frame| Arc::new(RenderImage::new(vec![frame])))
            .collect(),
    )
}

impl ImageDocument {
    /// Decode an image with color conversion disabled.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_with(path, ColorSpaceMode::Disabled)
    }

    /// Decode an image, converting into `mode`'s target color space when the
    /// decoder exposes an ICC profile.
    pub fn load_with(path: &Path, mode: ColorSpaceMode) -> Result<Self, String> {
        Self::load_with_inner(path, mode, DEFAULT_LAZY_THRESHOLD, None)
    }

    /// Same as [`ImageDocument::load_with`], but reuses a header probe the
    /// caller already performed (preloading probes for size before decoding).
    pub fn load_with_known_meta(
        path: &Path,
        mode: ColorSpaceMode,
        meta: ImageMeta,
    ) -> Result<Self, String> {
        Self::load_with_inner(path, mode, DEFAULT_LAZY_THRESHOLD, Some(meta))
    }

    /// `lazy_threshold` is the decoded size above which an animated GIF/WebP is
    /// decoded on demand instead of fully materialised. Tests lower it to
    /// exercise the lazy path with tiny fixtures.
    #[cfg(test)]
    fn load_with_threshold(
        path: &Path,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
    ) -> Result<Self, String> {
        Self::load_with_inner(path, mode, lazy_threshold, None)
    }

    fn load_with_inner(
        path: &Path,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
        known_meta: Option<ImageMeta>,
    ) -> Result<Self, String> {
        // Map the file instead of reading a second copy into the heap; lazy
        // animations copy the bytes into their worker only when needed.
        let file = fs::File::open(path).map_err(|err| format!("could not read file: {err}"))?;
        let mapping = unsafe { memmap2::Mmap::map(&file).ok() };
        let fallback;
        let bytes: &[u8] = match &mapping {
            Some(mapping) => mapping,
            None => {
                fallback = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
                &fallback
            }
        };
        let mut meta = match known_meta {
            Some(meta) => meta,
            None => ImageMeta::read_with_bytes(path, bytes)?,
        };
        if meta.width as u64 * meta.height as u64 * 4 > MAX_DECODED_BYTES {
            return Err(format!(
                "image is too large to decode safely ({}x{}, limit {} MiB)",
                meta.width,
                meta.height,
                MAX_DECODED_BYTES / (1024 * 1024)
            ));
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
                apply_color_conversion(&mut frames, icc.as_deref(), &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if is_avif(path) {
            let mut frames = decode_avif(bytes)?;
            if let Some(target) = target_profile(mode) {
                apply_color_conversion(&mut frames, None, &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if is_jxl(path) || is_jp2(path) {
            let frames = decode_hooked(bytes)?;
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if meta.is_svg {
            let render = decode_svg(bytes)?;
            meta.frames = 1;
            return Ok(Self {
                path: path.to_path_buf(),
                name,
                meta,
                frames: FrameStore::All(vec![render]),
                delays: vec![0],
                color_mode: mode,
            });
        }

        let format =
            image::guess_format(bytes).map_err(|err| format!("unrecognized image data: {err}"))?;
        let icc = embedded_icc(bytes, format);
        let target = target_profile(mode);
        let icc_pair = target
            .as_ref()
            .and_then(|target| resolve_icc_pair(icc.as_deref(), target));

        // GIF and animated WebP can be streamed, so oversized ones are decoded
        // on demand. APNG stays on the eager path for now (its frames are
        // assembled by `decode_apng` and capped by the animation budget).
        let streamed_animation = matches!(format, ImageFormat::Gif)
            || (format == ImageFormat::WebP && webp_is_animated(bytes));
        if streamed_animation {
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
                ));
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
                return Ok(Self {
                    path: path.to_path_buf(),
                    name,
                    meta,
                    frames: FrameStore::Lazy(lazy),
                    delays,
                    color_mode: mode,
                });
            }

            // `scan_image_animation` already produced BGRA frames.
            return Ok(Self {
                path: path.to_path_buf(),
                name,
                meta,
                frames: render_frames(scan.frames),
                delays,
                color_mode: mode,
            });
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
                return Ok(Self {
                    path: path.to_path_buf(),
                    name,
                    meta,
                    frames: FrameStore::Lazy(lazy),
                    delays,
                    color_mode: mode,
                });
            }
            return Ok(Self {
                path: path.to_path_buf(),
                name,
                meta,
                frames: render_frames(frames),
                delays,
                color_mode: mode,
            });
        }

        let mut frames = decode_static(bytes, format)?;
        if let Some(target) = target {
            apply_color_conversion(&mut frames, icc.as_deref(), &target)?;
        }
        let (width, height) = first_frame_dimensions(&frames)?;
        let decoded_bytes = (width as u64)
            .saturating_mul(height as u64)
            .saturating_mul(4)
            .saturating_mul(frames.len() as u64);
        if decoded_bytes > MAX_DECODED_BYTES {
            return Err(format!(
                "animated image is too large to decode safely ({} frames, {} MiB)",
                frames.len(),
                decoded_bytes / (1024 * 1024)
            ));
        }

        let delays = frames
            .iter()
            .map(|frame| {
                // `numer_denom_ms` is already a fraction of milliseconds, so the
                // delay is simply numerator / denominator (clamped like qView's
                // minimum frame time).
                let (numerator, denominator) = frame.delay().numer_denom_ms();
                if numerator == 0 || denominator == 0 {
                    100
                } else {
                    (numerator / denominator).max(10)
                }
            })
            .collect();

        meta.format = format;
        meta.width = width;
        meta.height = height;
        meta.frames = frames.len() as u32;
        meta.mime_override = special_mime(path);

        Ok(Self {
            path: path.to_path_buf(),
            name,
            meta,
            frames: render_frames(frames),
            delays,
            color_mode: mode,
        })
    }

    /// Apply a persisted rotation (0/90/180/270) to every frame. Used by the
    /// background loader so rotating does not block the UI thread.
    pub fn rotated(self, degrees: u16) -> Result<Self, String> {
        match ImageTransform::for_rotation(degrees) {
            Some(transform) => self.transformed(transform),
            None => Ok(self),
        }
    }

    /// Approximate decoded memory held by this document.
    pub fn memory_estimate(&self) -> u64 {
        self.frames.memory_estimate()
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
    pub fn transformed(&self, transform: ImageTransform) -> Result<Self, String> {
        let frames = self
            .frames
            .transformed(transform)
            .ok_or_else(|| "could not read a frame for transformation".to_string())?;

        let mut meta = self.meta.clone();
        if matches!(
            transform,
            ImageTransform::Rotate90 | ImageTransform::Rotate270
        ) {
            std::mem::swap(&mut meta.width, &mut meta.height);
        }
        meta.is_svg = false;
        Ok(Self {
            path: self.path.clone(),
            name: self.name.clone(),
            meta,
            frames,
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

/// MIME type for an `image` crate format. SVG is handled by the caller
/// through `mime_guess` because the image crate has no SVG variant.
pub fn format_mime(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        ImageFormat::Tiff => Some("image/tiff"),
        ImageFormat::Bmp => Some("image/bmp"),
        ImageFormat::Ico => Some("image/x-icon"),
        ImageFormat::Pnm => Some("image/x-portable-anymap"),
        ImageFormat::Tga => Some("image/x-tga"),
        ImageFormat::Hdr => Some("image/vnd.radiance"),
        ImageFormat::OpenExr => Some("image/x-exr"),
        ImageFormat::Farbfeld => Some("image/x-farbfeld"),
        ImageFormat::Qoi => Some("image/qoi"),
        _ => None,
    }
}

const JXL_EXTENSIONS: &[&str] = &["jxl"];
const JP2_EXTENSIONS: &[&str] = &["jp2", "j2k", "j2c", "jpf", "jpx"];
const HEIC_EXTENSIONS: &[&str] = &["heic", "heics", "heif", "heifs", "hif"];
const AVIF_EXTENSIONS: &[&str] = &["avif"];

fn extension_matches(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
        .unwrap_or(false)
}

fn is_jxl(path: &Path) -> bool {
    extension_matches(path, JXL_EXTENSIONS)
}

fn is_jp2(path: &Path) -> bool {
    extension_matches(path, JP2_EXTENSIONS)
}

fn is_heic(path: &Path) -> bool {
    extension_matches(path, HEIC_EXTENSIONS)
}

fn is_avif(path: &Path) -> bool {
    extension_matches(path, AVIF_EXTENSIONS)
}

fn special_mime(path: &Path) -> Option<&'static str> {
    if is_jxl(path) {
        Some("image/jxl")
    } else if is_jp2(path) {
        Some("image/jp2")
    } else if is_heic(path) {
        Some("image/heic")
    } else if is_avif(path) {
        Some("image/avif")
    } else {
        None
    }
}

fn register_decoder_hooks() {
    use std::sync::OnceLock;
    static HOOKS: OnceLock<()> = OnceLock::new();
    HOOKS.get_or_init(|| {
        jxl_oxide::integration::register_image_decoding_hook();
        hayro_jpeg2000::integration::register_decoding_hook();
    });
}

fn decode_heic(bytes: &[u8]) -> Result<(Vec<image::Frame>, Option<Vec<u8>>), String> {
    let decoded =
        heic_decoder::decode(bytes).map_err(|error| format!("HEIC decode failed: {error}"))?;
    let icc = decoded.metadata.icc_profile.clone();
    let rgba = decoded
        .to_rgba8()
        .map_err(|error| format!("HEIC color conversion failed: {error}"))?;
    let width = u32::try_from(rgba.width).map_err(|_| "HEIC width overflow".to_string())?;
    let height = u32::try_from(rgba.height).map_err(|_| "HEIC height overflow".to_string())?;
    let mut image = image::RgbaImage::from_raw(width, height, rgba.data)
        .ok_or_else(|| "HEIC produced an invalid RGBA buffer".to_string())?;
    swap_rgba_to_bgra(&mut image);
    Ok((vec![image::Frame::new(image)], icc))
}

fn decode_avif(bytes: &[u8]) -> Result<Vec<image::Frame>, String> {
    let decoded = avif_rust::image_from_bytes(bytes)
        .map_err(|error| format!("AVIF decode failed: {error}"))?;
    let width = u32::try_from(decoded.width).map_err(|_| "AVIF width overflow".to_string())?;
    let height = u32::try_from(decoded.height).map_err(|_| "AVIF height overflow".to_string())?;
    let image = image::RgbaImage::from_raw(width, height, decoded.rgba)
        .ok_or_else(|| "AVIF produced an invalid RGBA buffer".to_string())?;
    Ok(vec![image::Frame::new(image)])
}

fn decode_hooked(bytes: &[u8]) -> Result<Vec<image::Frame>, String> {
    let reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("could not detect image format: {error}"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("could not create decoder: {error}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("image decode failed: {error}"))?;
    image.apply_orientation(orientation);
    Ok(vec![image::Frame::new(image.into_rgba8())])
}

fn finish_single_frame(
    path: &Path,
    name: String,
    mut meta: ImageMeta,
    frames: Vec<image::Frame>,
    color_mode: ColorSpaceMode,
) -> Result<ImageDocument, String> {
    let (width, height) = first_frame_dimensions(&frames)?;
    let decoded_bytes = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(4)
        .saturating_mul(frames.len() as u64);
    if decoded_bytes > MAX_DECODED_BYTES {
        return Err("image is too large to decode safely".to_string());
    }
    let frame_count = frames.len();
    meta.width = width;
    meta.height = height;
    meta.frames = frame_count as u32;
    meta.mime_override = special_mime(path);
    Ok(ImageDocument {
        path: path.to_path_buf(),
        name,
        meta,
        frames: render_frames(frames),
        delays: vec![0; frame_count],
        color_mode,
    })
}

/// How decoded colors should be interpreted, mirroring qView's
/// `colorspaceconversion` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpaceMode {
    /// Leave pixels untouched.
    Disabled,
    /// Convert into the display's own color space.
    AutoDetect,
    /// Convert into sRGB.
    Srgb,
    /// Convert into Display P3.
    DisplayP3,
}

impl ColorSpaceMode {
    pub fn from_setting(value: i32) -> Self {
        match value {
            1 => Self::AutoDetect,
            2 => Self::Srgb,
            3 => Self::DisplayP3,
            _ => Self::Disabled,
        }
    }
}

/// An embedded or target ICC profile used for the conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorProfile {
    pub icc: Vec<u8>,
    /// Human readable tag for diagnostics / cache keys.
    pub name: String,
}

impl ColorProfile {
    pub fn srgb() -> Self {
        Self {
            icc: Vec::new(),
            name: "sRGB".to_string(),
        }
    }

    pub fn display_p3() -> Self {
        Self {
            icc: Vec::new(),
            name: "Display P3".to_string(),
        }
    }
}

#[cfg(target_os = "macos")]
fn cfdata_to_vec(data: &objc2_core_foundation::CFData) -> Option<Vec<u8>> {
    let length = data.length();
    if length <= 0 {
        return None;
    }
    let mut buffer = vec![0u8; length as usize];
    unsafe {
        data.bytes(
            objc2_core_foundation::CFRange::new(0, length),
            buffer.as_mut_ptr(),
        );
    }
    Some(buffer)
}

/// The profile the current display renders in (Auto-detect).
fn display_profile() -> Option<ColorProfile> {
    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{CGDisplayCopyColorSpace, CGMainDisplayID};

        let display = CGMainDisplayID();
        let space = CGDisplayCopyColorSpace(display);
        let data = objc2_core_graphics::CGColorSpace::icc_data(Some(&space))?;
        let icc = cfdata_to_vec(&data)?;
        Some(ColorProfile {
            icc,
            name: "Display".to_string(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Translate the setting into a concrete target profile.
pub fn target_profile(mode: ColorSpaceMode) -> Option<ColorProfile> {
    match mode {
        ColorSpaceMode::Disabled => None,
        ColorSpaceMode::AutoDetect => display_profile().or_else(|| Some(ColorProfile::srgb())),
        ColorSpaceMode::Srgb => Some(ColorProfile::srgb()),
        ColorSpaceMode::DisplayP3 => Some(ColorProfile::display_p3()),
    }
}

/// Extract an embedded ICC profile from the container bytes.
fn embedded_icc(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    use image::ImageDecoder as _;

    let reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut decoder = reader.into_decoder().ok()?;
    match decoder.icc_profile() {
        Ok(Some(profile)) if !profile.is_empty() => Some(profile),
        _ => None,
    }
}

/// Apply an ICC transform to every frame when the image embeds a profile and a
/// target profile is configured. Pixels are BGRA8 by the time this runs.
pub fn apply_color_conversion(
    frames: &mut [Frame],
    icc: Option<&[u8]>,
    target: &ColorProfile,
) -> Result<(), String> {
    let Some((source, target_icc)) = resolve_icc_pair(icc, target) else {
        return Ok(());
    };
    apply_icc_frames(frames, &source, &target_icc)
}

/// Resolve the source/target ICC pair once, so per-frame conversion (streamed
/// animations) does not re-resolve the display profile for every frame.
fn resolve_icc_pair(icc: Option<&[u8]>, target: &ColorProfile) -> Option<(Vec<u8>, Vec<u8>)> {
    let target_icc = resolved_target_icc(target)?;
    let source = match icc {
        Some(icc) => icc.to_vec(),
        None => {
            // Untagged images are treated as sRGB, like qView.
            if target.name == "sRGB" {
                return None;
            }
            builtin_target_icc(&ColorProfile::srgb())?
        }
    };
    if source == target_icc {
        return None;
    }
    Some((source, target_icc))
}

fn icc_transform(source: &[u8], target: &[u8]) -> Option<qcms::Transform> {
    let source = qcms::Profile::new_from_slice(source, false)?;
    let target = qcms::Profile::new_from_slice(target, false)?;
    qcms::Transform::new(
        &source,
        &target,
        qcms::DataType::BGRA8,
        qcms::Intent::Perceptual,
    )
}

/// Build the lazy worker's per-frame processor. The qcms transform is created
/// inside the worker thread (it is not `Send`), once per thread.
fn make_frame_processor(icc: Option<(Vec<u8>, Vec<u8>)>) -> FrameProcessorFactory {
    Arc::new(move || {
        let transform = icc
            .as_ref()
            .and_then(|(source, target)| icc_transform(source, target));
        Box::new(move |mut frame: Frame| {
            if let Some(transform) = &transform {
                transform.apply(frame.buffer_mut().as_mut());
            }
            frame
        })
    })
}

fn frame_delay_ms(frame: &Frame) -> u32 {
    // `numer_denom_ms` is already a fraction of milliseconds.
    let (numerator, denominator) = frame.delay().numer_denom_ms();
    if numerator == 0 || denominator == 0 {
        100
    } else {
        (numerator / denominator).max(10)
    }
}

fn webp_is_animated(bytes: &[u8]) -> bool {
    WebPDecoder::new(Cursor::new(bytes))
        .map(|decoder| decoder.has_animation())
        .unwrap_or(false)
}

struct AnimationScan {
    /// All frames for the eager path; the first `WINDOW` frames for lazy ones.
    frames: Vec<Frame>,
    delays: Vec<u32>,
    frame_count: usize,
    width: u32,
    height: u32,
    lazy: bool,
}

/// Decode a GIF/WebP once to learn its delays and frame count, keeping every
/// frame until the decoded size passes `threshold`, then only the first window.
/// Peak memory is therefore bounded by roughly `threshold`.
fn scan_image_animation(
    bytes: &[u8],
    format: ImageFormat,
    threshold: u64,
    icc: Option<&(Vec<u8>, Vec<u8>)>,
) -> Result<AnimationScan, String> {
    use image::AnimationDecoder;

    let transform = icc.and_then(|(source, target)| icc_transform(source, target));
    let mut frames: Vec<Frame> = Vec::new();
    let mut delays: Vec<u32> = Vec::new();
    let mut total: u64 = 0;
    let mut lazy = false;
    let mut width = 0u32;
    let mut height = 0u32;

    let mut iterator = match format {
        ImageFormat::Gif => GifDecoder::new(Cursor::new(bytes))
            .map_err(|err| format!("could not decode GIF: {err}"))?
            .into_frames(),
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes))
                .map_err(|err| format!("could not decode WebP: {err}"))?;
            // Match the eager path: transparent background for compositing.
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            decoder.into_frames()
        }
        other => return Err(format!("{other:?} is not a streamed animation format")),
    };

    for frame in iterator.by_ref() {
        let Ok(mut frame) = frame else {
            // Keep the successfully decoded prefix; a corrupt tail should not
            // take the whole animation down.
            break;
        };
        let (frame_width, frame_height) = frame.buffer().dimensions();
        if width == 0 {
            width = frame_width;
            height = frame_height;
        }
        total = total.saturating_add(
            (frame_width as u64)
                .saturating_mul(frame_height as u64)
                .saturating_mul(4),
        );
        if delays.len() >= MAX_ANIMATION_FRAMES {
            return Err(format!(
                "animation has too many frames (limit {})",
                MAX_ANIMATION_FRAMES
            ));
        }
        if total > MAX_ANIMATION_BYTES {
            return Err(format!(
                "animation is too large to decode safely (limit {} MiB)",
                MAX_ANIMATION_BYTES / (1024 * 1024)
            ));
        }
        delays.push(frame_delay_ms(&frame));
        // qcms `BGRA8` expects GPUI's byte order, so convert before filtering.
        swap_rgba_to_bgra(frame.buffer_mut());
        if let Some(transform) = &transform {
            transform.apply(frame.buffer_mut().as_mut());
        }
        if !lazy && total > threshold {
            lazy = true;
            frames.truncate(crate::animation::WINDOW);
        }
        if !lazy || frames.len() < crate::animation::WINDOW {
            frames.push(frame);
        }
    }

    if delays.is_empty() || width == 0 || height == 0 {
        return Err("animation contained no decodable frames".to_string());
    }
    let frame_count = delays.len();
    Ok(AnimationScan {
        frames,
        delays,
        frame_count,
        width,
        height,
        lazy,
    })
}

fn resolved_target_icc(target: &ColorProfile) -> Option<Vec<u8>> {
    if target.icc.is_empty() {
        builtin_target_icc(target)
    } else {
        Some(target.icc.clone())
    }
}

fn builtin_target_icc(profile: &ColorProfile) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::CGColorSpace;

        let key = match profile.name.as_str() {
            "Display P3" => unsafe { objc2_core_graphics::kCGColorSpaceDisplayP3 },
            _ => unsafe { objc2_core_graphics::kCGColorSpaceSRGB },
        };
        let space = CGColorSpace::with_name(Some(key))?;
        let data = CGColorSpace::icc_data(Some(&space))?;
        cfdata_to_vec(&data)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = profile;
        None
    }
}

fn apply_icc_frames(frames: &mut [Frame], source: &[u8], target: &[u8]) -> Result<(), String> {
    let source = qcms::Profile::new_from_slice(source, false)
        .ok_or_else(|| "could not parse source ICC profile".to_string())?;
    let target = qcms::Profile::new_from_slice(target, false)
        .ok_or_else(|| "could not parse target ICC profile".to_string())?;
    let transform = qcms::Transform::new(
        &source,
        &target,
        qcms::DataType::BGRA8,
        qcms::Intent::Perceptual,
    )
    .ok_or_else(|| "could not create the ICC transform".to_string())?;
    for frame in frames.iter_mut() {
        transform.apply(frame.buffer_mut().as_mut());
    }
    Ok(())
}

/// Recognized image extensions: `image` codecs, SVG, and the pure-Rust
/// HEIC/JP2/JXL/AVIF decoders.
pub fn is_image_path(path: &Path) -> bool {
    if is_jxl(path) || is_jp2(path) || is_heic(path) || is_avif(path) {
        return true;
    }
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if is_svg(path) {
        return true;
    }
    // JPEG extensions the `image` crate does not map by itself.
    if extension.eq_ignore_ascii_case("jpe") || extension.eq_ignore_ascii_case("jfi") {
        return true;
    }
    image::ImageFormat::from_extension(extension)
        .map(|format| format.reading_enabled())
        .unwrap_or(false)
}

fn is_svg(path: &Path) -> bool {
    // `.svgz` is gzip-compressed SVG; usvg inflates it in `Tree::from_data`.
    extension_matches(path, &["svg", "svgz"])
}

fn decode_static(bytes: &[u8], format: ImageFormat) -> Result<Vec<Frame>, String> {
    let reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("could not create decoder: {err}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)
        .map_err(|err| format!("could not decode image: {err}"))?;
    image.apply_orientation(orientation);
    let mut frame = Frame::new(image.into_rgba8());
    swap_rgba_to_bgra(frame.buffer_mut());
    Ok(vec![frame])
}

// ---------------------------------------------------------------------------
// APNG
//
// qView animates APNG through Qt's `QMovie` ("APNG workaround" in
// `QVImageCore::loadPixmap`). The `image` crate treats PNG as a single still
// frame, so APNG streams are decoded here: every `fcTL` frame is re-wrapped as
// a standalone PNG, decoded, then composed onto the canvas with the frame's
// blend/dispose operations.
// ---------------------------------------------------------------------------

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

struct PngChunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// Offset of `data` within the stream, used for APNG frame ranges.
    start: usize,
}

/// Split a PNG byte stream into chunks, validating the length fields.
fn png_chunks(bytes: &[u8]) -> Result<Vec<PngChunk<'_>>, String> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Err("not a PNG stream".to_string());
    }
    let mut chunks = Vec::new();
    let mut offset = PNG_SIGNATURE.len();
    while offset + 8 <= bytes.len() {
        let length = u32::from_be_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .map_err(|_| "truncated PNG chunk length".to_string())?,
        ) as usize;
        let kind: [u8; 4] = bytes[offset + 4..offset + 8]
            .try_into()
            .map_err(|_| "truncated PNG chunk type".to_string())?;
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .ok_or_else(|| "PNG chunk length overflow".to_string())?;
        // Trailing 4 bytes are the CRC, which the `png` crate verifies itself.
        if end + 4 > bytes.len() {
            return Err("truncated PNG chunk".to_string());
        }
        let is_end = &kind == b"IEND";
        chunks.push(PngChunk {
            kind,
            data: &bytes[start..end],
            start,
        });
        offset = end + 4;
        // Ignore anything after IEND (some editors append trailers).
        if is_end {
            break;
        }
    }
    Ok(chunks)
}

/// An APNG is a PNG that carries an `acTL` chunk before the image data.
fn is_apng(bytes: &[u8]) -> bool {
    let Ok(chunks) = png_chunks(bytes) else {
        return false;
    };
    for chunk in chunks {
        match &chunk.kind {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => return false,
            _ => {}
        }
    }
    false
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn crc32(data: &[u8]) -> u32 {
    // Hardware/table accelerated CRC-32 (IEEE 802.3), the checksum PNG chunks
    // require. This runs once per APNG frame over the whole compressed payload.
    crc32fast::hash(data)
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// The IHDR fields shared by every frame of an APNG. Only the dimensions vary
/// per frame, so they are re-emitted for each standalone frame PNG.
struct ApngHeader {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    compression: u8,
    filter: u8,
    interlace: u8,
}

impl ApngHeader {
    fn frame_ihdr(&self, width: u32, height: u32) -> [u8; 13] {
        let mut data = [0u8; 13];
        data[0..4].copy_from_slice(&width.to_be_bytes());
        data[4..8].copy_from_slice(&height.to_be_bytes());
        data[8] = self.bit_depth;
        data[9] = self.color_type;
        data[10] = self.compression;
        data[11] = self.filter;
        data[12] = self.interlace;
        data
    }
}

#[derive(Clone)]
struct ApngFrameControl {
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    delay_ms: u32,
    dispose: u8,
    blend: u8,
    /// `(start, end)` ranges of compressed payload inside the PNG stream, one
    /// per IDAT/fdAT chunk. Ranges avoid copying the whole file per frame.
    data: Vec<(usize, usize)>,
}

struct ApngSource {
    header: ApngHeader,
    palette_chunks: Vec<([u8; 4], Vec<u8>)>,
    frames: Vec<ApngFrameControl>,
}

fn parse_apng(bytes: &[u8]) -> Result<ApngSource, String> {
    let chunks = png_chunks(bytes)?;
    let ihdr = chunks
        .iter()
        .find(|chunk| &chunk.kind == b"IHDR")
        .ok_or_else(|| "APNG is missing its IHDR chunk".to_string())?;
    if ihdr.data.len() < 13 {
        return Err("APNG has a truncated IHDR chunk".to_string());
    }
    let header = ApngHeader {
        width: be_u32(&ihdr.data[0..4]),
        height: be_u32(&ihdr.data[4..8]),
        bit_depth: ihdr.data[8],
        color_type: ihdr.data[9],
        compression: ihdr.data[10],
        filter: ihdr.data[11],
        interlace: ihdr.data[12],
    };
    if header.width == 0 || header.height == 0 {
        return Err("APNG has empty dimensions".to_string());
    }

    // Palette chunks are required to decode indexed frames.
    let mut palette_chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut frames: Vec<ApngFrameControl> = Vec::new();
    let mut idat_ranges: Vec<(usize, usize)> = Vec::new();
    let mut saw_idat = false;
    // True when the first `fcTL` precedes `IDAT`, i.e. the default image is the
    // first animation frame (APNG "default image is part of the animation").
    let mut idat_is_first_frame = false;

    for chunk in &chunks {
        match &chunk.kind {
            b"PLTE" | b"tRNS" => palette_chunks.push((chunk.kind, chunk.data.to_vec())),
            b"acTL" => {
                if chunk.data.len() >= 8 {
                    let count = be_u32(&chunk.data[0..4]);
                    if count as usize > MAX_ANIMATION_FRAMES {
                        return Err(format!(
                            "animation has too many frames (limit {MAX_ANIMATION_FRAMES})"
                        ));
                    }
                }
            }
            b"fcTL" => {
                if chunk.data.len() < 26 {
                    return Err("APNG has a truncated fcTL chunk".to_string());
                }
                if frames.len() >= MAX_ANIMATION_FRAMES {
                    return Err(format!(
                        "animation has too many frames (limit {MAX_ANIMATION_FRAMES})"
                    ));
                }
                if !saw_idat && frames.is_empty() {
                    idat_is_first_frame = true;
                }
                // fcTL layout: seq(4) width(4) height(4) x(4) y(4)
                // delay_num(2) delay_den(2) dispose(1) blend(1).
                let delay_num = be_u16(&chunk.data[20..22]) as u32;
                let delay_den = be_u16(&chunk.data[22..24]).max(1) as u32;
                frames.push(ApngFrameControl {
                    width: be_u32(&chunk.data[4..8]),
                    height: be_u32(&chunk.data[8..12]),
                    x: be_u32(&chunk.data[12..16]),
                    y: be_u32(&chunk.data[16..20]),
                    delay_ms: (delay_num.saturating_mul(1000) / delay_den).max(10),
                    dispose: chunk.data[24],
                    blend: chunk.data[25],
                    data: Vec::new(),
                });
            }
            b"IDAT" => {
                idat_ranges.push((chunk.start, chunk.start + chunk.data.len()));
                saw_idat = true;
            }
            b"fdAT" => {
                if chunk.data.len() < 4 {
                    return Err("APNG has a truncated fdAT chunk".to_string());
                }
                if let Some(frame) = frames.last_mut() {
                    frame
                        .data
                        .push((chunk.start + 4, chunk.start + chunk.data.len()));
                }
            }
            _ => {}
        }
    }

    if frames.is_empty() {
        return Err("APNG contains no animation frames".to_string());
    }
    if idat_is_first_frame && frames[0].data.is_empty() && !idat_ranges.is_empty() {
        frames[0].data = idat_ranges;
    }
    for (index, frame) in frames.iter().enumerate() {
        if frame.width == 0 || frame.height == 0 {
            return Err(format!("APNG frame {index} has empty dimensions"));
        }
        if frame.x.saturating_add(frame.width) > header.width
            || frame.y.saturating_add(frame.height) > header.height
        {
            return Err(format!("APNG frame {index} lies outside the canvas"));
        }
        if frame.data.is_empty() {
            return Err(format!("APNG frame {index} has no pixel data"));
        }
    }

    // Every frame keeps a full canvas in memory, so the frame count can be
    // priced exactly before decoding any pixels.
    let canvas_bytes = (header.width as u64)
        .saturating_mul(header.height as u64)
        .saturating_mul(4);
    if canvas_bytes.saturating_mul(frames.len() as u64) > MAX_ANIMATION_BYTES {
        return Err(format!(
            "animation is too large to decode safely ({} frames, limit {} MiB)",
            frames.len(),
            MAX_ANIMATION_BYTES / (1024 * 1024)
        ));
    }

    Ok(ApngSource {
        header,
        palette_chunks,
        frames,
    })
}

/// APNG frames decoded one at a time, keeping canvas state for compositing.
/// The worker owns one of these so lazy APNGs do not materialise every frame.
pub(crate) struct ApngFrames {
    bytes: Arc<[u8]>,
    source: ApngSource,
    index: usize,
    canvas: image::RgbaImage,
}

impl ApngFrames {
    pub(crate) fn new(bytes: Arc<[u8]>) -> Result<Self, String> {
        let source = parse_apng(&bytes)?;
        let canvas = image::RgbaImage::from_pixel(
            source.header.width,
            source.header.height,
            image::Rgba([0, 0, 0, 0]),
        );
        Ok(Self {
            bytes,
            source,
            index: 0,
            canvas,
        })
    }

    pub(crate) fn next_frame(&mut self) -> Option<Frame> {
        let control = self.source.frames.get(self.index)?.clone();
        let frame =
            compose_apng_frame(&self.bytes, &self.source, &control, &mut self.canvas).ok()?;
        self.index += 1;
        Some(frame)
    }
}

/// Compose one APNG frame onto `canvas` and return it (RGBA).
fn compose_apng_frame(
    bytes: &[u8],
    source: &ApngSource,
    frame: &ApngFrameControl,
    canvas: &mut image::RgbaImage,
) -> Result<Frame, String> {
    let decoded = decode_apng_frame(bytes, &source.header, &source.palette_chunks, frame)?;
    let restore = (frame.dispose == 2).then(|| canvas.clone());
    composite_apng_frame(canvas, &decoded, frame.x, frame.y, frame.blend);

    let out = Frame::from_parts(
        canvas.clone(),
        0,
        0,
        image::Delay::from_numer_denom_ms(frame.delay_ms, 1),
    );
    match frame.dispose {
        // APNG_DISPOSE_OP_BACKGROUND: clear the frame area to transparent.
        1 => clear_apng_region(canvas, frame),
        // APNG_DISPOSE_OP_PREVIOUS: roll the canvas back.
        2 => {
            if let Some(restore) = restore {
                *canvas = restore;
            }
        }
        _ => {}
    }
    Ok(out)
}

fn decode_apng_frame(
    bytes: &[u8],
    header: &ApngHeader,
    palette_chunks: &[([u8; 4], Vec<u8>)],
    frame: &ApngFrameControl,
) -> Result<image::RgbaImage, String> {
    let mut png = Vec::with_capacity(64);
    png.extend_from_slice(&PNG_SIGNATURE);
    push_png_chunk(
        &mut png,
        b"IHDR",
        &header.frame_ihdr(frame.width, frame.height),
    );
    for (kind, data) in palette_chunks {
        push_png_chunk(&mut png, kind, data);
    }
    for (start, end) in &frame.data {
        push_png_chunk(&mut png, b"IDAT", &bytes[*start..*end]);
    }
    push_png_chunk(&mut png, b"IEND", &[]);

    let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
        .map_err(|err| format!("could not decode APNG frame: {err}"))?
        .to_rgba8();
    if decoded.width() != frame.width || decoded.height() != frame.height {
        return Err("APNG frame decoded with unexpected dimensions".to_string());
    }
    Ok(decoded)
}

fn composite_apng_frame(
    canvas: &mut image::RgbaImage,
    frame: &image::RgbaImage,
    x: u32,
    y: u32,
    blend: u8,
) {
    for (frame_x, frame_y, pixel) in frame.enumerate_pixels() {
        let canvas_x = x + frame_x;
        let canvas_y = y + frame_y;
        if blend == 0 {
            // APNG_BLEND_OP_SOURCE: replace the destination pixel.
            canvas.put_pixel(canvas_x, canvas_y, *pixel);
        } else {
            let destination = *canvas.get_pixel(canvas_x, canvas_y);
            canvas.put_pixel(canvas_x, canvas_y, apng_blend_over(*pixel, destination));
        }
    }
}

fn apng_blend_over(source: image::Rgba<u8>, destination: image::Rgba<u8>) -> image::Rgba<u8> {
    let source_alpha = source[3] as u32;
    if source_alpha == 255 {
        return source;
    }
    if source_alpha == 0 {
        return destination;
    }
    let destination_alpha = destination[3] as u32;
    let scaled_destination = destination_alpha * (255 - source_alpha) / 255;
    let out_alpha = source_alpha + scaled_destination;
    if out_alpha == 0 {
        return image::Rgba([0, 0, 0, 0]);
    }
    let channel = |src: u8, dst: u8| -> u8 {
        ((src as u32 * source_alpha + dst as u32 * scaled_destination) / out_alpha) as u8
    };
    image::Rgba([
        channel(source[0], destination[0]),
        channel(source[1], destination[1]),
        channel(source[2], destination[2]),
        out_alpha as u8,
    ])
}

fn clear_apng_region(canvas: &mut image::RgbaImage, frame: &ApngFrameControl) {
    for y in frame.y..frame.y + frame.height {
        for x in frame.x..frame.x + frame.width {
            canvas.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
        }
    }
}

/// Identify a supported image from its signature alone.
///
/// Used to validate downloaded data before writing it to a temporary file, and
/// to pick a sensible file extension from the bytes rather than the server's
/// `Content-Type`.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&PNG_SIGNATURE) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00]) || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
    {
        return Some("image/tiff");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some("image/x-icon");
    }
    if bytes.starts_with(b"DDS ") {
        return Some("image/vnd-ms.dds");
    }
    if bytes.starts_with(b"qoif") {
        return Some("image/qoi");
    }
    if bytes.starts_with(b"farbfeld") {
        return Some("image/x-farbfeld");
    }
    if bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE") {
        return Some("image/vnd.radiance");
    }
    if bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return Some("image/x-exr");
    }
    if bytes.len() >= 2 && bytes[0] == b'P' && (b'1'..=b'6').contains(&bytes[1]) {
        return Some("image/x-portable-anymap");
    }
    if bytes.len() >= 12 && bytes.get(4..8) == Some(b"ftyp") {
        let brand = &bytes[8..12];
        return match brand {
            b"avif" | b"avis" => Some("image/avif"),
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => Some("image/heic"),
            _ => None,
        };
    }
    // JPEG 2000 signature box.
    if bytes.starts_with(&[0x00, 0x00, 0x00, 0x0C, b'j', b'P', b' ', b' ']) {
        return Some("image/jp2");
    }
    // JPEG XL: bare codestream or container box.
    if bytes.starts_with(&[0xFF, 0x0A]) {
        return Some("image/jxl");
    }
    if bytes.len() >= 12 && bytes.get(4..8) == Some(b"JXL ") {
        return Some("image/jxl");
    }
    // SVG arrives as text.
    let head = &bytes[..bytes.len().min(1024)];
    if let Ok(text) = std::str::from_utf8(head) {
        let lower = text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .to_ascii_lowercase();
        if lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg")) {
            return Some("image/svg+xml");
        }
    }
    None
}

fn decode_svg(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let (width, height) = svg_dimensions(bytes)?;
    let longest = width.max(height) as f32;
    let scale = (SVG_TARGET_LONGEST_SIDE / longest).clamp(0.01, SVG_MAX_UPSCALE);
    let target_width = ((width as f32 * scale).round() as i32).max(1);
    let target_height = ((height as f32 * scale).round() as i32).max(1);

    let renderer = SvgRenderer::new(Arc::new(()));
    let parsed = renderer
        .parse_svg(bytes)
        .map_err(|err| format!("could not parse SVG: {err}"))?;
    renderer
        .render_parsed(
            &parsed,
            SvgSize::ExactSize(Size::new(
                DevicePixels(target_width),
                DevicePixels(target_height),
            )),
        )
        .map_err(|err| format!("could not render SVG: {err}"))
}

fn svg_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default())
        .map_err(|err| format!("could not parse SVG: {err}"))?;
    let size = tree.size();
    let width = size.width().round().max(1.0) as u32;
    let height = size.height().round().max(1.0) as u32;
    Ok((width, height))
}

fn first_frame_dimensions(frames: &[Frame]) -> Result<(u32, u32), String> {
    let frame = frames
        .first()
        .ok_or_else(|| "image contained no frames".to_string())?;
    let (width, height) = frame.buffer().dimensions();
    Ok((width, height))
}

fn oriented_dimensions(width: u32, height: u32, orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    }
}

fn swap_rgba_to_bgra(buffer: &mut image::RgbaImage) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn temp_path(extension: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "picviewer-image-test-{}-{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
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
            error.contains("outside the canvas") || error.contains("out-of-bounds"),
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
        assert!(!error.is_empty());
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
        assert!(error.contains("truncated fdAT"), "{error}");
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
        assert!(error.contains("too many frames"), "{error}");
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
}
