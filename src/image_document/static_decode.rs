use super::*;

pub(crate) fn register_decoder_hooks() {
    use std::sync::OnceLock;
    static HOOKS: OnceLock<()> = OnceLock::new();
    HOOKS.get_or_init(|| {
        jxl_oxide::integration::register_image_decoding_hook();
        hayro_jpeg2000::integration::register_decoding_hook();
    });
}
pub(crate) fn decode_hooked(bytes: &[u8]) -> Result<Vec<image::Frame>, ImageError> {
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
pub(crate) fn finish_single_frame(
    path: &Path,
    name: String,
    mut meta: ImageMeta,
    frames: Vec<image::Frame>,
    color_mode: ColorSpaceMode,
) -> Result<ImageDocument, ImageError> {
    let (width, height) = first_frame_dimensions(&frames)?;
    let decoded_bytes = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(4)
        .saturating_mul(frames.len() as u64);
    if decoded_bytes > MAX_DECODED_BYTES {
        return Err("image is too large to decode safely".to_string().into());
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
        frames: render_frames(frames),
        delays: vec![0; frame_count],
        color_mode,
    })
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
pub(crate) fn decode_static(bytes: &[u8], format: ImageFormat) -> Result<Vec<Frame>, ImageError> {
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
