use std::{
    cell::RefCell,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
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

/// Whether [`use_srgb_working_space`] was called. Headless renders have no
/// tagged layer, so window tagging is intentionally skipped there.
#[doc(hidden)]
pub fn srgb_working_space() -> bool {
    SRGB_WORKING_SPACE.load(Ordering::Relaxed)
}

/// How decoded colors should be interpreted, mirroring qView's
/// `colorspaceconversion` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorSpaceMode {
    /// Keep the source profile's colors; they are still converted into the
    /// window's working space because a GPU texture cannot carry a per-image
    /// profile (Qt lets the compositor do the equivalent conversion).
    Disabled,
    /// Convert into the window's working space (Display P3 on macOS, sRGB
    /// elsewhere).
    AutoDetect,
    /// Clip to sRGB first, then convert into the working space.
    Srgb,
    /// Convert into Display P3 (the working space on macOS). On Windows and
    /// Linux the surface is sRGB, so this mode falls back to the working
    /// space instead of encoding P3 values into an sRGB layer.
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

/// A qcms profile shared by every step that references it.
///
/// `qcms::Profile` is `Send + Sync` but not `Clone`; `Arc` also keeps the
/// parsed profile alive across the per-worker transforms, so workers no longer
/// re-parse the ICC bytes for every chunk.
pub(super) type PipelineProfile = Arc<qcms::Profile>;

/// One ICC transform step: source profile -> target profile.
pub(super) type PipelineStep = (PipelineProfile, PipelineProfile);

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
    builtin_target_icc(&profile)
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

/// Parse ICC bytes into a shared qcms profile.
pub(super) fn profile_from_icc(icc: &[u8]) -> Option<PipelineProfile> {
    qcms::Profile::new_from_slice(icc, false).map(Arc::from)
}

/// Whether the ICC bytes describe plain sRGB, making any conversion a no-op.
///
/// Callers use this to skip work: a save-in-place that would convert sRGB into
/// sRGB can simply keep the pixels it already has.
pub fn is_srgb_profile(icc: &[u8]) -> bool {
    profile_from_icc(icc).is_some_and(|profile| profile.is_sRGB())
}

/// Whether the profile describes RGB data, the only model this app writes.
///
/// The ICC header's data colour space signature sits at offset 16. Grayscale
/// and CMYK sources are decoded into RGB, so re-embedding their profile would
/// mislabel the bytes — save-in-place must not do that.
pub fn is_rgb_profile(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"RGB ")
}

/// The sRGB profile the pipeline converts into on sRGB targets.
///
/// macOS keeps the system sRGB profile so the existing P3 output stays
/// bit-identical; every other platform uses qcms' built-in sRGB profile, which
/// is what makes embedded ICC profiles take effect on Windows and Linux too.
pub(super) fn srgb_profile() -> PipelineProfile {
    static SRGB: OnceLock<PipelineProfile> = OnceLock::new();
    SRGB.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if let Some(icc) = builtin_target_icc(&ColorProfile::srgb())
            && let Some(profile) = profile_from_icc(&icc)
        {
            return profile;
        }
        Arc::from(qcms::Profile::new_sRGB())
    })
    .clone()
}

/// The profile decoded pixels are converted into before they reach the window.
pub(super) fn working_pipeline_profile() -> Option<PipelineProfile> {
    if SRGB_WORKING_SPACE.load(Ordering::Relaxed) {
        return Some(srgb_profile());
    }
    #[cfg(target_os = "macos")]
    {
        static P3: OnceLock<Option<PipelineProfile>> = OnceLock::new();
        P3.get_or_init(|| {
            builtin_target_icc(&ColorProfile::display_p3()).and_then(|icc| profile_from_icc(&icc))
        })
        .clone()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(srgb_profile())
    }
}

fn target_pipeline_profile(target: &ColorProfile) -> Option<PipelineProfile> {
    if target.name == "sRGB" {
        return Some(srgb_profile());
    }
    #[cfg(target_os = "macos")]
    {
        builtin_target_icc(target).and_then(|icc| profile_from_icc(&icc))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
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
) -> Result<Vec<PipelineStep>, ImageError> {
    let Some(working) = working_pipeline_profile() else {
        return Ok(Vec::new());
    };
    let srgb = srgb_profile();
    let target_is_srgb = Arc::ptr_eq(&working, &srgb);
    let (source, source_is_srgb) = match icc {
        Some(icc) => {
            let profile = profile_from_icc(icc).ok_or_else(|| {
                ImageError::from("could not read the embedded ICC profile".to_string())
                    .or_kind(ImageErrorKind::Color)
            })?;
            let is_srgb = profile.is_sRGB();
            (profile, is_srgb)
        }
        None => {
            // Untagged images are treated as sRGB, like qView. Don't ask qcms
            // to classify the system profile: an untagged file is sRGB by
            // definition and must never pay for an identity transform.
            if target_is_srgb {
                return Ok(Vec::new());
            }
            (srgb.clone(), true)
        }
    };
    if target_is_srgb {
        if source_is_srgb {
            return Ok(Vec::new());
        }
        return Ok(vec![(source, srgb)]);
    }
    let mut steps = Vec::with_capacity(2);
    let current = if mode == ColorSpaceMode::Srgb && !source_is_srgb {
        steps.push((source, srgb.clone()));
        srgb
    } else {
        source
    };
    steps.push((current, working));
    Ok(steps)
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

/// Drop a profile qcms cannot parse.
///
/// Formats whose decoder hands us a container profile (JXL/JP2/AVIF) are
/// filtered through this so a profile qcms does not understand degrades to
/// "untagged" instead of making the image unopenable. Profiles extracted by
/// `embedded_icc` keep the strict path: a corrupt PNG/JPEG profile still
/// fails the load, which is the existing behaviour.
pub(super) fn readable_icc(icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    icc.filter(|icc| profile_from_icc(icc).is_some())
}

/// Apply a single ICC transform to every frame. Kept for callers that already
/// know the exact source/target profiles (tests and external users).
pub fn apply_color_conversion(
    frames: &mut [Frame],
    icc: Option<&[u8]>,
    target: &ColorProfile,
) -> Result<(), ImageError> {
    let Some(target_profile) = target_pipeline_profile(target) else {
        return Ok(());
    };
    let srgb = srgb_profile();
    let target_is_srgb = Arc::ptr_eq(&target_profile, &srgb);
    let (source, source_is_srgb) = match icc {
        Some(icc) => {
            let profile = profile_from_icc(icc).ok_or_else(|| {
                ImageError::from("could not read the source ICC profile".to_string())
                    .or_kind(ImageErrorKind::Color)
            })?;
            let is_srgb = profile.is_sRGB();
            (profile, is_srgb)
        }
        None => {
            if target_is_srgb {
                return Ok(());
            }
            (srgb, true)
        }
    };
    if target_is_srgb && source_is_srgb {
        return Ok(());
    }
    let transform =
        transform_for(&source, &target_profile, qcms::DataType::BGRA8).ok_or_else(|| {
            ImageError::from("could not create the ICC transform".to_string())
                .or_kind(ImageErrorKind::Color)
        })?;
    for frame in frames.iter_mut() {
        transform.apply(frame.buffer_mut().as_mut());
    }
    Ok(())
}

/// Run the decode-time pipeline on decoded frames that have not been wrapped in
/// a `RenderImage` yet.
pub(super) fn apply_color_pipeline_decoded(
    frames: &mut [DecodedFrame],
    steps: &[PipelineStep],
) -> Result<(), ImageError> {
    // Validate the profiles once, so a broken transform fails the load instead
    // of silently leaving unconverted pixels behind.
    build_transforms(steps)?;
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
pub(super) fn apply_pipeline_to_buffer(steps: &[PipelineStep], buffer: &mut [u8]) {
    if steps.is_empty() || buffer.is_empty() {
        return;
    }
    const PARALLEL_THRESHOLD: usize = 2 * 1024 * 1024;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(8);
    if threads <= 1 || buffer.len() < PARALLEL_THRESHOLD {
        for transform in build_transforms_unchecked(steps) {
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
                // qcms transforms are not `Send`; each worker builds its own
                // from the shared profiles, which avoids re-parsing ICC bytes.
                for transform in build_transforms_unchecked(steps) {
                    transform.apply(chunk);
                }
            });
        }
    });
}

/// Build the transforms for a step chain, reporting why a profile failed.
fn build_transforms(steps: &[PipelineStep]) -> Result<Vec<qcms::Transform>, ImageError> {
    steps
        .iter()
        .map(|(source, target)| {
            transform_for(source, target, qcms::DataType::BGRA8).ok_or_else(|| {
                ImageError::from("could not create the ICC transform".to_string())
                    .or_kind(ImageErrorKind::Color)
            })
        })
        .collect()
}

/// Build transforms for a chain that was already validated. If any step fails
/// the whole chain is dropped, so callers keep unconverted pixels instead of
/// applying a partial pipeline out of order.
fn build_transforms_unchecked(steps: &[PipelineStep]) -> Vec<qcms::Transform> {
    let mut transforms = Vec::with_capacity(steps.len());
    for (source, target) in steps {
        match transform_for(source, target, qcms::DataType::BGRA8) {
            Some(transform) => transforms.push(transform),
            None => return Vec::new(),
        }
    }
    transforms
}

/// Build the lazy worker's per-frame processor. The qcms transforms are
/// created inside the worker thread (they are not `Send`), once per thread.
pub(super) fn make_frame_processor(steps: Vec<PipelineStep>) -> FrameProcessorFactory {
    Arc::new(move || {
        let steps = steps.clone();
        Box::new(move |mut frame: Frame| {
            apply_pipeline_to_buffer(&steps, frame.buffer_mut().as_mut());
            frame
        })
    })
}

fn transform_for(
    source: &qcms::Profile,
    target: &qcms::Profile,
    data_type: qcms::DataType,
) -> Option<qcms::Transform> {
    qcms::Transform::new(source, target, data_type, qcms::Intent::Perceptual)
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
    let source = srgb_profile();
    let Some(target) = working_pipeline_profile() else {
        return none;
    };
    if Arc::ptr_eq(&source, &target) {
        return none;
    }
    let bgra = transform_for(&source, &target, qcms::DataType::BGRA8);
    let rgba = transform_for(&source, &target, qcms::DataType::RGBA8);
    UiTransforms { bgra, rgba }
}

/// Convert opaque `0xRRGGBB` UI colors from sRGB into the window working space.
///
/// Only opaque colors are converted: transparency is a compositing property,
/// so callers that need a translucent tint must convert the RGB color first
/// and apply the alpha afterwards.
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
