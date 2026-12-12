use super::*;

pub(crate) fn webp_is_animated(bytes: &[u8]) -> bool {
    WebPDecoder::new(Cursor::new(bytes))
        .map(|decoder| decoder.has_animation())
        .unwrap_or(false)
}
/// Canvas/delays/count read without decoding pixels. For large GIF/WebP files
/// this replaces the eager scan, so opening one only decodes the first window.
pub(crate) struct AnimationMeta {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) delays: Vec<u32>,
    pub(crate) frame_count: usize,
}
pub(crate) fn animation_iterator<'a>(
    bytes: &'a [u8],
    format: ImageFormat,
) -> Result<image::Frames<'a>, ImageError> {
    use image::AnimationDecoder as _;

    match format {
        ImageFormat::Gif => Ok(GifDecoder::new(Cursor::new(bytes))
            .map_err(|err| format!("could not decode GIF: {err}"))?
            .into_frames()),
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes))
                .map_err(|err| format!("could not decode WebP: {err}"))?;
            // Match the eager path: transparent background for compositing.
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            Ok(decoder.into_frames())
        }
        other => Err(format!("{other:?} is not a streamed animation format").into()),
    }
}
pub(crate) fn animation_metadata(bytes: &[u8], format: ImageFormat) -> Option<AnimationMeta> {
    match format {
        ImageFormat::Gif => gif_animation_meta(bytes),
        ImageFormat::WebP => webp_animation_meta(bytes),
        _ => None,
    }
}
/// Walk GIF blocks, counting image descriptors and recording the delay of the
/// preceding Graphic Control Extension. Returns None when the stream is not
/// understood, so the caller can fall back to the full decode.
pub(crate) fn gif_animation_meta(bytes: &[u8]) -> Option<AnimationMeta> {
    if bytes.len() < 13 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let height = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        pos += 3 * (1usize << ((packed & 0x07) + 1));
    }

    let mut delays = Vec::new();
    let mut pending: Option<u32> = None;
    while pos < bytes.len() {
        match bytes[pos] {
            // Extension: label, then length-prefixed sub-blocks.
            0x21 => {
                let label = *bytes.get(pos + 1)?;
                let block = pos + 2;
                if label == 0xF9 {
                    let size = *bytes.get(block)? as usize;
                    if size >= 4 && block + 4 <= bytes.len() {
                        let centiseconds = u16::from_le_bytes([bytes[block + 2], bytes[block + 3]]);
                        // Match `image`: a zero delay means the 100 ms default.
                        pending = Some(if centiseconds == 0 {
                            100
                        } else {
                            (centiseconds as u32 * 10).max(10)
                        });
                    }
                }
                pos = skip_gif_sub_blocks(bytes, block)?;
            }
            // Image descriptor: 9 bytes, optional local table, LZW data.
            0x2C => {
                if pos + 10 > bytes.len() {
                    return None;
                }
                let packed = bytes[pos + 9];
                let mut next = pos + 10;
                if packed & 0x80 != 0 {
                    next += 3 * (1usize << ((packed & 0x07) + 1));
                }
                // LZW minimum code size, then sub-blocks.
                bytes.get(next)?;
                pos = skip_gif_sub_blocks(bytes, next + 1)?;
                delays.push(pending.take().unwrap_or(100));
                if delays.len() > MAX_ANIMATION_FRAMES {
                    return None;
                }
            }
            0x3B => break,
            _ => return None,
        }
    }
    if delays.is_empty() {
        return None;
    }
    Some(AnimationMeta {
        width,
        height,
        frame_count: delays.len(),
        delays,
    })
}
pub(crate) fn skip_gif_sub_blocks(bytes: &[u8], mut pos: usize) -> Option<usize> {
    loop {
        let size = *bytes.get(pos)? as usize;
        pos = pos.checked_add(1 + size)?;
        if size == 0 {
            return (pos <= bytes.len()).then_some(pos);
        }
    }
}
pub(crate) fn le24(bytes: &[u8]) -> u32 {
    bytes[0] as u32 | (bytes[1] as u32) << 8 | (bytes[2] as u32) << 16
}
/// Read canvas size from VP8X and durations from ANMF chunks.
pub(crate) fn webp_animation_meta(bytes: &[u8]) -> Option<AnimationMeta> {
    if bytes.len() < 12 || !bytes.starts_with(b"RIFF") || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut pos = 12usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut delays = Vec::new();
    while pos + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let data = pos + 8;
        if data.checked_add(size)? > bytes.len() {
            return None;
        }
        match &bytes[pos..pos + 4] {
            b"VP8X" if size >= 10 => {
                width = 1 + le24(&bytes[data + 4..data + 7]);
                height = 1 + le24(&bytes[data + 7..data + 10]);
            }
            b"ANMF" if size >= 16 => {
                let duration = le24(&bytes[data + 12..data + 15]);
                delays.push(if duration == 0 { 100 } else { duration.max(10) });
                if delays.len() > MAX_ANIMATION_FRAMES {
                    return None;
                }
            }
            _ => {}
        }
        pos = data + size + (size & 1);
    }
    if delays.is_empty() || width == 0 || height == 0 {
        return None;
    }
    Some(AnimationMeta {
        width,
        height,
        frame_count: delays.len(),
        delays,
    })
}
/// Decode at most `limit` leading frames for a lazy animation seed.
pub(crate) fn decode_animation_prefix(
    bytes: &[u8],
    format: ImageFormat,
    limit: usize,
    pipeline: &[PipelineStep],
) -> Result<(Vec<Frame>, bool), ImageError> {
    let mut frames = Vec::with_capacity(limit.min(crate::animation::WINDOW));
    // One chain for every frame: `moxcms` bakes the tone-curve tables at build
    // time, so rebuilding it per frame would dominate the decode. A chain that
    // cannot be built degrades to "untagged" rather than failing the animation.
    let chain = ColorPipeline::new_lenient(pipeline);
    let degraded = !pipeline.is_empty() && chain.is_empty();
    for frame in animation_iterator(bytes, format)?.take(limit) {
        let Ok(mut frame) = frame else {
            break;
        };
        swap_rgba_to_bgra(frame.buffer_mut());
        chain.apply(frame.buffer_mut().as_mut());
        frames.push(frame);
    }
    if frames.is_empty() {
        return Err("animation contained no decodable frames".to_string().into());
    }
    Ok((frames, degraded))
}
pub(crate) struct AnimationScan {
    /// All frames for the eager path; the first `WINDOW` frames for lazy ones.
    pub(crate) frames: Vec<Frame>,
    pub(crate) delays: Vec<u32>,
    pub(crate) frame_count: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) lazy: bool,
    /// Set when the colour chain could not be built; frames are untagged.
    pub(crate) color_degraded: bool,
}
/// Decode a GIF/WebP once to learn its delays and frame count, keeping every
/// frame until the decoded size passes `threshold`, then only the first window.
/// Peak memory is therefore bounded by roughly `threshold`.
pub(crate) fn scan_image_animation(
    bytes: &[u8],
    format: ImageFormat,
    threshold: u64,
    pipeline: &[PipelineStep],
) -> Result<AnimationScan, ImageError> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut delays: Vec<u32> = Vec::new();
    let mut total: u64 = 0;
    let mut lazy = false;
    let mut width = 0u32;
    let mut height = 0u32;

    let mut iterator = animation_iterator(bytes, format)?;
    let chain = ColorPipeline::new_lenient(pipeline);
    let color_degraded = !pipeline.is_empty() && chain.is_empty();

    for frame in iterator.by_ref() {
        let Ok(mut frame) = frame else {
            // Keep the successfully decoded prefix; a corrupt tail should not
            // take the whole animation down.
            break;
        };
        let (frame_width, frame_height) = frame.buffer().dimensions();
        if width == 0 {
            width = frame_width;
            height = frame_height;
        }
        total = total.saturating_add(
            (frame_width as u64)
                .saturating_mul(frame_height as u64)
                .saturating_mul(4),
        );
        if delays.len() >= MAX_ANIMATION_FRAMES {
            return Err(format!(
                "animation has too many frames (limit {})",
                MAX_ANIMATION_FRAMES
            )
            .into());
        }
        if total > MAX_ANIMATION_BYTES {
            return Err(format!(
                "animation is too large to decode safely (limit {} MiB)",
                MAX_ANIMATION_BYTES / (1024 * 1024)
            )
            .into());
        }
        delays.push(frame_delay_ms(&frame));
        // Decoders yield RGBA; frames are stored in GPUI's BGRA order, so swap
        // here and let the colour pipeline swap back internally.
        swap_rgba_to_bgra(frame.buffer_mut());
        chain.apply(frame.buffer_mut().as_mut());
        if !lazy && total > threshold {
            lazy = true;
            frames.truncate(crate::animation::WINDOW);
        }
        if !lazy || frames.len() < crate::animation::WINDOW {
            frames.push(frame);
        }
    }

    if delays.is_empty() || width == 0 || height == 0 {
        return Err("animation contained no decodable frames".to_string().into());
    }
    let frame_count = delays.len();
    Ok(AnimationScan {
        frames,
        delays,
        frame_count,
        width,
        height,
        lazy,
        color_degraded,
    })
}
