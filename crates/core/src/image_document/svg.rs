use super::*;
use std::sync::OnceLock;

/// SVGs are rasterized once at load time. qView uses the largest screen
/// dimension; 4096 px is a close, memory-bounded approximation. Small SVGs are
/// upscaled at most 32x so icons do not allocate huge textures.
pub(crate) const SVG_TARGET_LONGEST_SIDE: f32 = 4096.0;
pub(crate) const SVG_MAX_UPSCALE: f32 = 32.0;

/// System fonts for SVG text, loaded once. resvg rasterizes directly (usvg +
/// tiny-skia), so SVG decoding does not go through the GPUI renderer.
static FONT_DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

fn font_db() -> Arc<usvg::fontdb::Database> {
    FONT_DB
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        })
        .clone()
}

pub(crate) fn decode_svg(bytes: &[u8]) -> Result<DecodedFrame, ImageError> {
    decode_svg_scaled(bytes, SVG_TARGET_LONGEST_SIDE)
}

/// Rasterise an SVG with an explicit longest side. Thumbnails pass their tile
/// budget instead of the viewer's 4096 px, which for a strip of icons is the
/// difference between a few hundred kilopixels and sixteen megapixels.
pub(crate) fn decode_svg_scaled(
    bytes: &[u8],
    longest_side: f32,
) -> Result<DecodedFrame, ImageError> {
    let options = usvg::Options {
        fontdb: font_db(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options)
        .map_err(|err| format!("could not parse SVG: {err}"))?;
    let svg_size = tree.size();
    let width = svg_size.width().round().max(1.0) as u32;
    let height = svg_size.height().round().max(1.0) as u32;
    let longest = width.max(height) as f32;
    let scale = (longest_side.max(1.0) / longest).clamp(0.01, SVG_MAX_UPSCALE);
    let target_width = ((width as f32 * scale).round() as u32).max(1);
    let target_height = ((height as f32 * scale).round() as u32).max(1);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_width, target_height)
        .ok_or_else(|| ImageError::from("could not allocate the SVG pixmap"))?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        target_width as f32 / svg_size.width(),
        target_height as f32 / svg_size.height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny-skia outputs premultiplied RGBA; the viewer's frames are straight
    // BGRA. Swap red/blue and un-premultiply, matching the previous renderer.
    let mut buffer = pixmap.take();
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        if pixel[3] > 0 {
            let alpha = pixel[3] as f32 / 255.0;
            pixel[0] = (pixel[0] as f32 / alpha) as u8;
            pixel[1] = (pixel[1] as f32 / alpha) as u8;
            pixel[2] = (pixel[2] as f32 / alpha) as u8;
        }
    }
    DecodedFrame::from_bgra(target_width, target_height, buffer)
        .ok_or_else(|| ImageError::from("could not read the rendered SVG"))
}

pub(crate) fn svg_dimensions(bytes: &[u8]) -> Result<(u32, u32), ImageError> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default())
        .map_err(|err| format!("could not parse SVG: {err}"))?;
    let size = tree.size();
    let width = size.width().round().max(1.0) as u32;
    let height = size.height().round().max(1.0) as u32;
    Ok((width, height))
}
