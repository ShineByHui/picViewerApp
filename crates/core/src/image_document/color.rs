use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, Ordering},
};

use super::*;

/// Set by headless renderers (the snapshot example and pixel tests) whose
/// output has no tagged layer to carry the Display P3 working space.
static SRGB_WORKING_SPACE: AtomicBool = AtomicBool::new(false);

/// Decode UI and image colors in sRGB instead of the platform's display-tagged
/// working space. Only meaningful for headless rendering and tests.
#[doc(hidden)]
pub fn use_srgb_working_space() {
    SRGB_WORKING_SPACE.store(true, Ordering::Relaxed);
}

/// How decoded colors should be interpreted, mirroring qView's
/// `colorspaceconversion` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorSpaceMode {
    /// Keep the source profile's colors; they are still converted into the
    /// window's working space because a GPU texture cannot carry a per-image
    /// profile (Qt lets the compositor do the equivalent conversion).
    Disabled,
    /// Convert into the window's working space (Display P3 on macOS).
    AutoDetect,
    /// Clip to sRGB first, then convert into the working space.
    Srgb,
    /// Convert into Display P3 (the working space on macOS).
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

    /// Only the macOS working space is Display P3; compiling it elsewhere would
    /// leave an unused function behind (the sole call site is cfg'd out too).
    #[cfg(target_os = "macos")]
    fn display_p3() -> Self {
        Self {
            icc: Vec::new(),
            name: "Display P3".to_string(),
        }
    }
}

/// The color space GPUI's window is tagged with.
///
/// On macOS `ui::window::ensure_working_color_space` tags every CAMetalLayer as
/// Display P3, so image pixels and UI colors are converted into P3 and Core
/// Animation maps the finished window to the display profile. Elsewhere the
/// layer is an untagged sRGB surface, so sRGB is the working space.
pub fn working_profile() -> ColorProfile {
    if SRGB_WORKING_SPACE.load(Ordering::Relaxed) {
        return ColorProfile::srgb();
    }
    #[cfg(target_os = "macos")]
    {
        ColorProfile::display_p3()
    }
    #[cfg(not(target_os = "macos"))]
    {
        ColorProfile::srgb()
    }
}

/// ICC bytes for the space decoded pixels are stored in, unless that space is
/// plain sRGB. Exports embed this so other viewers do not reinterpret Display
/// P3 pixels as sRGB.
pub fn working_space_icc() -> Option<Vec<u8>> {
    let profile = working_profile();
    if profile.name == "sRGB" {
        return None;
    }
    resolved_target_icc(&profile)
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

/// ICC transforms to run in order when decoding with `mode`.
///
/// The final target is always the window's working space. `Srgb` inserts an
/// extra sRGB step so out-of-sRGB colors are clipped like qView's sRGB mode;
/// every other mode converts straight from the source profile (embedded, or
/// sRGB for untagged files) to the working space.
pub(super) fn resolve_color_pipeline(
    icc: Option<&[u8]>,
    mode: ColorSpaceMode,
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let Some(working) = resolved_target_icc(&working_profile()) else {
        return Vec::new();
    };
    let Some(srgb) = builtin_target_icc(&ColorProfile::srgb()) else {
        return Vec::new();
    };
    let mut current = icc.map(<[u8]>::to_vec).unwrap_or_else(|| srgb.clone());
    let mut steps = Vec::new();
    if mode == ColorSpaceMode::Srgb && current != srgb {
        steps.push((current, srgb.clone()));
        current = srgb;
    }
    if current != working {
        steps.push((current, working));
    }
    steps
}

/// Extract an embedded ICC profile from the container bytes.
pub(super) fn embedded_icc(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    use image::ImageDecoder as _;

    let reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut decoder = reader.into_decoder().ok()?;
    match decoder.icc_profile() {
        Ok(Some(profile)) if !profile.is_empty() => Some(profile),
        _ => None,
    }
}

/// Apply a single ICC transform to every frame. Kept for callers that already
/// know the exact source/target profiles (tests and external users).
pub fn apply_color_conversion(
    frames: &mut [Frame],
    icc: Option<&[u8]>,
    target: &ColorProfile,
) -> Result<(), ImageError> {
    let Some((source, target_icc)) = resolve_icc_pair(icc, target) else {
        return Ok(());
    };
    apply_icc_frames(frames, &source, &target_icc)
        .map_err(|error| error.or_kind(ImageErrorKind::Color))
}

/// Run the decode-time pipeline on decoded frames that have not been wrapped in
/// a `RenderImage` yet.
pub(super) fn apply_color_pipeline_decoded(
    frames: &mut [DecodedFrame],
    steps: &[(Vec<u8>, Vec<u8>)],
) -> Result<(), ImageError> {
    // Validate the profiles once, so a broken transform fails the load instead
    // of silently leaving unconverted pixels behind.
    build_transforms(steps).map_err(|e| e.or_kind(ImageErrorKind::Color))?;
    for frame in frames.iter_mut() {
        apply_pipeline_to_buffer(steps, frame.bgra_mut());
    }
    Ok(())
}

/// Apply a transform chain to one BGRA/RGBA buffer.
///
/// Large stills are split across scoped threads: the ICC transform is
/// per-pixel, and on a 40 MP photo a single-threaded qcms pass costs several
/// hundred milliseconds. Small buffers (animation frames, UI colors) stay
/// sequential because thread setup would dominate.
pub(super) fn apply_pipeline_to_buffer(steps: &[(Vec<u8>, Vec<u8>)], buffer: &mut [u8]) {
    if steps.is_empty() || buffer.is_empty() {
        return;
    }
    const PARALLEL_THRESHOLD: usize = 2 * 1024 * 1024;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(8);
    if threads <= 1 || buffer.len() < PARALLEL_THRESHOLD {
        let transforms = build_transforms(steps).unwrap_or_default();
        for transform in &transforms {
            transform.apply(buffer);
        }
        return;
    }
    // Chunks must contain whole pixels: all supported data types are 4 bytes
    // per pixel here (BGRA8/RGBA8).
    let chunk_len = (buffer.len() / threads) & !3;
    if chunk_len == 0 {
        return;
    }
    std::thread::scope(|scope| {
        for chunk in buffer.chunks_mut(chunk_len) {
            scope.spawn(move || {
                let transforms = build_transforms(steps).unwrap_or_default();
                for transform in &transforms {
                    transform.apply(chunk);
                }
            });
        }
    });
}

/// Resolve the source/target ICC pair once for the single-transform helper.
pub(super) fn resolve_icc_pair(
    icc: Option<&[u8]>,
    target: &ColorProfile,
) -> Option<(Vec<u8>, Vec<u8>)> {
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

fn transform_for(
    source: &[u8],
    target: &[u8],
    data_type: qcms::DataType,
) -> Option<qcms::Transform> {
    let source = qcms::Profile::new_from_slice(source, false)?;
    let target = qcms::Profile::new_from_slice(target, false)?;
    qcms::Transform::new(&source, &target, data_type, qcms::Intent::Perceptual)
}

fn build_transforms(steps: &[(Vec<u8>, Vec<u8>)]) -> Result<Vec<qcms::Transform>, ImageError> {
    steps
        .iter()
        .map(|(source, target)| {
            icc_transform_or_error(source, target)
                .map_err(|error| error.or_kind(ImageErrorKind::Color))
        })
        .collect()
}

/// Build the lazy worker's per-frame processor. The qcms transforms are
/// created inside the worker thread (they are not `Send`), once per thread.
pub(super) fn make_frame_processor(steps: Vec<(Vec<u8>, Vec<u8>)>) -> FrameProcessorFactory {
    Arc::new(move || {
        let steps = steps.clone();
        Box::new(move |mut frame: Frame| {
            apply_pipeline_to_buffer(&steps, frame.buffer_mut().as_mut());
            frame
        })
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

fn apply_icc_frames(frames: &mut [Frame], source: &[u8], target: &[u8]) -> Result<(), ImageError> {
    let transform = icc_transform_or_error(source, target)?;
    for frame in frames.iter_mut() {
        transform.apply(frame.buffer_mut().as_mut());
    }
    Ok(())
}

fn icc_transform_or_error(source: &[u8], target: &[u8]) -> Result<qcms::Transform, ImageError> {
    transform_for(source, target, qcms::DataType::BGRA8)
        .ok_or_else(|| "could not create the ICC transform".to_string().into())
}

/// sRGB → working-space transforms for UI colors and icons, cached per thread.
struct UiTransforms {
    bgra: Option<qcms::Transform>,
    rgba: Option<qcms::Transform>,
}

thread_local! {
    static UI_TRANSFORMS: RefCell<Option<UiTransforms>> = const { RefCell::new(None) };
}

fn with_ui_transforms<R>(f: impl FnOnce(&UiTransforms) -> R) -> R {
    UI_TRANSFORMS.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(build_ui_transforms());
        }
        f(slot.as_ref().expect("initialized above"))
    })
}

fn build_ui_transforms() -> UiTransforms {
    let none = UiTransforms {
        bgra: None,
        rgba: None,
    };
    let Some(source) = builtin_target_icc(&ColorProfile::srgb()) else {
        return none;
    };
    let Some(target) = resolved_target_icc(&working_profile()) else {
        return none;
    };
    if source == target {
        return none;
    }
    let bgra = transform_for(&source, &target, qcms::DataType::BGRA8);
    let rgba = transform_for(&source, &target, qcms::DataType::RGBA8);
    UiTransforms { bgra, rgba }
}

/// Convert opaque `0xRRGGBB` UI colors from sRGB into the window working space.
pub fn convert_ui_colors(colors: &mut [u32]) {
    with_ui_transforms(|transforms| {
        let Some(transform) = &transforms.bgra else {
            return;
        };
        let mut bytes = Vec::with_capacity(colors.len() * 4);
        for color in colors.iter() {
            bytes.extend_from_slice(&[
                (color & 0xFF) as u8,
                ((color >> 8) & 0xFF) as u8,
                ((color >> 16) & 0xFF) as u8,
                0xFF,
            ]);
        }
        transform.apply(&mut bytes);
        for (index, color) in colors.iter_mut().enumerate() {
            let offset = index * 4;
            *color = ((bytes[offset + 2] as u32) << 16)
                | ((bytes[offset + 1] as u32) << 8)
                | bytes[offset] as u32;
        }
    });
}

/// Convert one opaque `0xRRGGBB` UI color from sRGB into the working space.
pub fn convert_ui_color(color: u32) -> u32 {
    let mut colors = [color];
    convert_ui_colors(&mut colors);
    colors[0]
}

/// Convert RGBA UI pixels (system file/app icons) into the working space.
pub fn convert_ui_rgba(rgba: &mut [u8]) {
    with_ui_transforms(|transforms| {
        if let Some(transform) = &transforms.rgba {
            transform.apply(rgba);
        }
    });
}
