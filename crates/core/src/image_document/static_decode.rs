use super::*;

pub(crate) fn register_decoder_hooks() {
    use std::sync::OnceLock;
    static HOOKS: OnceLock<()> = OnceLock::new();
    HOOKS.get_or_init(|| {
        jxl_oxide::integration::register_image_decoding_hook();
        hayro_jpeg2000::integration::register_decoding_hook();
    });
}
pub(crate) fn decode_hooked(
    bytes: &[u8],
) -> Result<(Vec<DecodedFrame>, Option<Vec<u8>>), ImageError> {
    use image::ImageDecoder as _;

    let reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("could not detect image format: {error}"))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("could not create decoder: {error}"))?;
    // Read the profile before `from_decoder` consumes the decoder. JXL always
    // reports its rendered profile; JP2 reports the container ICC when present.
    let icc = decoder.icc_profile().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("image decode failed: {error}"))?;
    image.apply_orientation(orientation);
    Ok((decoded_from_rgba(image.into_rgba8())?, icc))
}
fn decoded_from_rgba(image: image::RgbaImage) -> Result<Vec<DecodedFrame>, ImageError> {
    let (width, height) = image.dimensions();
    let frame = DecodedFrame::from_rgba(width, height, image.into_raw())
        .ok_or_else(|| "decoder produced an invalid RGBA buffer".to_string())?;
    Ok(vec![frame])
}
pub(crate) fn finish_single_frame(
    path: &Path,
    name: String,
    mut meta: ImageMeta,
    mut frames: Vec<DecodedFrame>,
    color_mode: ColorSpaceMode,
    allow_proxy: bool,
    thumbnail_pixels: Option<u64>,
) -> Result<ImageDocument, ImageError> {
    let Some(first) = frames.first() else {
        return Err("image contained no frames".to_string().into());
    };
    let (width, height) = first.dimensions();
    let decoded_bytes = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(4)
        .saturating_mul(frames.len() as u64);
    if decoded_bytes > super::proxy::max_decoded_bytes() {
        return Err("image is too large to decode safely".to_string().into());
    }
    let frame_count = frames.len();
    meta.width = width;
    meta.height = height;
    meta.frames = frame_count as u32;
    meta.mime_override = special_mime(path);
    let proxied = match thumbnail_pixels {
        // Thumbnails want a tiny frame; the caller's budget replaces the
        // large-still proxy budget so the resize target is the tile, not a
        // full-screen stand-in.
        Some(budget) => super::proxy::downscale_to_budget(&mut frames, width, height, budget),
        None => super::proxy::apply_proxy(&mut frames, width, height, allow_proxy),
    };
    let mut document = ImageDocument::from_parts(
        path.to_path_buf(),
        name,
        meta,
        render_decoded_frames(frames),
        vec![0; frame_count],
        color_mode,
    );
    document.is_proxy = proxied;
    Ok(document)
}
pub(crate) fn frame_delay_ms(frame: &Frame) -> u32 {
    // `numer_denom_ms` is already a fraction of milliseconds.
    let (numerator, denominator) = frame.delay().numer_denom_ms();
    if numerator == 0 || denominator == 0 {
        100
    } else {
        (numerator / denominator).max(10)
    }
}
pub(crate) fn decode_static(
    bytes: &[u8],
    format: ImageFormat,
) -> Result<Vec<DecodedFrame>, ImageError> {
    let reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| format!("could not create decoder: {err}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)
        .map_err(|err| format!("could not decode image: {err}"))?;
    image.apply_orientation(orientation);
    decoded_from_rgba(image.into_rgba8())
}
