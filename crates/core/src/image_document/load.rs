//! Decode orchestration: metadata probe, proxy / animation / special-format
//! paths, thumbnail sizing and the color pipeline.
//!
//! Split out of `mod.rs` so the document facade stays readable; per-format
//! decoding lives in the sibling modules.

use super::*;

/// Byte source for a decode. `Bytes` is for images already in memory
/// (clipboard, downloads, tests); `path` is still used for the display name,
/// format hints and the document path.
enum ImageSource<'a> {
    File { path: &'a Path },
    Bytes { path: &'a Path, bytes: &'a [u8] },
}

/// Whether a decode converts pixels into the window working space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorHandling {
    Convert,
    /// Keep the file's own encoding so a save can write the values back.
    Preserve,
}

/// What to do with the source profile for one decode.
enum ColorPlan {
    /// ICC transforms to run over the BGRA buffer.
    Steps(Vec<PipelineStep>),
    /// A grayscale profile: the value of every channel goes through this
    /// 256-entry tone map (see `gray_lut_for`). Boxed because the LUT would
    /// otherwise make this variant far larger than the common one.
    Gray(Box<[u8; 256]>),
}

impl ColorPlan {
    fn steps(&self) -> &[PipelineStep] {
        match self {
            Self::Steps(steps) => steps,
            // Animations never carry a grayscale profile in practice; if one
            // does, showing its encoded values beats converting only some
            // frames.
            Self::Gray(_) => &[],
        }
    }
}

/// Plan the colour conversion for one decode; `Preserve` leaves the encoded
/// values untouched.
fn color_plan(
    icc: Option<&[u8]>,
    mode: ColorSpaceMode,
    color: ColorHandling,
) -> Result<ColorPlan, ImageError> {
    if color == ColorHandling::Preserve {
        return Ok(ColorPlan::Steps(Vec::new()));
    }
    if let Some(lut) = gray_lut_for(icc, mode) {
        return Ok(ColorPlan::Gray(Box::new(lut)));
    }
    Ok(ColorPlan::Steps(resolve_color_pipeline(icc, mode)?))
}

/// Run a plan over decoded frames that have not been wrapped in a
/// `RenderImage` yet.
/// Run a plan over decoded frames that have not been wrapped in a
/// `RenderImage` yet, recording a profile the CMS could not apply.
fn apply_color_plan(
    frames: &mut [DecodedFrame],
    plan: &ColorPlan,
    meta: &mut ImageMeta,
) -> Result<(), ImageError> {
    match plan {
        // Colour conversion never fails the load: an unusable profile shows the
        // file untagged instead, and the flag makes that visible in File Info.
        ColorPlan::Steps(steps) => {
            if apply_color_pipeline_decoded(frames, steps) {
                meta.color_profile_unapplied = true;
            }
            Ok(())
        }
        ColorPlan::Gray(lut) => {
            for frame in frames.iter_mut() {
                apply_gray_lut(frame.bgra_mut(), lut);
            }
            Ok(())
        }
    }
}

/// Whether a write-back path should spend a second decode to keep the file's
/// own encoding.
///
/// Split from [`load_preserved_source`] so the policy can be tested without a
/// file. Grayscale/CMYK profiles cannot describe the RGB bytes a decode
/// produced, so they are never preserved; an sRGB or untagged source only
/// needs the extra decode when the working space is wider than sRGB (macOS),
/// because elsewhere the working-space pixels already are the source values.
pub(super) fn source_redecode_worthwhile(icc: Option<&[u8]>, working_is_srgb: bool) -> bool {
    if !can_preserve_source_space(icc) {
        return false;
    }
    !(icc.is_none_or(is_srgb_profile) && working_is_srgb)
}

/// Re-decode `path` untouched, with `orientation` replayed, for write-back paths
/// (Save Image As and the crop overwrite).
///
/// The viewer stores pixels in the window working space, so saving them
/// directly would retag the file and, on a wide-gamut source, permanently clip
/// everything outside that space. The returned document keeps the file's own
/// encoding; the second value is the ICC profile that describes it — the
/// source's own profile, or an explicit sRGB profile for an untagged source.
///
/// `None` means there is nothing to preserve and the caller should keep the
/// working-space pixels it already has. That covers grayscale/CMYK sources,
/// sRGB/untagged files when the working space is also sRGB (a second decode
/// would only cost time), and any decode or transform failure.
pub fn load_preserved_source(
    path: &Path,
    orientation: ImageOrientation,
) -> Option<(ImageDocument, Option<Vec<u8>>)> {
    let icc = embedded_profile(path);
    if !source_redecode_worthwhile(icc.as_deref(), working_profile().name == "sRGB") {
        return None;
    }
    let document = ImageDocument::load_source_space(path).ok()?;
    let document = orientation.apply(document).ok()?;
    // An untagged source is sRGB by convention; its encoded values were not
    // converted, so tag them sRGB explicitly. Using the working-space profile
    // instead would label them Display P3 on macOS and change how other
    // applications interpret the bytes.
    let icc = icc.or_else(super::color::srgb_icc);
    Some((document, icc))
}

impl ImageDocument {
    /// Decode an image while ignoring its embedded profile.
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

    /// Decode the file at full resolution and leave its pixels in the file's
    /// own encoding: no ICC transform is applied.
    ///
    /// Save-in-place needs this. The viewer stores pixels in the window working
    /// space (sRGB on Windows/Linux, Display P3 on macOS), so rewriting a crop
    /// from that document would retag the colours and, on a wide-gamut source,
    /// permanently clip whatever fell outside the working space. Decoding
    /// again without the transform keeps the original values, which are then
    /// written back together with the original profile.
    ///
    /// The returned document records `ColorSpaceMode::Disabled` and is meant to
    /// be used and dropped; it must not enter the document cache.
    pub fn load_source_space(path: &Path) -> Result<Self, ImageError> {
        Self::load_with_inner_color(
            path,
            ColorSpaceMode::Disabled,
            false,
            ColorHandling::Preserve,
        )
        .map_err(|error| error.or_kind(ImageErrorKind::Decode))
    }

    /// Decode only what a thumbnail tile needs.
    ///
    /// `max_pixels` is the pixel budget of the tile (see
    /// [`thumbnail_budget`]). JPEG goes through reduced DCT scaling and PNG
    /// through row streaming, so the full-resolution buffer never exists;
    /// other formats decode their first frame and are then downscaled.
    /// Animated files produce a single still frame — a strip of tiles never
    /// plays them.
    pub fn load_thumbnail(
        path: &Path,
        mode: ColorSpaceMode,
        max_pixels: u64,
    ) -> Result<Self, ImageError> {
        Self::load_from_source(
            ImageSource::File { path },
            mode,
            DEFAULT_LAZY_THRESHOLD,
            None,
            true,
            Some(max_pixels.max(1)),
            ColorHandling::Convert,
        )
        .map_err(|error| error.or_kind(ImageErrorKind::Decode))
    }

    /// `lazy_threshold` is the decoded size above which an animated GIF/WebP is
    /// decoded on demand instead of fully materialised. Tests lower it to
    /// exercise the lazy path with tiny fixtures.
    #[cfg(test)]
    pub(super) fn load_with_threshold(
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
            None,
            ColorHandling::Convert,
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
            None,
            ColorHandling::Convert,
        )
    }

    fn load_with_inner_color(
        path: &Path,
        mode: ColorSpaceMode,
        allow_proxy: bool,
        color: ColorHandling,
    ) -> Result<Self, ImageError> {
        Self::load_from_source(
            ImageSource::File { path },
            mode,
            DEFAULT_LAZY_THRESHOLD,
            None,
            allow_proxy,
            None,
            color,
        )
    }

    fn load_from_source(
        source: ImageSource<'_>,
        mode: ColorSpaceMode,
        lazy_threshold: u64,
        known_meta: Option<ImageMeta>,
        allow_proxy: bool,
        thumbnail_pixels: Option<u64>,
        color: ColorHandling,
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
        let exceeds_limit = (meta.width as u64)
            .saturating_mul(meta.height as u64)
            .saturating_mul(4)
            > decode_limit;
        // JPEG proxies decode at a reduced DCT size, so they can safely handle a
        // source larger than the full-decode limit; the fallback below re-checks
        // when the scaled decode is not possible (CMYK/16-bit/corrupt).
        if exceeds_limit && !scaled_proxy_skips_limit(allow_proxy, meta.format) {
            return Err(decode_limit_error(meta.width, meta.height, decode_limit));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();

        register_decoder_hooks();
        // Thumbnails ride the same scaled-decode paths with the tile's own
        // budget; the large-still proxy budget would still decode far more
        // pixels than a 40 px tile can show.
        let scaled_budget = thumbnail_pixels.unwrap_or_else(proxy_pixel_budget);
        if is_heic(path) {
            let (mut frames, icc) = decode_heic(bytes)?;
            meta.color_profile_unapplied |= color == ColorHandling::Convert
                && icc
                    .as_deref()
                    .is_some_and(|icc| profile_was_unusable(icc, mode));
            let icc = readable_icc(icc);
            let plan = color_plan(icc.as_deref(), mode, color)?;
            apply_color_plan(&mut frames, &plan, &mut meta)?;
            return finish_single_frame(
                path,
                name,
                meta,
                frames,
                mode,
                allow_proxy,
                thumbnail_pixels,
            );
        }
        if is_avif(path) {
            let (mut frames, icc) = decode_avif(bytes)?;
            meta.color_profile_unapplied |= color == ColorHandling::Convert
                && icc
                    .as_deref()
                    .is_some_and(|icc| profile_was_unusable(icc, mode));
            let icc = readable_icc(icc);
            let plan = color_plan(icc.as_deref(), mode, color)?;
            apply_color_plan(&mut frames, &plan, &mut meta)?;
            return finish_single_frame(
                path,
                name,
                meta,
                frames,
                mode,
                allow_proxy,
                thumbnail_pixels,
            );
        }
        if is_jxl(path) || is_jp2(path) {
            // Both decoders expose the container ICC through the `image`
            // decoder trait; JXL always returns one (its rendered profile).
            let (mut frames, icc) = decode_hooked(bytes)?;
            meta.color_profile_unapplied |= color == ColorHandling::Convert
                && icc
                    .as_deref()
                    .is_some_and(|icc| profile_was_unusable(icc, mode));
            let icc = readable_icc(icc);
            let plan = color_plan(icc.as_deref(), mode, color)?;
            apply_color_plan(&mut frames, &plan, &mut meta)?;
            return finish_single_frame(
                path,
                name,
                meta,
                frames,
                mode,
                allow_proxy,
                thumbnail_pixels,
            );
        }
        if meta.is_svg {
            // A thumbnail rasterises at its tile budget. The viewer opens with
            // a display-sized proxy and upgrades to the 4096 px target on
            // demand, so a small icon does not allocate and render sixteen
            // megapixels before it is on screen.
            let full_dimensions = (meta.width, meta.height);
            let full_raster = full_raster_dimensions(meta.width, meta.height);
            let frame = match thumbnail_pixels {
                Some(budget) => decode_svg_scaled(bytes, (budget as f64).sqrt() as f32)?,
                None if allow_proxy => decode_svg_scaled(bytes, SVG_PROXY_LONGEST_SIDE)?,
                None => decode_svg(bytes)?,
            };
            let frame_dimensions = frame.dimensions();
            meta.frames = 1;
            let mut document = Self::from_parts(
                path.to_path_buf(),
                name,
                meta,
                render_decoded_frames(vec![frame]),
                vec![0],
                mode,
            );
            document.is_proxy = match thumbnail_pixels {
                // Thumbnails are scaled stand-ins by definition.
                Some(_) => frame_dimensions != full_dimensions,
                // The viewer raster is a proxy unless it already reaches the
                // full target (tiny SVGs stop at the 32x upscale cap), in
                // which case an upgrade would redraw the same pixels.
                None => allow_proxy && frame_dimensions != full_raster,
            };
            return Ok(document);
        }

        let format =
            image::guess_format(bytes).map_err(|err| format!("unrecognized image data: {err}"))?;
        let icc = embedded_icc(bytes, format);
        meta.color_profile_unapplied |= color == ColorHandling::Convert
            && icc
                .as_deref()
                .is_some_and(|icc| profile_was_unusable(icc, mode));
        let plan = color_plan(icc.as_deref(), mode, color)?;

        // Large JPEGs can decode at a reduced DCT size; this avoids the peak
        // allocation of decoding the full image before downscaling.
        if allow_proxy
            && format == ImageFormat::Jpeg
            && let Some(mut frames) = decode_jpeg_scaled(bytes, scaled_budget)
        {
            apply_color_plan(&mut frames, &plan, &mut meta)?;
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
        // Large non-interlaced PNGs stream rows straight into the proxy, so the
        // full-resolution buffer never exists (the PNG twin of the DCT path).
        if allow_proxy
            && format == ImageFormat::Png
            && !is_apng(bytes)
            && let Some(mut frames) = png_stream::decode_png_scaled(bytes, scaled_budget)
        {
            apply_color_plan(&mut frames, &plan, &mut meta)?;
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
        // A thumbnail strip never plays animations, so thumbnails skip the
        // frame/delay machinery and let the static path decode frame one.
        let streamed_animation = thumbnail_pixels.is_none()
            && (matches!(format, ImageFormat::Gif)
                || (format == ImageFormat::WebP && webp_is_animated(bytes)));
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
                    let (seed, color_degraded) = decode_animation_prefix(
                        bytes,
                        format,
                        crate::animation::WINDOW.min(frame_count),
                        plan.steps(),
                    )?;
                    meta.color_profile_unapplied = color_degraded;
                    meta.format = format;
                    meta.width = info.width;
                    meta.height = info.height;
                    meta.frames = frame_count as u32;
                    meta.mime_override = special_mime(path);
                    let lazy = LazyAnimation::new(
                        Arc::<[u8]>::from(bytes),
                        format,
                        make_frame_processor(plan.steps().to_vec()),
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

            let scan = scan_image_animation(bytes, format, lazy_threshold, plan.steps())?;
            meta.color_profile_unapplied |= scan.color_degraded;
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
                    make_frame_processor(plan.steps().to_vec()),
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
        if thumbnail_pixels.is_none() && format == ImageFormat::Png && is_apng(bytes) {
            let source = parse_apng(bytes)?;
            let frame_count = source.frames.len();
            let (width, height) = (source.header.width, source.header.height);
            let canvas_bytes = (width as u64)
                .saturating_mul(height as u64)
                .saturating_mul(4);
            let lazy = canvas_bytes.saturating_mul(frame_count as u64) > lazy_threshold;
            let delays: Vec<u32> = source.frames.iter().map(|frame| frame.delay_ms).collect();

            let decode_count = if lazy {
                crate::animation::WINDOW.min(frame_count)
            } else {
                frame_count
            };
            let mut canvas = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 0]));
            let mut frames = Vec::with_capacity(decode_count);
            // Build the colour chain once: it bakes tone-curve tables, and the
            // composed frames only need one conversion each. An unusable chain
            // degrades to "untagged" instead of failing the whole animation.
            let pipeline = ColorPipeline::new_lenient(plan.steps());
            meta.color_profile_unapplied |= !plan.steps().is_empty() && pipeline.is_empty();
            for index in 0..decode_count {
                let control = source.frames[index].clone();
                let mut frame = compose_apng_frame(bytes, &source, &control, &mut canvas)?;
                // Composed frames are RGBA; frames are stored BGRA for GPUI.
                swap_rgba_to_bgra(frame.buffer_mut());
                pipeline.apply(frame.buffer_mut().as_mut());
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
                    make_frame_processor(plan.steps().to_vec()),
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
        apply_color_plan(&mut frames, &plan, &mut meta)?;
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

        let proxied = match thumbnail_pixels {
            Some(budget) => downscale_to_budget(&mut frames, width, height, budget),
            None => apply_proxy(&mut frames, width, height, allow_proxy),
        };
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
}
