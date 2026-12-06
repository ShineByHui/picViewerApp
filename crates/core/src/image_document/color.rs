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
    /// Ignore the embedded profile and treat the file as sRGB, mirroring
    /// qView's "Disabled" setting: the profile is not trusted, but the pixels
    /// are still moved into the window's working space because a GPU texture
    /// cannot carry a per-image profile.
    Disabled,
    /// Convert into the window's working space using the embedded profile
    /// (Display P3 on macOS, sRGB elsewhere).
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
/// mislabel the bytes — save-in-place must not do that. The display pipeline
/// uses the same check as a guard: qcms would need Gray8/CMYK input for those
/// profiles, and a BGRA8 buffer fed to them is either misread or rejected.
pub fn is_rgb_profile(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"RGB ")
}

/// Whether the profile describes grayscale data.
///
/// qcms cannot turn a Gray8 buffer into the BGRA8 the window expects, so gray
/// profiles take a separate path: their tone curve is applied directly (see
/// [`gray_lut_for`]). Accepting them here keeps a Gray Gamma 2.2 file from
/// being displayed with the sRGB curve, which lifts the midtones.
pub fn is_gray_profile(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"GRAY")
}

/// Whether a file's own encoding can be written back on save/export.
///
/// Untagged files qualify: their bytes are still the source values, so writing
/// them back unchanged is the most faithful result. Only a non-RGB profile
/// disqualifies a file — the decode produced RGB, so the old profile no longer
/// describes those bytes and re-embedding it would mislabel them.
pub fn can_preserve_source_space(icc: Option<&[u8]>) -> bool {
    icc.is_none_or(is_rgb_profile)
}

/// Build the 256-entry tone map for a grayscale source profile.
///
/// The decoded buffer is already RGB, but all three channels carry the file's
/// gray value. Re-encoding that value through the profile's `kTRC` and then
/// through the sRGB curve puts it in the window's working space (Display P3
/// shares the sRGB transfer function). `None` means "nothing to apply": the
/// mode ignores profiles, the profile is not grayscale, or its curve type is
/// one this parser does not know — in which case the file keeps its old
/// untagged behaviour instead of being converted with a guessed curve.
pub(super) fn gray_lut_for(icc: Option<&[u8]>, mode: ColorSpaceMode) -> Option<[u8; 256]> {
    if mode == ColorSpaceMode::Disabled {
        return None;
    }
    let icc = icc.filter(|icc| is_gray_profile(icc))?;
    let curve = gray_tone_curve(icc)?;
    let mut lut = [0u8; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        *slot = srgb_encode(curve.linear(value as f64 / 255.0));
    }
    Some(lut)
}

/// Apply a gray tone map to a BGRA buffer, keeping alpha untouched.
pub(super) fn apply_gray_lut(buffer: &mut [u8], lut: &[u8; 256]) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        let gray = lut[pixel[2] as usize];
        pixel[0] = gray;
        pixel[1] = gray;
        pixel[2] = gray;
    }
}

/// The tone curve of a grayscale ICC profile.
enum ToneCurve {
    Gamma(f64),
    Table(Vec<u16>),
}

impl ToneCurve {
    /// Device value in 0..=1 to linear light in 0..=1.
    fn linear(&self, value: f64) -> f64 {
        let value = value.clamp(0.0, 1.0);
        match self {
            Self::Gamma(gamma) => value.powf(*gamma),
            Self::Table(table) => {
                if table.len() < 2 {
                    return value;
                }
                let position = value * (table.len() - 1) as f64;
                let index = position.floor() as usize;
                let fraction = position - index as f64;
                let low = table[index] as f64 / 65535.0;
                let high = table[(index + 1).min(table.len() - 1)] as f64 / 65535.0;
                low + (high - low) * fraction
            }
        }
    }
}

/// Read the `kTRC` tag of a grayscale profile.
///
/// Only `curv` (gamma or sampled table) and `para` type 0 (pure gamma) are
/// understood. The other parametric types combine offsets and gains that have
/// no equivalent in the sRGB encode below, so they fall back to "untagged".
fn gray_tone_curve(icc: &[u8]) -> Option<ToneCurve> {
    let count = u32::from_be_bytes(icc.get(128..132)?.try_into().ok()?) as usize;
    // A tag table that claims more entries than the profile can hold is
    // corrupt; refuse it instead of walking out of bounds.
    let table_end = 132usize.checked_add(count.checked_mul(12)?)?;
    if table_end > icc.len() {
        return None;
    }
    for index in 0..count {
        let entry = 132 + index * 12;
        if icc.get(entry..entry + 4)? != b"kTRC" {
            continue;
        }
        let offset = u32::from_be_bytes(icc.get(entry + 4..entry + 8)?.try_into().ok()?) as usize;
        let size = u32::from_be_bytes(icc.get(entry + 8..entry + 12)?.try_into().ok()?) as usize;
        let data = icc.get(offset..offset.checked_add(size)?)?;
        let kind = data.get(0..4)?;
        if kind == b"curv" {
            let values = u32::from_be_bytes(data.get(8..12)?.try_into().ok()?) as usize;
            return match values {
                0 => Some(ToneCurve::Gamma(1.0)),
                1 => {
                    let fixed = u16::from_be_bytes(data.get(12..14)?.try_into().ok()?);
                    Some(ToneCurve::Gamma(fixed as f64 / 256.0))
                }
                n => {
                    let table: Vec<u16> = (0..n)
                        .map(|i| {
                            let at = 12 + i * 2;
                            data.get(at..at + 2)
                                .and_then(|bytes| bytes.try_into().ok())
                                .map(u16::from_be_bytes)
                        })
                        .collect::<Option<_>>()?;
                    Some(ToneCurve::Table(table))
                }
            };
        }
        if kind == b"para" {
            let function = u16::from_be_bytes(data.get(8..10)?.try_into().ok()?);
            if function != 0 {
                return None;
            }
            let gamma = s15_fixed16(data.get(12..16)?)?;
            return Some(ToneCurve::Gamma(gamma));
        }
        return None;
    }
    None
}

fn s15_fixed16(bytes: &[u8]) -> Option<f64> {
    let raw = i32::from_be_bytes(bytes.try_into().ok()?);
    Some(raw as f64 / 65536.0)
}

/// Encode linear light with the sRGB transfer function.
fn srgb_encode(linear: f64) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let encoded = if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (encoded.clamp(0.0, 1.0) * 255.0).round() as u8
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
    // `Disabled` means "do not trust the embedded profile", not "skip the
    // pipeline": the window surface has a single fixed tag (Display P3 on
    // macOS), so an sRGB file left unconverted would be read as P3 and shift.
    // Treating the source as untagged reproduces qView's Disabled behaviour.
    let icc = if mode == ColorSpaceMode::Disabled {
        None
    } else {
        icc
    };
    // Only RGB profiles may drive a BGRA8 transform. qcms needs Gray8 or CMYK
    // input for the other colour models: handing it BGRA8 makes a Gray profile
    // read as GrayA8 (shifted pixels) and a CMYK profile fail to build, so
    // those files are displayed as if they were untagged — which is exactly how
    // they behaved before the pipeline ran on every platform.
    let rgb_icc = icc.filter(|icc| is_rgb_profile(icc));
    let (source, source_is_srgb) = match rgb_icc {
        Some(icc) => match profile_from_icc(icc) {
            Some(profile) => {
                let is_srgb = profile.is_sRGB();
                (profile, is_srgb)
            }
            None => {
                // A corrupt or unsupported profile must not make the image
                // unopenable; qView still displays the file. Degrade to
                // "untagged" and keep the original bytes untouched on disk.
                crate::log_warn!("ignoring an ICC profile that qcms cannot parse");
                if target_is_srgb {
                    return Ok(Vec::new());
                }
                (srgb.clone(), true)
            }
        },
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

/// Drop a profile this pipeline cannot use.
///
/// Formats whose decoder hands us a container profile (JXL/JP2/AVIF/HEIF) are
/// filtered through this so a profile qcms does not understand degrades to
/// "untagged" instead of making the image unopenable. Profiles extracted by
/// `embedded_icc` keep the strict path: a corrupt PNG/JPEG profile is handled
/// by [`resolve_color_pipeline`], which also degrades to "untagged". Grayscale
/// profiles stay as long as their tone curve can be read — they never reach
/// qcms, so a profile qcms rejects is still usable here.
pub(super) fn readable_icc(icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    icc.filter(|icc| {
        if is_gray_profile(icc) {
            return gray_tone_curve(icc).is_some();
        }
        is_rgb_profile(icc) && profile_from_icc(icc).is_some()
    })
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
    let rgb_icc = icc.filter(|icc| is_rgb_profile(icc));
    let (source, source_is_srgb) = match rgb_icc {
        Some(icc) => match profile_from_icc(icc) {
            Some(profile) => {
                let is_srgb = profile.is_sRGB();
                (profile, is_srgb)
            }
            None => {
                crate::log_warn!("ignoring an ICC profile that qcms cannot parse");
                if target_is_srgb {
                    return Ok(());
                }
                (srgb, true)
            }
        },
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
///
/// Single colors are common on the render path (background, tints), so this
/// keeps the four bytes on the stack instead of routing through the slice
/// helper's buffer allocation.
pub fn convert_ui_color(color: u32) -> u32 {
    let mut bytes = [
        (color & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        ((color >> 16) & 0xFF) as u8,
        0xFF,
    ];
    with_ui_transforms(|transforms| {
        if let Some(transform) = &transforms.bgra {
            transform.apply(&mut bytes);
        }
    });
    ((bytes[2] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[0] as u32
}

/// Convert RGBA UI pixels (system file/app icons) into the working space.
pub fn convert_ui_rgba(rgba: &mut [u8]) {
    with_ui_transforms(|transforms| {
        if let Some(transform) = &transforms.rgba {
            transform.apply(rgba);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single-color fast path must agree with the slice helper in both
    /// branches: identity (sRGB working space, the test default) and an actual
    /// transform chain when the platform provides one.
    #[test]
    fn single_color_conversion_matches_the_slice_path() {
        for color in [0x000000, 0xFFFFFF, 0x1C1C1E, 0xE8BC55, 0x29B3E7] {
            let mut batch = [color];
            convert_ui_colors(&mut batch);
            assert_eq!(convert_ui_color(color), batch[0], "color {color:#08X}");
        }
    }
}
