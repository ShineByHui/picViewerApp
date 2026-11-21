use super::*;

pub(crate) fn decode_heic(
    bytes: &[u8],
) -> Result<(Vec<DecodedFrame>, Option<Vec<u8>>), ImageError> {
    let decoded =
        heic_decoder::decode(bytes).map_err(|error| format!("HEIC decode failed: {error}"))?;
    let icc = decoded.metadata.icc_profile.clone();
    let rgba = decoded
        .to_rgba8()
        .map_err(|error| format!("HEIC color conversion failed: {error}"))?;
    let width = u32::try_from(rgba.width).map_err(|_| "HEIC width overflow".to_string())?;
    let height = u32::try_from(rgba.height).map_err(|_| "HEIC height overflow".to_string())?;
    let frame = DecodedFrame::from_rgba(width, height, rgba.data)
        .ok_or_else(|| "HEIC produced an invalid RGBA buffer".to_string())?;
    Ok((vec![frame], icc))
}
pub(crate) fn decode_avif(
    bytes: &[u8],
) -> Result<(Vec<DecodedFrame>, Option<Vec<u8>>), ImageError> {
    let decoded = avif_rust::image_from_bytes(bytes)
        .map_err(|error| format!("AVIF decode failed: {error}"))?;
    // The RGBA helper drops colour signalling; read the container's ICC
    // property separately so Auto-detect can honour it. A metadata failure
    // must not fail the decode itself.
    let icc = avif_rust::container::parse_rich_info(bytes)
        .ok()
        .and_then(|info| info.color_information.icc_profile);
    let width = u32::try_from(decoded.width).map_err(|_| "AVIF width overflow".to_string())?;
    let height = u32::try_from(decoded.height).map_err(|_| "AVIF height overflow".to_string())?;
    let frame = DecodedFrame::from_rgba(width, height, decoded.rgba)
        .ok_or_else(|| "AVIF produced an invalid RGBA buffer".to_string())?;
    Ok((vec![frame], icc))
}
