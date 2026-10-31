use super::*;

/// SVGs are rasterized once at load time. qView uses the largest screen
/// dimension; 4096 px is a close, memory-bounded approximation. Small SVGs are
/// upscaled at most 32x so icons do not allocate huge textures.
pub(crate) const SVG_TARGET_LONGEST_SIDE: f32 = 4096.0;
pub(crate) const SVG_MAX_UPSCALE: f32 = 32.0;
pub(crate) fn decode_svg(bytes: &[u8]) -> Result<DecodedFrame, ImageError> {
    let (width, height) = svg_dimensions(bytes)?;
    let longest = width.max(height) as f32;
    let scale = (SVG_TARGET_LONGEST_SIDE / longest).clamp(0.01, SVG_MAX_UPSCALE);
    let target_width = ((width as f32 * scale).round() as i32).max(1);
    let target_height = ((height as f32 * scale).round() as i32).max(1);

    let renderer = SvgRenderer::new(Arc::new(()));
    let parsed = renderer
        .parse_svg(bytes)
        .map_err(|err| format!("could not parse SVG: {err}"))?;
    let render = renderer
        .render_parsed(
            &parsed,
            SvgSize::ExactSize(Size::new(
                DevicePixels(target_width),
                DevicePixels(target_height),
            )),
        )
        .map_err(|err| ImageError::from(format!("could not render SVG: {err}")))?;
    DecodedFrame::from_render_image(&render)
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
