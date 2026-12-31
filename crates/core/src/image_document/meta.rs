use super::photo::PhotoMeta;
use super::*;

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
    /// EXIF/ICC values shown by the File Info dialog.
    pub photo: PhotoMeta,
    /// Raw EXIF payload from the file header, kept so exports can write it
    /// back. Only formats whose decoder exposes EXIF (JPEG/PNG/WebP)
    /// populate it; HEIC/AVIF/JXL/TIFF/SVG leave it `None`.
    pub exif: Option<Vec<u8>>,
    /// True when the file carried an RGB profile but no transform could be
    /// built for it, so the pixels are shown untagged. File Info flags the
    /// profile instead of hiding the failure in the log alone.
    pub color_profile_unapplied: bool,
}
impl ImageMeta {
    /// Read image dimensions without decoding all pixels.
    pub fn read(path: &Path) -> Result<Self, ImageError> {
        Self::read_inner(path, None).map_err(|error| error.or_kind(ImageErrorKind::Metadata))
    }

    /// Like [`ImageMeta::read`], but reuses bytes the caller already read for
    /// decoding, so special formats are not loaded from disk twice.
    pub fn read_with_bytes(path: &Path, bytes: &[u8]) -> Result<Self, ImageError> {
        Self::read_inner(path, Some(bytes)).map_err(|error| error.or_kind(ImageErrorKind::Metadata))
    }

    fn read_inner(path: &Path, known_bytes: Option<&[u8]>) -> Result<Self, ImageError> {
        let metadata =
            fs::metadata(path).map_err(|err| format!("could not read metadata: {err}"))?;
        Self::read_with_metadata(path, known_bytes, metadata.len(), metadata.modified().ok())
    }

    /// Metadata for bytes already in memory; no filesystem access.
    pub(crate) fn read_bytes(path: &Path, bytes: &[u8]) -> Result<Self, ImageError> {
        Self::read_with_metadata(path, Some(bytes), bytes.len() as u64, None)
            .map_err(|error| error.or_kind(ImageErrorKind::Metadata))
    }

    fn read_with_metadata(
        path: &Path,
        known_bytes: Option<&[u8]>,
        file_size: u64,
        modified: Option<SystemTime>,
    ) -> Result<Self, ImageError> {
        register_decoder_hooks();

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
                photo: PhotoMeta::default(),
                exif: None,
                color_profile_unapplied: false,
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
                photo: PhotoMeta::default(),
                exif: None,
                color_profile_unapplied: false,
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
                photo: PhotoMeta::default(),
                exif: None,
                color_profile_unapplied: false,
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
                photo: PhotoMeta::default(),
                exif: None,
                color_profile_unapplied: false,
            });
        }

        let header = match known_bytes {
            Some(bytes) => format_and_dimensions(ImageReader::new(Cursor::new(bytes)))?,
            None => format_and_dimensions(
                ImageReader::open(path).map_err(|err| format!("could not open image: {err}"))?,
            )?,
        };
        let (width, height) = oriented_dimensions(header.width, header.height, header.orientation);
        let untagged = header.icc.is_none();
        let mut photo = PhotoMeta::from_chunks(header.exif.as_deref(), header.icc.as_deref());
        if photo.color_space.is_none() {
            photo.color_space = header.color_space.map(str::to_string);
        }
        // Untagged RGB images are treated as sRGB by the color pipeline, which
        // is also what Picview's inspector reports for them. An embedded profile
        // that could not be read must not be misreported as sRGB.
        if untagged && photo.color_profile.is_none() && photo.color_space.as_deref() == Some("RGB")
        {
            photo.color_profile = Some("sRGB IEC61966-2.1".to_string());
        }

        Ok(Self {
            format: header.format,
            width,
            height,
            frames: 1,
            file_size,
            modified,
            is_svg: false,
            mime_override: special_mime(path),
            photo,
            exif: header.exif,
            color_profile_unapplied: false,
        })
    }
}
/// Embedded ICC profile bytes from the file header, without decoding pixels.
///
/// Save-in-place uses this to write the file's own colour space back after an
/// edit, instead of tagging the result with the window working space.
pub fn embedded_profile(path: &Path) -> Option<Vec<u8>> {
    let reader = ImageReader::open(path).ok()?;
    format_and_dimensions(reader).ok()?.icc
}

/// Return the file contents, reusing `known` when the caller already has them.
pub(crate) fn image_bytes<'a>(
    path: &Path,
    known: Option<&'a [u8]>,
) -> Result<Cow<'a, [u8]>, ImageError> {
    match known {
        Some(bytes) => Ok(Cow::Borrowed(bytes)),
        None => fs::read(path)
            .map(Cow::Owned)
            .map_err(|err| ImageError::from(format!("could not read file: {err}"))),
    }
}
/// The header values a decoder exposes before any pixels are read.
pub(crate) struct HeaderInfo {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
    pub exif: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
    /// Color model implied by the encoded channels, used when no ICC profile
    /// names one.
    pub color_space: Option<&'static str>,
}
/// Read the format, dimensions, orientation and metadata chunks from a reader
/// that may be either a file or an in-memory buffer.
pub(crate) fn format_and_dimensions<R: BufRead + Seek>(
    reader: ImageReader<R>,
) -> Result<HeaderInfo, ImageError> {
    let reader = reader
        .with_guessed_format()
        .map_err(|err| format!("could not detect image format: {err}"))?;
    let format = reader.format().ok_or_else(|| {
        ImageError::new(
            ImageErrorKind::Unsupported,
            "unsupported or unknown image format",
        )
    })?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("could not create decoder: {err}"))?;
    let color_space = color_space_name(decoder.color_type());
    // Ask for EXIF first: the JPEG decoder caches the orientation it parses.
    let exif = decoder.exif_metadata().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let icc = decoder.icc_profile().ok().flatten();
    let (width, height) = decoder.dimensions();
    Ok(HeaderInfo {
        format,
        width,
        height,
        orientation,
        exif,
        icc,
        color_space,
    })
}
fn color_space_name(color: image::ColorType) -> Option<&'static str> {
    use image::ColorType::*;
    match color {
        L8 | La8 | L16 | La16 => Some("Gray"),
        Rgb8 | Rgba8 | Rgb16 | Rgba16 | Rgb32F | Rgba32F => Some("RGB"),
        _ => None,
    }
}
pub(crate) fn oriented_dimensions(width: u32, height: u32, orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    }
}
