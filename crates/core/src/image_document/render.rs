use super::*;

/// One decoded frame in GPUI's BGRA byte order.
///
/// Decoders produce this instead of `RenderImage`, so decoding stays testable
/// (and fuzzable) without the renderer and every RGBA→BGRA conversion happens
/// at one boundary.
pub(crate) struct DecodedFrame {
    /// An `RgbaImage` whose bytes are already BGRA; `RenderImage` reads the
    /// buffer as-is.
    buffer: image::RgbaImage,
}

impl DecodedFrame {
    /// Build from RGBA bytes, which is what `image` and the foreign decoders
    /// produce. Swaps the red and blue channels in place.
    pub(crate) fn from_rgba(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Self> {
        if rgba.len()
            != (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?
        {
            return None;
        }
        swap_rgba_to_bgra_bytes(&mut rgba);
        Self::from_bgra(width, height, rgba)
    }

    /// Build from bytes that are already in BGRA order (e.g. `SvgRenderer`).
    pub(crate) fn from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Option<Self> {
        if bgra.len()
            != (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?
        {
            return None;
        }
        Some(Self {
            buffer: image::RgbaImage::from_raw(width, height, bgra)?,
        })
    }

    /// Copy the first frame of an already-BGRA render image (SVG).
    pub(crate) fn from_render_image(image: &RenderImage) -> Option<Self> {
        let size = image.size(0);
        let width = u32::try_from(size.width.0).ok()?;
        let height = u32::try_from(size.height.0).ok()?;
        Self::from_bgra(width, height, image.as_bytes(0)?.to_vec())
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        self.buffer.dimensions()
    }

    /// Downscale the frame with the viewer's smooth resampler. The buffer is
    /// BGRA, which the four-channel resizer treats uniformly.
    pub(crate) fn resized(&self, width: u32, height: u32) -> Option<Self> {
        let (source_width, source_height) = self.buffer.dimensions();
        let resized = crate::resample::resize_bytes(
            source_width,
            source_height,
            self.buffer.as_raw(),
            width,
            height,
            crate::resample::Resample::Smooth,
        )?;
        Self::from_bgra(width, height, resized.into_raw())
    }

    pub(crate) fn bgra_mut(&mut self) -> &mut [u8] {
        self.buffer.as_mut()
    }

    pub(crate) fn into_render(self) -> Arc<RenderImage> {
        Arc::new(RenderImage::new(vec![Frame::new(self.buffer)]))
    }
}

pub(crate) fn render_decoded_frames(frames: Vec<DecodedFrame>) -> FrameStore {
    FrameStore::All(frames.into_iter().map(DecodedFrame::into_render).collect())
}

/// Wrap raw RGBA pixels (e.g. an application icon) in a `RenderImage`.
///
/// The bytes are sRGB; they are converted into the window's working color
/// space so file icons keep their intended saturation on a tagged layer.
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
    crate::image_document::convert_ui_rgba(&mut rgba);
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
pub(crate) fn swap_rgba_to_bgra(buffer: &mut image::RgbaImage) {
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}
