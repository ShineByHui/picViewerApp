use std::{
    cell::RefCell,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use moxcms::{CmsError, ColorProfile as IccProfile, DataColorSpace, Layout, TransformOptions};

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

/// A parsed ICC profile shared by every step that references it.
///
/// `moxcms::ColorProfile` is `Send + Sync` and owns the parsed LUTs, so `Arc`
/// keeps it alive across worker threads without re-parsing the bytes.
pub(super) type PipelineProfile = Arc<IccProfile>;

/// One ICC transform step: source profile -> target profile.
pub(super) type PipelineStep = (PipelineProfile, PipelineProfile);

/// A built transform: 8-bit RGBA in, 8-bit RGBA out.
///
/// `moxcms` only understands R,G,B channel order, so callers hand it RGBA data
/// even though GPUI frames are BGRA (see [`ColorPipeline::apply`]).
///
/// This is the out-of-place executor rather than `create_in_place_transform`:
/// the in-place one only accepts matrix-shaper profiles, so a LUT-based
/// scanner/camera profile would fail to build and that file would lose its
/// conversion. The block-sized buffers keep the extra copy in L2.
type StepExecutor = Arc<moxcms::Transform8BitExecutor>;

/// Bytes per block handed to one transform call.
///
/// Blocks stay in L2 so the fused load / transform / store working set never
/// leaves the cache; a whole 40 MP buffer at once would triple peak memory.
const BLOCK_BYTES: usize = 64 * 1024;

/// A validated chain of ICC transforms ready to run over frames.
///
/// Building a step allocates the tone-curve tables, so the chain is built once
/// per decode / per worker instead of once per frame.
pub(super) struct ColorPipeline {
    steps: Vec<StepExecutor>,
}

impl ColorPipeline {
    pub(super) fn new(steps: &[PipelineStep]) -> Result<Self, ImageError> {
        let steps = steps
            .iter()
            .map(|(source, target)| build_executor(source, target))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { steps })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// A chain that converts nothing; used when a chain cannot be built.
    fn empty() -> Self {
        Self { steps: Vec::new() }
    }

    /// Build a chain, degrading to "no conversion" when a step cannot be built.
    ///
    /// Animation paths use this so an unusable profile shows untagged colours
    /// instead of failing the whole animation, mirroring how the previous CMS
    /// path swallowed transform errors.
    pub(super) fn new_lenient(steps: &[PipelineStep]) -> Self {
        match Self::new(steps) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                crate::log_warn!("could not build the ICC transform chain: {error}");
                Self::empty()
            }
        }
    }

    /// Convert one BGRA buffer into its target space.
    ///
    /// The red/blue swap is what bridges GPUI's byte order and `moxcms`' RGBA
    /// layout. It is fused into the block loop instead of running as two
    /// extra passes over the whole frame: each block is swapped into scratch
    /// as it is loaded, the chain alternates between two block-sized buffers,
    /// and the result is swapped back as it is written to the frame.
    pub(super) fn apply(&self, buffer: &mut [u8]) {
        if self.is_empty() || buffer.is_empty() {
            return;
        }
        let result = run_chain_in_parallel(&self.steps, buffer, run_chain_blocks_swapped);
        if let Err(error) = result {
            // The transforms were validated when the chain was built, so this
            // only fires for a buffer whose length is not whole pixels.
            crate::log_warn!("ICC transform failed mid-frame: {error}");
        }
    }
}

/// Run one transform chain over a buffer that is already in RGBA order.
fn run_chain(steps: &[StepExecutor], buffer: &mut [u8]) -> Result<(), CmsError> {
    run_chain_in_parallel(steps, buffer, run_chain_blocks)
}

/// Run one transform chain over a buffer, splitting large frames across up to
/// eight workers. `blocks` processes one contiguous chunk.
fn run_chain_in_parallel(
    steps: &[StepExecutor],
    buffer: &mut [u8],
    blocks: fn(&[StepExecutor], &mut [u8]) -> Result<(), CmsError>,
) -> Result<(), CmsError> {
    if steps.is_empty() || buffer.is_empty() {
        return Ok(());
    }
    const PARALLEL_THRESHOLD: usize = 2 * 1024 * 1024;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(8);
    if threads <= 1 || buffer.len() < PARALLEL_THRESHOLD {
        return blocks(steps, buffer);
    }
    // Chunks must contain whole pixels: every supported layout is 4 bytes per
    // pixel here (RGBA8).
    let chunk_len = (buffer.len() / threads) & !3;
    if chunk_len == 0 {
        return Ok(());
    }
    // `Transform8BitExecutor` is `Send + Sync`, so the same executors are
    // shared by every worker instead of being rebuilt per thread.
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in buffer.chunks_mut(chunk_len) {
            handles.push(scope.spawn(move || blocks(steps, chunk)));
        }
        let mut failure: Option<CmsError> = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(error)) => failure = failure.or(Some(error)),
                // A panicked worker leaves its chunk as it was; the caller logs
                // the failure instead of taking the file down with it.
                Err(_) => {}
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    })
}

/// Apply every step to one block-sized slice, reusing a scratch buffer.
fn run_chain_blocks(steps: &[StepExecutor], buffer: &mut [u8]) -> Result<(), CmsError> {
    let mut scratch = vec![0u8; BLOCK_BYTES.min(buffer.len()).max(4)];
    for block in buffer.chunks_mut(BLOCK_BYTES) {
        if scratch.len() < block.len() {
            scratch.resize(block.len(), 0);
        }
        for step in steps {
            step.transform(block, &mut scratch[..block.len()])?;
            block.copy_from_slice(&scratch[..block.len()]);
        }
    }
    Ok(())
}

/// Apply the chain to one BGRA chunk, swapping R/B on load and on write-back.
///
/// One frame-sized buffer is never swapped as a whole: each block is loaded
/// into the first scratch buffer in RGBA order, the steps alternate between
/// the two block-sized buffers, and the result is written back to the frame
/// in BGRA order. Every block stays in L2 and the two full-frame swap passes
/// disappear.
fn run_chain_blocks_swapped(steps: &[StepExecutor], buffer: &mut [u8]) -> Result<(), CmsError> {
    if steps.is_empty() {
        return Ok(());
    }
    let initial = BLOCK_BYTES.min(buffer.len()).max(4);
    let mut first = vec![0u8; initial];
    let mut second = vec![0u8; initial];
    for block in buffer.chunks_mut(BLOCK_BYTES) {
        let len = block.len();
        if first.len() < len {
            first.resize(len, 0);
            second.resize(len, 0);
        }
        let first = &mut first[..len];
        let second = &mut second[..len];
        // Load the block in `moxcms`' RGBA order.
        for (dst, src) in first
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(block.as_chunks::<4>().0)
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        // Steps alternate buffers so no step needs a copy-back.
        let mut in_first = true;
        for step in steps {
            if in_first {
                step.transform(first, second)?;
            } else {
                step.transform(second, first)?;
            }
            in_first = !in_first;
        }
        let result: &[u8] = if in_first { first } else { second };
        // Store the result back in GPUI's BGRA order.
        for (dst, src) in block
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(result.as_chunks::<4>().0)
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
    }
    Ok(())
}

/// Build one 8-bit RGBA transform step, reporting why a profile failed.
fn build_executor(source: &IccProfile, target: &IccProfile) -> Result<StepExecutor, ImageError> {
    source
        .create_transform_8bit(Layout::Rgba, target, Layout::Rgba, transform_options())
        .map_err(|error| {
            ImageError::from(format!("could not create the ICC transform: {error}"))
                .or_kind(ImageErrorKind::Color)
        })
}

/// Perceptual intent, matching qView's `QColorSpace` default and the intent the
/// previous CMS was asked for.
fn transform_options() -> TransformOptions {
    TransformOptions {
        rendering_intent: moxcms::RenderingIntent::Perceptual,
        ..Default::default()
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

/// ICC bytes for the space decoded pixels are stored in.
///
/// Exports embed this so other viewers do not reinterpret Display P3 pixels as
/// sRGB. sRGB exports are tagged too: Windows and Linux used to leave them
/// untagged and rely on the "untagged means sRGB" convention, which colour-
/// managed workflows handle less predictably than an explicit profile.
pub fn working_space_icc() -> Option<Vec<u8>> {
    let profile = working_profile();
    if profile.name == "sRGB" {
        return srgb_icc();
    }
    builtin_target_icc(&profile)
}

/// ICC bytes describing sRGB, generated once from moxcms' built-in profile.
///
/// `encode()` writes an ICC v4 matrix/TRC profile; every current colour-managed
/// application reads it, and software that ignores ICC treats the file exactly
/// as it treated the untagged export before. Untagged write-backs reuse it too,
/// so their encoded values are explicitly tagged sRGB rather than the working
/// space (which is Display P3 on macOS).
pub(super) fn srgb_icc() -> Option<Vec<u8>> {
    static SRGB: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    SRGB.get_or_init(|| IccProfile::new_srgb().encode().ok())
        .clone()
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

/// Parse ICC bytes into a shared profile.
pub(super) fn profile_from_icc(icc: &[u8]) -> Option<PipelineProfile> {
    IccProfile::new_from_slice(icc).ok().map(Arc::new)
}

/// Whether the ICC bytes describe plain sRGB, making any conversion a no-op.
///
/// Callers use this to skip work: a save-in-place that would convert sRGB into
/// sRGB can simply keep the pixels it already has. `moxcms` has no `is_sRGB()`
/// flag, and comparing tags would reject real sRGB profiles whose curves are
/// sampled rather than parametric, so this asks the transform itself: if
/// converting a probe ramp changes no byte by more than one step, the profile
/// is sRGB for every practical purpose.
pub fn is_srgb_profile(icc: &[u8]) -> bool {
    profile_from_icc(icc).is_some_and(|profile| profile_is_srgb(&profile))
}

/// Whether a parsed profile is sRGB, checked by an identity-conversion probe.
fn profile_is_srgb(profile: &PipelineProfile) -> bool {
    if profile.color_space != DataColorSpace::Rgb {
        return false;
    }
    let srgb = srgb_profile();
    if Arc::ptr_eq(profile, &srgb) {
        return true;
    }
    let Ok(step) = build_executor(profile, &srgb) else {
        return false;
    };
    let probe = srgb_probe();
    let mut converted = probe.clone();
    if run_chain(std::slice::from_ref(&step), &mut converted).is_err() {
        return false;
    }
    probe
        .iter()
        .zip(converted.iter())
        .all(|(expected, actual)| expected.abs_diff(*actual) <= 1)
}

/// Representative colors for [`profile_is_srgb`]: a neutral ramp plus the
/// primaries and secondaries, in RGBA order.
fn srgb_probe() -> Vec<u8> {
    static PROBE: OnceLock<Vec<u8>> = OnceLock::new();
    PROBE
        .get_or_init(|| {
            let mut probe: Vec<u8> = Vec::with_capacity(64);
            for step in 0..=15u8 {
                let value = step * 17;
                probe.extend_from_slice(&[value, value, value, 255]);
            }
            for value in [
                [255u8, 0, 0],
                [0, 255, 0],
                [0, 0, 255],
                [255, 255, 0],
                [0, 255, 255],
                [255, 0, 255],
                [128, 64, 32],
                [32, 64, 128],
            ] {
                probe.extend_from_slice(&[value[0], value[1], value[2], 255]);
            }
            probe
        })
        .clone()
}

/// Whether the profile describes RGB data, the only model this app writes.
///
/// The ICC header's data colour space signature sits at offset 16. Grayscale
/// and CMYK sources are decoded into RGB, so re-embedding their profile would
/// mislabel the bytes — save-in-place must not do that. The display pipeline
/// uses the same check as a guard: `moxcms` would need Gray/CMYK input for
/// those profiles, and an RGBA buffer fed to them fails to build.
pub fn is_rgb_profile(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"RGB ")
}

/// Whether the profile describes grayscale data.
///
/// `moxcms` cannot turn a Gray buffer into the RGBA buffer the window expects,
/// so gray profiles take a separate path: their `kTRC` is applied directly as a
/// 256-entry LUT (see [`gray_lut_for`]). Accepting them here keeps a Gray Gamma
/// 2.2 file from being displayed with the sRGB curve, which lifts the midtones.
pub fn is_gray_profile(icc: &[u8]) -> bool {
    icc.get(16..20) == Some(b"GRAY")
}

/// Whether an embedded profile is present but cannot be used, so the pixels
/// are displayed untagged. Disabled mode ignores profiles intentionally, and
/// non-RGB profiles do not describe the decoded RGBA bytes.
pub(super) fn profile_was_unusable(icc: &[u8], mode: ColorSpaceMode) -> bool {
    if mode == ColorSpaceMode::Disabled {
        return false;
    }
    if is_gray_profile(icc) {
        return gray_lut_for(Some(icc), mode).is_none();
    }
    is_rgb_profile(icc) && profile_from_icc(icc).is_none()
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
/// gray value. Linearising that value through the profile's `kTRC` and then
/// re-encoding it with the sRGB curve puts it in the window's working space
/// (Display P3 shares the sRGB transfer function). `None` means "nothing to
/// apply": the mode ignores profiles, the profile is not grayscale, or its tone
/// curve is missing or unrecognised — in which case the file keeps its old
/// untagged behaviour instead of being converted with a guessed curve.
pub(super) fn gray_lut_for(icc: Option<&[u8]>, mode: ColorSpaceMode) -> Option<[u8; 256]> {
    if mode == ColorSpaceMode::Disabled {
        return None;
    }
    let icc = icc.filter(|icc| is_gray_profile(icc))?;
    // moxcms understands every `kTRC` form (sampled `curv`, `para` types 0-4),
    // so the parser that used to live here is now just a profile read.
    let profile = profile_from_icc(icc)?;
    if profile.color_space != DataColorSpace::Gray {
        return None;
    }
    let curve = profile.gray_trc.as_ref()?;
    let linearize = curve.make_linear_evaluator().ok()?;
    let mut lut = [0u8; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        let linear = linearize.evaluate_value(value as f32 / 255.0) as f64;
        *slot = srgb_encode(linear);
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
/// bit-identical; every other platform uses `moxcms`' built-in sRGB profile,
/// which is what makes embedded ICC profiles take effect on Windows and Linux.
pub(super) fn srgb_profile() -> PipelineProfile {
    static SRGB: OnceLock<PipelineProfile> = OnceLock::new();
    SRGB.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if let Some(icc) = builtin_target_icc(&ColorProfile::srgb())
            && let Some(profile) = profile_from_icc(&icc)
        {
            return profile;
        }
        Arc::new(IccProfile::new_srgb())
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
        // The window layer is tagged Display P3 regardless of what the CMS can
        // parse, so a Core Graphics profile the parser rejects must fall back to
        // the built-in one: returning `None` here would leave every pixel
        // unconverted on a P3 layer, i.e. oversaturated across the whole app.
        static P3: OnceLock<PipelineProfile> = OnceLock::new();
        Some(
            P3.get_or_init(|| {
                builtin_target_icc(&ColorProfile::display_p3())
                    .and_then(|icc| profile_from_icc(&icc))
                    .unwrap_or_else(|| Arc::new(IccProfile::new_display_p3()))
            })
            .clone(),
        )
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
        // Same reason as `working_pipeline_profile`: the only other target this
        // app offers is Display P3, so an unparseable system profile degrades to
        // the built-in P3 profile instead of silently skipping the conversion.
        Some(
            builtin_target_icc(target)
                .and_then(|icc| profile_from_icc(&icc))
                .unwrap_or_else(|| Arc::new(IccProfile::new_display_p3())),
        )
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
    // Only RGB profiles may drive an RGBA transform. `moxcms` needs Gray or
    // CMYK input for the other colour models: handing it RGBA makes a Gray
    // profile fail to build (the layout does not match), so those files are
    // displayed as if they were untagged — which is exactly how they behaved
    // before the pipeline ran on every platform.
    let rgb_icc = icc.filter(|icc| is_rgb_profile(icc));
    let (source, source_is_srgb) = match rgb_icc {
        Some(icc) => match profile_from_icc(icc) {
            Some(profile) => {
                let is_srgb = profile_is_srgb(&profile);
                (profile, is_srgb)
            }
            None => {
                // A corrupt or unsupported profile must not make the image
                // unopenable; qView still displays the file. Degrade to
                // "untagged" and keep the original bytes untouched on disk.
                crate::log_warn!("ignoring an ICC profile that moxcms cannot parse");
                if target_is_srgb {
                    return Ok(Vec::new());
                }
                (srgb.clone(), true)
            }
        },
        None => {
            // Untagged images are treated as sRGB, like qView: an untagged file
            // is sRGB by definition and must never pay for an identity
            // transform, so the sRGB target short-circuits here.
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
/// filtered through this so a profile `moxcms` does not understand degrades to
/// "untagged" instead of making the image unopenable. Profiles extracted by
/// `embedded_icc` keep the strict path: a corrupt PNG/JPEG profile is handled
/// by [`resolve_color_pipeline`], which also degrades to "untagged". Grayscale
/// profiles stay as long as their tone curve can be read — they never reach
/// `moxcms`' RGBA transform, but their tone curves are read through the parser.
pub(super) fn readable_icc(icc: Option<Vec<u8>>) -> Option<Vec<u8>> {
    icc.filter(|icc| {
        if is_gray_profile(icc) {
            return gray_lut_for(Some(icc), ColorSpaceMode::AutoDetect).is_some();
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
                let is_srgb = profile_is_srgb(&profile);
                (profile, is_srgb)
            }
            None => {
                crate::log_warn!("ignoring an ICC profile that moxcms cannot parse");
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
    let pipeline = ColorPipeline::new(&[(source, target_profile)])?;
    for frame in frames.iter_mut() {
        pipeline.apply(frame.buffer_mut().as_mut());
    }
    Ok(())
}

/// Run the decode-time pipeline on decoded frames that have not been wrapped in
/// a `RenderImage` yet.
///
/// A chain that cannot be built degrades to "untagged" with one warning: a
/// profile this CMS cannot turn into a transform must not make the image
/// unopenable, which is the same rule the parser already follows for corrupt
/// profiles. Returns `true` when that degradation happened, so the caller can
/// flag the profile in File Info instead of leaving the log as the only trace.
pub(super) fn apply_color_pipeline_decoded(
    frames: &mut [DecodedFrame],
    steps: &[PipelineStep],
) -> bool {
    // Build once, so every frame reuses the same tone-curve tables.
    let pipeline = ColorPipeline::new_lenient(steps);
    let degraded = !steps.is_empty() && pipeline.is_empty();
    for frame in frames.iter_mut() {
        pipeline.apply(frame.bgra_mut());
    }
    degraded
}

/// Build the lazy worker's per-frame processor.
///
/// The chain is built per worker rather than per frame: `moxcms` bakes the
/// tone-curve tables at build time, and the executor is `Send + Sync`, so the
/// same chain serves every frame that worker produces.
pub(super) fn make_frame_processor(steps: Vec<PipelineStep>) -> FrameProcessorFactory {
    Arc::new(move || {
        let pipeline = Arc::new(ColorPipeline::new_lenient(&steps));
        Box::new(move |mut frame: Frame| {
            pipeline.apply(frame.buffer_mut().as_mut());
            frame
        })
    })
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

/// sRGB → working-space transform for UI colors and icons, cached per thread.
struct UiTransforms {
    rgba: Option<StepExecutor>,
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
    let none = UiTransforms { rgba: None };
    let source = srgb_profile();
    let Some(target) = working_pipeline_profile() else {
        return none;
    };
    if Arc::ptr_eq(&source, &target) {
        return none;
    }
    UiTransforms {
        rgba: build_executor(&source, &target).ok(),
    }
}

/// Convert opaque `0xRRGGBB` UI colors from sRGB into the window working space.
///
/// Only opaque colors are converted: transparency is a compositing property,
/// so callers that need a translucent tint must convert the RGB color first
/// and apply the alpha afterwards.
pub fn convert_ui_colors(colors: &mut [u32]) {
    with_ui_transforms(|transforms| {
        let Some(transform) = &transforms.rgba else {
            return;
        };
        // `moxcms` reads RGBA, so the batch is built in that order directly and
        // no channel swap is needed on this path.
        let mut bytes = Vec::with_capacity(colors.len() * 4);
        for color in colors.iter() {
            bytes.extend_from_slice(&[
                ((color >> 16) & 0xFF) as u8,
                ((color >> 8) & 0xFF) as u8,
                (color & 0xFF) as u8,
                0xFF,
            ]);
        }
        let mut converted = vec![0u8; bytes.len()];
        if transform.transform(&bytes, &mut converted).is_err() {
            return;
        }
        for (index, color) in colors.iter_mut().enumerate() {
            let offset = index * 4;
            *color = ((converted[offset] as u32) << 16)
                | ((converted[offset + 1] as u32) << 8)
                | converted[offset + 2] as u32;
        }
    });
}

/// Convert one opaque `0xRRGGBB` UI color from sRGB into the working space.
///
/// Single colors are common on the render path (background, tints), so this
/// keeps both four-byte buffers on the stack instead of allocating.
pub fn convert_ui_color(color: u32) -> u32 {
    let bytes = [
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
        0xFF,
    ];
    let mut converted = bytes;
    with_ui_transforms(|transforms| {
        if let Some(transform) = &transforms.rgba {
            let _ = transform.transform(&bytes, &mut converted);
        }
    });
    ((converted[0] as u32) << 16) | ((converted[1] as u32) << 8) | converted[2] as u32
}

/// Convert RGBA UI pixels (system file/app icons) into the working space.
pub fn convert_ui_rgba(rgba: &mut [u8]) {
    with_ui_transforms(|transforms| {
        if let Some(transform) = &transforms.rgba {
            let _ = run_chain(std::slice::from_ref(transform), rgba);
        }
    });
}

/// Convert one RGB triple from the working colour space to sRGB.
///
/// The loupe readout calls this so the hex and channel values it shows are
/// sRGB everywhere: decoded frames store pixels in the window's working space
/// (Display P3 on macOS), which would read as oversaturated if shown as sRGB
/// directly. Out-of-sRGB colours clip into the sRGB gamut; on platforms whose
/// working space is already sRGB this is the identity.
pub fn working_to_srgb(rgb: [u8; 3]) -> [u8; 3] {
    /// Lazily built transform; `None` means the working space is sRGB.
    struct Cached {
        transform: Option<StepExecutor>,
    }
    thread_local! {
        static TRANSFORM: RefCell<Option<Cached>> = const { RefCell::new(None) };
    }
    TRANSFORM.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let transform = working_pipeline_profile().and_then(|working| {
                let srgb = srgb_profile();
                if Arc::ptr_eq(&working, &srgb) {
                    return None;
                }
                build_executor(working.as_ref(), srgb.as_ref()).ok()
            });
            *slot = Some(Cached { transform });
        }
        let Some(transform) = slot.as_ref().and_then(|cached| cached.transform.as_ref()) else {
            return rgb;
        };
        let input = [rgb[0], rgb[1], rgb[2], 0xFF];
        let mut output = input;
        if transform.transform(&input, &mut output).is_err() {
            return rgb;
        }
        [output[0], output[1], output[2]]
    })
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

    /// The fused block loop must match converting each pixel through the raw
    /// executors, including a short trailing block and multi-step chains that
    /// alternate the two scratch buffers.
    #[test]
    fn fused_block_pipeline_matches_per_pixel_conversion() {
        let srgb = srgb_profile();
        let p3 = profile_from_icc(
            &moxcms::ColorProfile::new_display_p3()
                .encode()
                .expect("Display P3 must encode"),
        )
        .expect("Display P3 must parse");
        let one_step = ColorPipeline::new(&[(srgb.clone(), p3.clone())]).expect("one-step chain");
        let two_step =
            ColorPipeline::new(&[(srgb.clone(), p3.clone()), (p3, srgb)]).expect("two-step chain");

        // Samples are BGRA, the byte order frames use.
        let samples: [[u8; 4]; 3] = [[10, 20, 30, 255], [250, 100, 0, 128], [64, 128, 192, 255]];
        let reference = |chain: &ColorPipeline| -> Vec<[u8; 4]> {
            samples
                .iter()
                .map(|bgra| {
                    let mut src = [bgra[2], bgra[1], bgra[0], bgra[3]];
                    let mut dst = [0u8; 4];
                    for step in &chain.steps {
                        step.transform(&src, &mut dst)
                            .expect("a step converts one pixel");
                        src = dst;
                    }
                    [src[2], src[1], src[0], src[3]]
                })
                .collect()
        };

        let pixels = (BLOCK_BYTES / 4) * 2 + 3;
        let mut frame = vec![0u8; pixels * 4];
        for (index, pixel) in frame.chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(&samples[index % samples.len()]);
        }

        for (chain, must_change) in [(&one_step, true), (&two_step, false)] {
            let expected = reference(chain);
            let mut converted = frame.clone();
            chain.apply(&mut converted);
            for (index, pixel) in converted.chunks_exact(4).enumerate() {
                assert_eq!(
                    pixel,
                    expected[index % expected.len()],
                    "pixel {index} must match the per-pixel conversion"
                );
            }
            if must_change {
                assert_ne!(
                    converted, frame,
                    "the chain must change at least one sample"
                );
            }
        }
    }

    #[test]
    #[ignore = "manual perf probe"]
    fn bench_fused_apply_vs_whole_frame_swaps() {
        use std::time::Instant;
        let icc = moxcms::ColorProfile::new_pro_photo_rgb()
            .encode()
            .expect("ProPhoto must encode");
        let source = profile_from_icc(&icc).expect("ProPhoto must parse");
        let steps = vec![(source, srgb_profile())];
        let pipeline = ColorPipeline::new(&steps).expect("pipeline");

        let (width, height) = (8_000u32, 5_000u32);
        let mut base = vec![0u8; width as usize * height as usize * 4];
        for (index, pixel) in base.chunks_exact_mut(4).enumerate() {
            let value = (index.wrapping_mul(2_654_435_761) >> 24) as u8;
            pixel[0] = value;
            pixel[1] = value.rotate_left(3);
            pixel[2] = value.rotate_left(5);
            pixel[3] = 255;
        }

        // 1.0.63 path: swap the whole frame to RGBA, run the chain, swap back.
        fn swap_red_blue(buffer: &mut [u8]) {
            for pixel in buffer.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        fn old_apply(pipeline: &ColorPipeline, buffer: &mut [u8]) {
            swap_red_blue(buffer);
            run_chain(&pipeline.steps, buffer).expect("chain");
            swap_red_blue(buffer);
        }

        let mut old_out = base.clone();
        old_apply(&pipeline, &mut old_out);
        let mut new_out = base.clone();
        pipeline.apply(&mut new_out);
        assert_eq!(
            old_out, new_out,
            "the fused path must produce the same bytes as the old two-swap path"
        );

        let mut old_times = Vec::new();
        let mut new_times = Vec::new();
        for _ in 0..9 {
            let mut buffer = base.clone();
            let started = Instant::now();
            old_apply(&pipeline, &mut buffer);
            old_times.push(started.elapsed());
            std::hint::black_box(&buffer);

            let mut buffer = base.clone();
            let started = Instant::now();
            pipeline.apply(&mut buffer);
            new_times.push(started.elapsed());
            std::hint::black_box(&buffer);
        }
        old_times.sort();
        new_times.sort();
        let old = old_times[4];
        let new = new_times[4];
        println!("color 40MP (ProPhoto -> sRGB, 8 workers):");
        println!("  old (2 whole-frame R/B swaps + RGBA chain): {:?}", old);
        println!("  fused (R/B inside 64 KiB blocks):            {:?}", new);
        println!(
            "  saved {:?} ({:.1}% of old)",
            old.saturating_sub(new),
            (old.as_secs_f64() - new.as_secs_f64()) / old.as_secs_f64() * 100.0
        );
    }

    #[test]
    fn readout_conversion_keeps_neutral_grey_neutral() {
        let converted = working_to_srgb([128, 128, 128]);
        assert!(
            (i16::from(converted[0]) - 128).abs() <= 1
                && converted[0] == converted[1]
                && converted[1] == converted[2],
            "{converted:?}"
        );
    }

    #[test]
    fn display_p3_pixels_convert_and_clip_into_srgb() {
        let p3 = profile_from_icc(
            &moxcms::ColorProfile::new_display_p3()
                .encode()
                .expect("Display P3 must encode"),
        )
        .expect("Display P3 must parse");
        let transform =
            build_executor(p3.as_ref(), srgb_profile().as_ref()).expect("P3 to sRGB transform");
        let convert = |rgb: [u8; 3]| {
            let input = [rgb[0], rgb[1], rgb[2], 255];
            let mut output = input;
            transform.transform(&input, &mut output).expect("converts");
            [output[0], output[1], output[2]]
        };
        // Neutral grey is shared by both D65 spaces.
        let grey = convert([128, 128, 128]);
        assert!((i16::from(grey[0]) - 128).abs() <= 1, "{grey:?}");
        assert_eq!(grey[0], grey[1]);
        assert_eq!(grey[1], grey[2]);
        // Pure P3 green lies outside sRGB: the negative red/blue components
        // clip at zero instead of wrapping, and green stays saturated.
        let green = convert([0, 255, 0]);
        assert_eq!(green[0], 0);
        assert_eq!(green[2], 0);
        assert!(green[1] >= 250, "{green:?}");
    }
}
