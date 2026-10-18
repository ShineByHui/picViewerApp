//! Image loading, decoding and metadata.
//!
//! The UI used to rely on GPUI's `img(path)` loader. The viewer now needs the
//! metadata up front (for fit/zoom and File Info), a readable error state, and
//! a decoded image it can keep around for preloading. This module owns that
//! work; decoding happens on a background thread from `MainWindow`.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use gpui_kit::{DevicePixels, RenderImage, Size, SvgRenderer, SvgSize};
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

/// qView sets Qt's allocation limit to 8192 MiB. Use the same ceiling for a
/// single decoded frame; animated frames are checked after decoding as well.
const MAX_DECODED_BYTES: u64 = 8192 * 1024 * 1024;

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
        register_decoder_hooks();
        let metadata =
            fs::metadata(path).map_err(|err| format!("could not read metadata: {err}"))?;
        let file_size = metadata.len();
        let modified = metadata.modified().ok();

        if is_avif(path) {
            let bytes = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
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
            let bytes = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
            let (width, height) = if is_jxl(path) {
                let image = jxl_oxide::JxlImage::builder()
                    .read(std::io::Cursor::new(&bytes))
                    .map_err(|error| format!("JXL header error: {error}"))?;
                (image.width(), image.height())
            } else {
                let image =
                    hayro_jpeg2000::Image::new(&bytes, &hayro_jpeg2000::DecodeSettings::default())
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
            let bytes = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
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
            let bytes = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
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

        let reader = ImageReader::open(path)
            .map_err(|err| format!("could not open image: {err}"))?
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

/// A fully decoded image. `render` is ready for GPUI's `img()` element.
#[derive(Clone)]
pub struct ImageDocument {
    pub path: PathBuf,
    pub name: String,
    pub meta: ImageMeta,
    pub render: Arc<RenderImage>,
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

impl ImageDocument {
    /// Decode an image with color conversion disabled.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_with(path, ColorSpaceMode::Disabled)
    }

    /// Decode an image, converting into `mode`'s target color space when the
    /// decoder exposes an ICC profile.
    pub fn load_with(path: &Path, mode: ColorSpaceMode) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|err| format!("could not read file: {err}"))?;
        let mut meta = ImageMeta::read(path)?;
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
            let (mut frames, icc) = decode_heic(&bytes)?;
            if let Some(target) = target_profile(mode) {
                apply_color_conversion(&mut frames, icc.as_deref(), &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if is_avif(path) {
            let mut frames = decode_avif(&bytes)?;
            if let Some(target) = target_profile(mode) {
                apply_color_conversion(&mut frames, None, &target)?;
            }
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if is_jxl(path) || is_jp2(path) {
            let frames = decode_hooked(&bytes)?;
            return finish_single_frame(path, name, meta, frames, mode);
        }
        if meta.is_svg {
            let render = decode_svg(&bytes)?;
            meta.frames = 1;
            return Ok(Self {
                path: path.to_path_buf(),
                name,
                meta,
                render,
                delays: vec![0],
                color_mode: mode,
            });
        }

        let format =
            image::guess_format(&bytes).map_err(|err| format!("unrecognized image data: {err}"))?;
        let icc = embedded_icc(&bytes, format);
        let mut frames = match format {
            ImageFormat::Gif => decode_gif(&bytes)?,
            ImageFormat::WebP => decode_webp(&bytes)?,
            _ => decode_static(&bytes, format)?,
        };
        if let Some(target) = target_profile(mode) {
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
                let (numerator, denominator) = frame.delay().numer_denom_ms();
                if numerator == 0 || denominator == 0 {
                    100
                } else {
                    (numerator.saturating_mul(1000) / denominator).max(10)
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
            render: Arc::new(RenderImage::new(frames)),
            delays,
            color_mode: mode,
        })
    }

    /// Approximate decoded memory: BGRA bytes for every frame, based on the
    /// actual rendered frame size (important for upscaled SVGs).
    pub fn memory_estimate(&self) -> u64 {
        let frame_size = self.render.size(0);
        let pixels =
            (frame_size.width.0.max(0) as u64).saturating_mul(frame_size.height.0.max(0) as u64);
        pixels
            .saturating_mul(4)
            .saturating_mul(self.meta.frames.max(1) as u64)
    }

    /// Return a transformed copy (rotation/mirror/flip). Animated frame delays
    /// are preserved.
    pub fn transformed(&self, transform: ImageTransform) -> Result<Self, String> {
        use image::{Delay, Frame};

        let mut frames = Vec::with_capacity(self.meta.frames as usize);
        for index in 0..self.meta.frames as usize {
            let mut rgba = self
                .frame_rgba(index)
                .ok_or_else(|| format!("could not read frame {index} for transformation"))?;
            rgba = match transform {
                ImageTransform::Rotate90 => image::imageops::rotate90(&rgba),
                ImageTransform::Rotate180 => image::imageops::rotate180(&rgba),
                ImageTransform::Rotate270 => image::imageops::rotate270(&rgba),
                ImageTransform::Mirror => image::imageops::flip_horizontal(&rgba),
                ImageTransform::Flip => image::imageops::flip_vertical(&rgba),
            };
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let delay_ms = self.delays.get(index).copied().unwrap_or(100);
            frames.push(Frame::from_parts(
                rgba,
                0,
                0,
                Delay::from_numer_denom_ms(delay_ms.max(10), 1000),
            ));
        }

        let mut meta = self.meta.clone();
        if matches!(
            transform,
            ImageTransform::Rotate90 | ImageTransform::Rotate270
        ) {
            std::mem::swap(&mut meta.width, &mut meta.height);
        }
        meta.is_svg = false;
        let render = Arc::new(RenderImage::new(frames));
        Ok(Self {
            path: self.path.clone(),
            name: self.name.clone(),
            meta,
            render,
            delays: self.delays.clone(),
            color_mode: self.color_mode,
        })
    }

    /// Render a single frame for the viewer's animation controls.
    pub fn frame_image(&self, index: usize) -> Option<Arc<RenderImage>> {
        let rgba = self.frame_rgba(index)?;
        let mut frame = image::Frame::new(rgba);
        for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(Arc::new(RenderImage::new(vec![frame])))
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
        let size = self.render.size(index);
        let width = u32::try_from(size.width.0).ok()?;
        let height = u32::try_from(size.height.0).ok()?;
        let mut rgba = self.render.as_bytes(index)?.to_vec();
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
const HEIC_EXTENSIONS: &[&str] = &["heic", "heif"];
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
        render: Arc::new(RenderImage::new(frames)),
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
    let Some(source) = icc else {
        // Untagged images are treated as sRGB, like qView.
        return match target.name.as_str() {
            "sRGB" => Ok(()),
            _ => {
                let Some(source) = builtin_target_icc(&ColorProfile::srgb()) else {
                    return Ok(());
                };
                let Some(target_icc) = resolved_target_icc(target) else {
                    return Ok(());
                };
                apply_icc_frames(frames, &source, &target_icc)
            }
        };
    };
    let Some(target_icc) = resolved_target_icc(target) else {
        return Ok(());
    };
    // Nothing to do when source and target are the same profile.
    if source == target_icc.as_slice() {
        return Ok(());
    }
    apply_icc_frames(frames, source, &target_icc)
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
    if extension.eq_ignore_ascii_case("svg") {
        return true;
    }
    // `image` 0.25 without `avif-native` can recognize .avif but has no
    // decoder, so keep AVIF out of folder lists until decoding is enabled.
    if extension.eq_ignore_ascii_case("avif") {
        return false;
    }
    image::ImageFormat::from_extension(extension)
        .map(|format| format.reading_enabled())
        .unwrap_or(false)
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("svg"))
        .unwrap_or(false)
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

fn decode_gif(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    let decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("could not decode GIF: {err}"))?;
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        match frame {
            Ok(mut frame) => {
                swap_rgba_to_bgra(frame.buffer_mut());
                frames.push(frame);
            }
            Err(err) => eprintln!("picViewerApp: skipping GIF frame: {err}"),
        }
    }
    if frames.is_empty() {
        return Err("GIF contained no decodable frames".to_string());
    }
    Ok(frames)
}

fn decode_webp(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes))
        .map_err(|err| format!("could not decode WebP: {err}"))?;
    if !decoder.has_animation() {
        return decode_static(bytes, ImageFormat::WebP);
    }

    let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        match frame {
            Ok(mut frame) => {
                swap_rgba_to_bgra(frame.buffer_mut());
                frames.push(frame);
            }
            Err(err) => eprintln!("picViewerApp: skipping WebP frame: {err}"),
        }
    }
    if frames.is_empty() {
        return Err("WebP contained no decodable frames".to_string());
    }
    Ok(frames)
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
        assert_eq!(document.render.size(0).width.0, 7);
        assert_eq!(document.render.size(0).height.0, 3);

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
        assert!(document.render.size(0).width.0 > 0);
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
    fn recognises_supported_extensions() {
        assert!(is_image_path(Path::new("photo.JPG")));
        assert!(is_image_path(Path::new("animation.webp")));
        assert!(is_image_path(Path::new("vector.svg")));
        assert!(!is_image_path(Path::new("notes.txt")));
        assert!(is_image_path(Path::new("photo.heic")));
        assert!(is_image_path(Path::new("photo.avif")));
        assert!(is_image_path(Path::new("photo.jxl")));
        assert!(is_image_path(Path::new("photo.jp2")));
    }
}
