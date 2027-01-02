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
mod capture_date;
mod color;
mod detect;
mod foreign;
mod load;
mod meta;
mod photo;
mod png_stream;
mod proxy;
mod render;
mod static_decode;
mod svg;

pub(crate) use apng::ApngFrames;
use apng::{PNG_SIGNATURE, compose_apng_frame, is_apng, parse_apng};
#[cfg(test)]
use apng::{png_chunks, push_png_chunk};
use color::{
    ColorPipeline, PipelineStep, apply_color_pipeline_decoded, apply_gray_lut, embedded_icc,
    gray_lut_for, make_frame_processor, profile_was_unusable, readable_icc, resolve_color_pipeline,
};
pub use color::{
    ColorProfile, ColorSpaceMode, apply_color_conversion, can_preserve_source_space,
    is_rgb_profile, is_srgb_profile, srgb_working_space, use_srgb_working_space, working_profile,
    working_space_icc, working_to_srgb,
};
pub use color::{convert_ui_color, convert_ui_colors, convert_ui_rgba};

use crate::animation::{DEFAULT_LAZY_THRESHOLD, FrameProcessorFactory, FrameStore, LazyAnimation};
use crate::errors::{ImageError, ImageErrorKind};
use crate::frame::FrameImage;
use image::{
    DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

pub(crate) use animation_scan::*;
pub(crate) use capture_date::capture_time;
pub use detect::{SUPPORTED_EXTENSIONS, format_mime, is_image_path, sniff_image};
pub(crate) use detect::{is_avif, is_heic, is_jp2, is_jxl, is_svg, special_mime};
pub(crate) use foreign::*;
pub use load::load_preserved_source;
pub use meta::{ImageMeta, embedded_profile};
pub use photo::{PhotoMeta, Rational, SignedRational};
pub(crate) use photo::{local_wall_seconds, rewrite_export_exif, sanitize_export_exif};
pub use proxy::set_proxy_budget_override;
use proxy::{
    apply_proxy, decode_jpeg_scaled, decode_limit_error, downscale_to_budget, max_decoded_bytes,
    proxy_pixel_budget, scaled_proxy_skips_limit,
};
pub use render::render_image_from_rgba;
pub(crate) use render::{DecodedFrame, render_decoded_frames, render_frames, swap_rgba_to_bgra};
pub(crate) use static_decode::*;
pub(crate) use svg::*;

/// Animated images are kept fully decoded in memory, so their budget has to be
/// enforced *while* decoding. qView plays them lazily through `QMovie`, which
/// is why it needs no equivalent limit.
const MAX_ANIMATION_FRAMES: usize = 10_000;
/// 2 GiB matches the extended preload cache budget and leaves headroom on
/// machines that also hold still images and textures.
const MAX_ANIMATION_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Pixel budget for a thumbnail tile whose device edge is `edge` pixels.
///
/// Cover-cropping a panorama into a square tile needs the source to be wider
/// than the tile, so ask for four times the tile edge. The decoders never
/// produce more than that: a 40 px tile on a 2x display costs at most 320×320,
/// two orders of magnitude below a camera original.
pub fn thumbnail_budget(edge: u32) -> u64 {
    let edge = u64::from(edge.max(1)) * 4;
    edge * edge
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
    /// One decoded frame per entry (or a lazily decoded store for big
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

/// Crop rectangle in source-image pixels (the coordinates the viewer shows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropArea {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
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

/// Full display orientation relative to the decoded file: a clockwise rotation
/// plus an optional horizontal mirror. Canonical form applies the mirror first
/// and then the rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ImageOrientation {
    pub rotation: u16,
    pub mirrored: bool,
}

impl ImageOrientation {
    pub fn from_rotation(rotation: u16) -> Self {
        Self {
            rotation: rotation % 360,
            mirrored: false,
        }
    }

    pub fn is_identity(self) -> bool {
        self.rotation.is_multiple_of(360) && !self.mirrored
    }

    /// Orientation after applying `transform` to the currently displayed image.
    pub fn after(self, transform: ImageTransform) -> Self {
        let rotation = self.rotation % 360;
        match transform {
            ImageTransform::Rotate90 => Self {
                rotation: (rotation + 90) % 360,
                mirrored: self.mirrored,
            },
            ImageTransform::Rotate180 => Self {
                rotation: (rotation + 180) % 360,
                mirrored: self.mirrored,
            },
            ImageTransform::Rotate270 => Self {
                rotation: (rotation + 270) % 360,
                mirrored: self.mirrored,
            },
            // M * R(r) = R(-r) * M
            ImageTransform::Mirror => Self {
                rotation: (360 - rotation) % 360,
                mirrored: !self.mirrored,
            },
            // Flip = Rotate180 * Mirror
            ImageTransform::Flip => Self {
                rotation: (180 + 360 - rotation) % 360,
                mirrored: !self.mirrored,
            },
        }
    }

    /// Orientation delta that turns a document already at `R(loaded_rotation)`
    /// into this orientation.
    pub fn delta_from_rotation(self, loaded_rotation: u16) -> Self {
        let loaded = loaded_rotation % 360;
        if self.mirrored {
            Self {
                rotation: (self.rotation % 360 + loaded) % 360,
                mirrored: true,
            }
        } else {
            Self {
                rotation: (self.rotation % 360 + 360 - loaded) % 360,
                mirrored: false,
            }
        }
    }

    /// Apply this orientation to a document decoded from the raw file.
    pub fn apply(self, mut document: ImageDocument) -> Result<ImageDocument, ImageError> {
        if self.mirrored {
            document = document.transformed(ImageTransform::Mirror)?;
        }
        document.rotated(self.rotation % 360)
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
            .map(|image| image.size())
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
    pub fn render_images(&self) -> Vec<Arc<dyn FrameImage>> {
        self.frames.images()
    }

    /// Frames a lazy decoder evicted since the last call.
    pub fn take_evicted_images(&self) -> Vec<Arc<dyn FrameImage>> {
        self.frames.take_evicted()
    }

    /// Whether the frames are a downscaled proxy of a larger file.
    pub fn is_proxy(&self) -> bool {
        self.is_proxy
    }

    /// Decoded samples per source pixel; 1.0 for a full-resolution raster
    /// document.
    ///
    /// SVG rasters can exceed 1.0, even at full resolution: the artwork is
    /// vector, so a 1024 px raster of a 64 px wide SVG holds 16 samples per
    /// source pixel and the 4096 px target (capped at 32x) holds up to 32.
    pub fn proxy_scale(&self) -> f32 {
        if self.meta.width == 0 {
            return 1.0;
        }
        self.decoded_width as f32 / self.meta.width as f32
    }

    /// Whether the current zoom needs more detail than the proxy holds.
    pub fn needs_full_resolution(&self, scale: f32, pixel_ratio: f32) -> bool {
        self.is_proxy && self.meta.width > 0 && scale * pixel_ratio > self.proxy_scale() * 1.1
    }

    /// Reload the original file at full resolution. Used by export, copy and
    /// the zoom-triggered upgrade; returns the document unchanged when it is
    /// not a proxy.
    pub fn full_resolution(&self, orientation: ImageOrientation) -> Result<Self, ImageError> {
        if !self.is_proxy {
            return Ok(self.clone());
        }
        let Some(path) = self.origin.file_path() else {
            return Ok(self.clone());
        };
        orientation.apply(Self::load_full(path, self.color_mode)?)
    }

    /// The frame handed to `img()` for still images.
    pub fn first_render(&self) -> Option<Arc<dyn FrameImage>> {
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

    /// Return a cropped copy. The rectangle is in source-image pixels; proxy
    /// documents are scaled down to their decoded frame size. Lazily decoded
    /// animations cannot be cropped because only a window of frames is loaded.
    pub fn cropped(&self, area: CropArea) -> Result<Self, ImageError> {
        let x = area.x.min(self.meta.width.saturating_sub(1));
        let y = area.y.min(self.meta.height.saturating_sub(1));
        let width = area.width.min(self.meta.width.saturating_sub(x)).max(1);
        let height = area.height.min(self.meta.height.saturating_sub(y)).max(1);
        let scale_x = self.decoded_width as f32 / self.meta.width.max(1) as f32;
        let scale_y = self.decoded_height as f32 / self.meta.height.max(1) as f32;
        let frame_area = CropArea {
            x: (x as f32 * scale_x).round() as u32,
            y: (y as f32 * scale_y).round() as u32,
            width: ((width as f32 * scale_x).round() as u32).max(1),
            height: ((height as f32 * scale_y).round() as u32).max(1),
        };
        let frames = self.frames.cropped(frame_area).ok_or_else(|| {
            ImageError::new(
                ImageErrorKind::Transform,
                "crop needs a fully decoded still image",
            )
        })?;
        let mut meta = self.meta.clone();
        meta.width = width;
        meta.height = height;
        meta.is_svg = false;
        Ok(Self {
            origin: self.origin.clone(),
            name: self.name.clone(),
            meta,
            frames,
            decoded_width: frame_area.width,
            decoded_height: frame_area.height,
            is_proxy: false,
            delays: self.delays.clone(),
            color_mode: self.color_mode,
        })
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
    pub fn frame_image(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        self.frames.frame(index)
    }

    /// Frame for background resampling: never substitutes the nearest decoded
    /// frame for a lazily decoded animation that has not caught up, so callers
    /// cannot cache one frame's pixels under another frame's key.
    pub fn frame_image_if_ready(&self, index: usize) -> Option<Arc<dyn FrameImage>> {
        if self.is_lazily_decoded() && !self.frame_ready(index) {
            self.prefetch_frame(index);
            return None;
        }
        self.frame_image(index)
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
        let (width, height) = frame.size();
        let mut rgba = frame.bgra().to_vec();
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
mod tests;
