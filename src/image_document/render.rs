use super::*;

/// Wrap raw RGBA pixels (e.g. an application icon) in a `RenderImage`.
pub fn render_image_from_rgba(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    if rgba.len()
        != (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
    {
        return None;
    }
    swap_rgba_to_bgra_bytes(&mut rgba);
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}
pub(crate) fn swap_rgba_to_bgra_bytes(buffer: &mut [u8]) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}
pub(crate) fn render_frames(frames: Vec<Frame>) -> FrameStore {
    FrameStore::All(
        frames
            .into_iter()
            .map(|frame| Arc::new(RenderImage::new(vec![frame])))
            .collect(),
    )
}
pub(crate) fn first_frame_dimensions(frames: &[Frame]) -> Result<(u32, u32), ImageError> {
    let frame = frames
        .first()
        .ok_or_else(|| "image contained no frames".to_string())?;
    let (width, height) = frame.buffer().dimensions();
    Ok((width, height))
}
pub(crate) fn swap_rgba_to_bgra(buffer: &mut image::RgbaImage) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}
