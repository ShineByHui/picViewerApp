use super::*;

// ---------------------------------------------------------------------------
// APNG
//
// qView animates APNG through Qt's `QMovie` ("APNG workaround" in
// `QVImageCore::loadPixmap`). The `image` crate treats PNG as a single still
// frame, so APNG streams are decoded here: every `fcTL` frame is re-wrapped as
// a standalone PNG, decoded, then composed onto the canvas with the frame's
// blend/dispose operations.
// ---------------------------------------------------------------------------

pub(super) const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

pub(super) struct PngChunk<'a> {
    pub(super) kind: [u8; 4],
    pub(super) data: &'a [u8],
    /// Offset of `data` within the stream, used for APNG frame ranges.
    pub(super) start: usize,
}

/// Split a PNG byte stream into chunks, validating the length fields.
pub(super) fn png_chunks(bytes: &[u8]) -> Result<Vec<PngChunk<'_>>, ImageError> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Err("not a PNG stream".to_string().into());
    }
    let mut chunks = Vec::new();
    let mut offset = PNG_SIGNATURE.len();
    while offset + 8 <= bytes.len() {
        let length = u32::from_be_bytes(
            bytes[offset..offset + 4]
                .try_into()
                .map_err(|_| "truncated PNG chunk length".to_string())?,
        ) as usize;
        let kind: [u8; 4] = bytes[offset + 4..offset + 8]
            .try_into()
            .map_err(|_| "truncated PNG chunk type".to_string())?;
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .ok_or_else(|| "PNG chunk length overflow".to_string())?;
        // Trailing 4 bytes are the CRC, which the `png` crate verifies itself.
        if end + 4 > bytes.len() {
            return Err("truncated PNG chunk".to_string().into());
        }
        let is_end = &kind == b"IEND";
        chunks.push(PngChunk {
            kind,
            data: &bytes[start..end],
            start,
        });
        offset = end + 4;
        // Ignore anything after IEND (some editors append trailers).
        if is_end {
            break;
        }
    }
    Ok(chunks)
}

/// An APNG is a PNG that carries an `acTL` chunk before the image data.
pub(super) fn is_apng(bytes: &[u8]) -> bool {
    let Ok(chunks) = png_chunks(bytes) else {
        return false;
    };
    for chunk in chunks {
        match &chunk.kind {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => return false,
            _ => {}
        }
    }
    false
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn crc32(data: &[u8]) -> u32 {
    // Hardware/table accelerated CRC-32 (IEEE 802.3), the checksum PNG chunks
    // require. This runs once per APNG frame over the whole compressed payload.
    crc32fast::hash(data)
}

pub(super) fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// The IHDR fields shared by every frame of an APNG. Only the dimensions vary
/// per frame, so they are re-emitted for each standalone frame PNG.
pub(super) struct ApngHeader {
    pub(super) width: u32,
    pub(super) height: u32,
    bit_depth: u8,
    color_type: u8,
    compression: u8,
    filter: u8,
    interlace: u8,
}

impl ApngHeader {
    fn frame_ihdr(&self, width: u32, height: u32) -> [u8; 13] {
        let mut data = [0u8; 13];
        data[0..4].copy_from_slice(&width.to_be_bytes());
        data[4..8].copy_from_slice(&height.to_be_bytes());
        data[8] = self.bit_depth;
        data[9] = self.color_type;
        data[10] = self.compression;
        data[11] = self.filter;
        data[12] = self.interlace;
        data
    }
}

#[derive(Clone)]
pub(super) struct ApngFrameControl {
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    pub(super) delay_ms: u32,
    dispose: u8,
    blend: u8,
    /// `(start, end)` ranges of compressed payload inside the PNG stream, one
    /// per IDAT/fdAT chunk. Ranges avoid copying the whole file per frame.
    data: Vec<(usize, usize)>,
}

pub(super) struct ApngSource {
    pub(super) header: ApngHeader,
    palette_chunks: Vec<([u8; 4], Vec<u8>)>,
    pub(super) frames: Vec<ApngFrameControl>,
}

pub(super) fn parse_apng(bytes: &[u8]) -> Result<ApngSource, ImageError> {
    let chunks = png_chunks(bytes)?;
    let ihdr = chunks
        .iter()
        .find(|chunk| &chunk.kind == b"IHDR")
        .ok_or_else(|| "APNG is missing its IHDR chunk".to_string())?;
    if ihdr.data.len() < 13 {
        return Err("APNG has a truncated IHDR chunk".to_string().into());
    }
    let header = ApngHeader {
        width: be_u32(&ihdr.data[0..4]),
        height: be_u32(&ihdr.data[4..8]),
        bit_depth: ihdr.data[8],
        color_type: ihdr.data[9],
        compression: ihdr.data[10],
        filter: ihdr.data[11],
        interlace: ihdr.data[12],
    };
    if header.width == 0 || header.height == 0 {
        return Err("APNG has empty dimensions".to_string().into());
    }

    // Palette chunks are required to decode indexed frames.
    let mut palette_chunks: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let mut frames: Vec<ApngFrameControl> = Vec::new();
    let mut idat_ranges: Vec<(usize, usize)> = Vec::new();
    let mut saw_idat = false;
    // True when the first `fcTL` precedes `IDAT`, i.e. the default image is the
    // first animation frame (APNG "default image is part of the animation").
    let mut idat_is_first_frame = false;

    for chunk in &chunks {
        match &chunk.kind {
            b"PLTE" | b"tRNS" => palette_chunks.push((chunk.kind, chunk.data.to_vec())),
            b"acTL" => {
                if chunk.data.len() >= 8 {
                    let count = be_u32(&chunk.data[0..4]);
                    if count as usize > MAX_ANIMATION_FRAMES {
                        return Err(format!(
                            "animation has too many frames (limit {MAX_ANIMATION_FRAMES})"
                        )
                        .into());
                    }
                }
            }
            b"fcTL" => {
                if chunk.data.len() < 26 {
                    return Err("APNG has a truncated fcTL chunk".to_string().into());
                }
                if frames.len() >= MAX_ANIMATION_FRAMES {
                    return Err(format!(
                        "animation has too many frames (limit {MAX_ANIMATION_FRAMES})"
                    )
                    .into());
                }
                if !saw_idat && frames.is_empty() {
                    idat_is_first_frame = true;
                }
                // fcTL layout: seq(4) width(4) height(4) x(4) y(4)
                // delay_num(2) delay_den(2) dispose(1) blend(1).
                let delay_num = be_u16(&chunk.data[20..22]) as u32;
                // APNG spec: a zero denominator means 100 (centisecond-like).
                let delay_den = match be_u16(&chunk.data[22..24]) {
                    0 => 100,
                    value => value as u32,
                };
                frames.push(ApngFrameControl {
                    width: be_u32(&chunk.data[4..8]),
                    height: be_u32(&chunk.data[8..12]),
                    x: be_u32(&chunk.data[12..16]),
                    y: be_u32(&chunk.data[16..20]),
                    delay_ms: (delay_num.saturating_mul(1000) / delay_den).max(10),
                    dispose: chunk.data[24],
                    blend: chunk.data[25],
                    data: Vec::new(),
                });
            }
            b"IDAT" => {
                idat_ranges.push((chunk.start, chunk.start + chunk.data.len()));
                saw_idat = true;
            }
            b"fdAT" => {
                if chunk.data.len() < 4 {
                    return Err("APNG has a truncated fdAT chunk".to_string().into());
                }
                if let Some(frame) = frames.last_mut() {
                    frame
                        .data
                        .push((chunk.start + 4, chunk.start + chunk.data.len()));
                }
            }
            _ => {}
        }
    }

    if frames.is_empty() {
        return Err("APNG contains no animation frames".to_string().into());
    }
    if idat_is_first_frame && frames[0].data.is_empty() && !idat_ranges.is_empty() {
        frames[0].data = idat_ranges;
    }
    for (index, frame) in frames.iter().enumerate() {
        if frame.width == 0 || frame.height == 0 {
            return Err(format!("APNG frame {index} has empty dimensions").into());
        }
        if frame.x.saturating_add(frame.width) > header.width
            || frame.y.saturating_add(frame.height) > header.height
        {
            return Err(format!("APNG frame {index} lies outside the canvas").into());
        }
        if frame.data.is_empty() {
            return Err(format!("APNG frame {index} has no pixel data").into());
        }
    }

    // Every frame keeps a full canvas in memory, so the frame count can be
    // priced exactly before decoding any pixels.
    let canvas_bytes = (header.width as u64)
        .saturating_mul(header.height as u64)
        .saturating_mul(4);
    if canvas_bytes.saturating_mul(frames.len() as u64) > MAX_ANIMATION_BYTES {
        return Err(format!(
            "animation is too large to decode safely ({} frames, limit {} MiB)",
            frames.len(),
            MAX_ANIMATION_BYTES / (1024 * 1024)
        )
        .into());
    }

    Ok(ApngSource {
        header,
        palette_chunks,
        frames,
    })
}

/// APNG frames decoded one at a time, keeping canvas state for compositing.
/// The worker owns one of these so lazy APNGs do not materialise every frame.
pub(crate) struct ApngFrames {
    bytes: Arc<[u8]>,
    source: ApngSource,
    index: usize,
    canvas: image::RgbaImage,
}

impl ApngFrames {
    pub(crate) fn new(bytes: Arc<[u8]>) -> Result<Self, ImageError> {
        let source = parse_apng(&bytes)?;
        let canvas = image::RgbaImage::from_pixel(
            source.header.width,
            source.header.height,
            image::Rgba([0, 0, 0, 0]),
        );
        Ok(Self {
            bytes,
            source,
            index: 0,
            canvas,
        })
    }

    pub(crate) fn next_frame(&mut self) -> Option<Frame> {
        let control = self.source.frames.get(self.index)?.clone();
        let frame =
            compose_apng_frame(&self.bytes, &self.source, &control, &mut self.canvas).ok()?;
        self.index += 1;
        Some(frame)
    }
}

/// Compose one APNG frame onto `canvas` and return it (RGBA).
pub(super) fn compose_apng_frame(
    bytes: &[u8],
    source: &ApngSource,
    frame: &ApngFrameControl,
    canvas: &mut image::RgbaImage,
) -> Result<Frame, ImageError> {
    let decoded = decode_apng_frame(bytes, &source.header, &source.palette_chunks, frame)?;
    let restore = (frame.dispose == 2).then(|| canvas.clone());
    composite_apng_frame(canvas, &decoded, frame.x, frame.y, frame.blend);

    let out = Frame::from_parts(
        canvas.clone(),
        0,
        0,
        image::Delay::from_numer_denom_ms(frame.delay_ms, 1),
    );
    match frame.dispose {
        // APNG_DISPOSE_OP_BACKGROUND: clear the frame area to transparent.
        1 => clear_apng_region(canvas, frame),
        // APNG_DISPOSE_OP_PREVIOUS: roll the canvas back.
        2 => {
            if let Some(restore) = restore {
                *canvas = restore;
            }
        }
        _ => {}
    }
    Ok(out)
}

fn decode_apng_frame(
    bytes: &[u8],
    header: &ApngHeader,
    palette_chunks: &[([u8; 4], Vec<u8>)],
    frame: &ApngFrameControl,
) -> Result<image::RgbaImage, ImageError> {
    let mut png = Vec::with_capacity(64);
    png.extend_from_slice(&PNG_SIGNATURE);
    push_png_chunk(
        &mut png,
        b"IHDR",
        &header.frame_ihdr(frame.width, frame.height),
    );
    for (kind, data) in palette_chunks {
        push_png_chunk(&mut png, kind, data);
    }
    for (start, end) in &frame.data {
        push_png_chunk(&mut png, b"IDAT", &bytes[*start..*end]);
    }
    push_png_chunk(&mut png, b"IEND", &[]);

    let decoded = image::load_from_memory_with_format(&png, ImageFormat::Png)
        .map_err(|err| format!("could not decode APNG frame: {err}"))?
        .to_rgba8();
    if decoded.width() != frame.width || decoded.height() != frame.height {
        return Err("APNG frame decoded with unexpected dimensions"
            .to_string()
            .into());
    }
    Ok(decoded)
}

fn composite_apng_frame(
    canvas: &mut image::RgbaImage,
    frame: &image::RgbaImage,
    x: u32,
    y: u32,
    blend: u8,
) {
    for (frame_x, frame_y, pixel) in frame.enumerate_pixels() {
        let canvas_x = x + frame_x;
        let canvas_y = y + frame_y;
        if blend == 0 {
            // APNG_BLEND_OP_SOURCE: replace the destination pixel.
            canvas.put_pixel(canvas_x, canvas_y, *pixel);
        } else {
            let destination = *canvas.get_pixel(canvas_x, canvas_y);
            canvas.put_pixel(canvas_x, canvas_y, apng_blend_over(*pixel, destination));
        }
    }
}

fn apng_blend_over(source: image::Rgba<u8>, destination: image::Rgba<u8>) -> image::Rgba<u8> {
    let source_alpha = source[3] as u32;
    if source_alpha == 255 {
        return source;
    }
    if source_alpha == 0 {
        return destination;
    }
    let destination_alpha = destination[3] as u32;
    let scaled_destination = destination_alpha * (255 - source_alpha) / 255;
    let out_alpha = source_alpha + scaled_destination;
    if out_alpha == 0 {
        return image::Rgba([0, 0, 0, 0]);
    }
    let channel = |src: u8, dst: u8| -> u8 {
        ((src as u32 * source_alpha + dst as u32 * scaled_destination) / out_alpha) as u8
    };
    image::Rgba([
        channel(source[0], destination[0]),
        channel(source[1], destination[1]),
        channel(source[2], destination[2]),
        out_alpha as u8,
    ])
}

fn clear_apng_region(canvas: &mut image::RgbaImage, frame: &ApngFrameControl) {
    for y in frame.y..frame.y + frame.height {
        for x in frame.x..frame.x + frame.width {
            canvas.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
        }
    }
}
