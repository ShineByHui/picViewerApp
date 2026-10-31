use super::*;

/// How decoded colors should be interpreted, mirroring qView's
/// `colorspaceconversion` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
pub(super) fn embedded_icc(bytes: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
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
) -> Result<(), ImageError> {
    let Some((source, target_icc)) = resolve_icc_pair(icc, target) else {
        return Ok(());
    };
    apply_icc_frames(frames, &source, &target_icc)
        .map_err(|error| error.or_kind(ImageErrorKind::Color))
}

/// Same as [`apply_color_conversion`], for decoded frames that have not been
/// wrapped in a `RenderImage` yet.
pub fn apply_color_conversion_decoded(
    frames: &mut [DecodedFrame],
    icc: Option<&[u8]>,
    target: &ColorProfile,
) -> Result<(), ImageError> {
    let Some((source, target_icc)) = resolve_icc_pair(icc, target) else {
        return Ok(());
    };
    let transform = icc_transform_or_error(&source, &target_icc)
        .map_err(|error| error.or_kind(ImageErrorKind::Color))?;
    for frame in frames {
        transform.apply(frame.bgra_mut());
    }
    Ok(())
}

/// Resolve the source/target ICC pair once, so per-frame conversion (streamed
/// animations) does not re-resolve the display profile for every frame.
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

pub(super) fn icc_transform(source: &[u8], target: &[u8]) -> Option<qcms::Transform> {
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
pub(super) fn make_frame_processor(icc: Option<(Vec<u8>, Vec<u8>)>) -> FrameProcessorFactory {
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
    let source = qcms::Profile::new_from_slice(source, false)
        .ok_or_else(|| "could not parse source ICC profile".to_string())?;
    let target = qcms::Profile::new_from_slice(target, false)
        .ok_or_else(|| "could not parse target ICC profile".to_string())?;
    qcms::Transform::new(
        &source,
        &target,
        qcms::DataType::BGRA8,
        qcms::Intent::Perceptual,
    )
    .ok_or_else(|| "could not create the ICC transform".to_string())
    .map_err(ImageError::from)
}
