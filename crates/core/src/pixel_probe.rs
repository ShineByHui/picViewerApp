//! Pixel probe behind the loupe readout.
//!
//! Maps a point in the viewer to the source-image pixel under it and reads that
//! pixel's colour from the decoded frame. Sampling the document frame rather
//! than the resampled on-screen texture keeps the reading tied to the image's
//! own pixels; when the document is a downscaled proxy the caller marks the
//! reading as approximate.

use crate::frame::FrameImage;

/// Source-image pixel under `point`, given the image box drawn in the viewer.
///
/// `origin` is the box's top-left corner and `display` its on-screen size in
/// logical pixels, both in the same coordinate space as `point` (the viewer
/// area). Both axes are floored, so any point inside a pixel's cell maps to
/// that pixel; the far edges count as the last pixel. Points outside the box
/// (or non-finite ones) return `None`.
pub fn pixel_at_point(
    origin: (f32, f32),
    display: (f32, f32),
    image_size: (u32, u32),
    point: (f32, f32),
) -> Option<(u32, u32)> {
    let (image_w, image_h) = image_size;
    let (display_w, display_h) = display;
    if image_w == 0 || image_h == 0 || !(display_w > 0.0 && display_h > 0.0) {
        return None;
    }
    let local_x = point.0 - origin.0;
    let local_y = point.1 - origin.1;
    // Positive form so a NaN coordinate cannot slip past the bounds check.
    if !(local_x >= 0.0 && local_y >= 0.0 && local_x <= display_w && local_y <= display_h) {
        return None;
    }
    let x = ((local_x / display_w) * image_w as f32) as u32;
    let y = ((local_y / display_h) * image_h as f32) as u32;
    Some((x.min(image_w - 1), y.min(image_h - 1)))
}

/// Read the RGB value of `pixel` from `frame`.
///
/// `image_size` is the document's source size; decoded frames can differ (a
/// downscaled proxy, or an SVG raster at a higher sample density), so the
/// source coordinate is rescaled into the frame. The returned bytes are in the
/// frame's working colour space, not sRGB; callers that show or export the
/// colour convert it (see `image_document::working_to_srgb`). Out-of-range
/// pixels and malformed buffers return `None`.
pub fn sample_pixel(
    frame: &dyn FrameImage,
    image_size: (u32, u32),
    pixel: (u32, u32),
) -> Option<[u8; 3]> {
    let (image_w, image_h) = image_size;
    let (x, y) = pixel;
    if image_w == 0 || image_h == 0 || x >= image_w || y >= image_h {
        return None;
    }
    let (frame_w, frame_h) = frame.size();
    if frame_w == 0 || frame_h == 0 {
        return None;
    }
    // 64-bit intermediates: the product can exceed `u32` for huge panoramas.
    let frame_x = (u64::from(x) * u64::from(frame_w) / u64::from(image_w)) as u32;
    let frame_y = (u64::from(y) * u64::from(frame_h) / u64::from(image_h)) as u32;
    let frame_x = frame_x.min(frame_w - 1);
    let frame_y = frame_y.min(frame_h - 1);
    let offset = (u64::from(frame_y) * u64::from(frame_w) + u64::from(frame_x)).checked_mul(4)?;
    let offset = usize::try_from(offset).ok()?;
    let bgra = frame.bgra().get(offset..offset.checked_add(4)?)?;
    Some([bgra[2], bgra[1], bgra[0]])
}

/// Uppercase `#RRGGBB` for sRGB bytes.
pub fn hex_string(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// One-line readout for clipboard: `X x  Y y  #RRGGBB  R G B`.
///
/// `approximate` prefixes the hex with `≈ ` the way the on-screen chip does,
/// so a copied reading keeps the same precision caveat.
pub fn readout_text(pixel: (u32, u32), rgb: [u8; 3], approximate: bool) -> String {
    let mark = if approximate { "≈ " } else { "" };
    format!(
        "X {}  Y {}  {mark}{}  {} {} {}",
        pixel.0,
        pixel.1,
        hex_string(rgb),
        rgb[0],
        rgb[1],
        rgb[2]
    )
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use super::*;

    struct TestFrame {
        pixels: Vec<u8>,
        width: u32,
        height: u32,
    }

    impl FrameImage for TestFrame {
        fn bgra(&self) -> &[u8] {
            &self.pixels
        }

        fn size(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn frame(width: u32, height: u32, pixels: &[[u8; 4]]) -> TestFrame {
        TestFrame {
            pixels: pixels.iter().flatten().copied().collect(),
            width,
            height,
        }
    }

    #[test]
    fn maps_view_points_to_source_pixels() {
        let origin = (10.0, 20.0);
        let display = (200.0, 100.0);
        let image = (400, 200);
        assert_eq!(
            pixel_at_point(origin, display, image, (10.0, 20.0)),
            Some((0, 0))
        );
        assert_eq!(
            pixel_at_point(origin, display, image, (110.0, 70.0)),
            Some((200, 100))
        );
        // Just inside the far edge still lands on the last pixel.
        assert_eq!(
            pixel_at_point(origin, display, image, (209.999, 119.999)),
            Some((399, 199))
        );
        // The edges themselves clamp to the last pixel instead of overflowing.
        assert_eq!(
            pixel_at_point(origin, display, image, (210.0, 120.0)),
            Some((399, 199))
        );
    }

    #[test]
    fn rejects_points_outside_the_image_box_or_invalid_geometry() {
        let origin = (10.0, 20.0);
        let display = (200.0, 100.0);
        assert_eq!(
            pixel_at_point(origin, display, (400, 200), (9.99, 20.0)),
            None
        );
        assert_eq!(
            pixel_at_point(origin, display, (400, 200), (10.0, 19.99)),
            None
        );
        assert_eq!(
            pixel_at_point(origin, display, (400, 200), (210.01, 120.0)),
            None
        );
        assert_eq!(
            pixel_at_point(origin, display, (400, 200), (f32::NAN, 50.0)),
            None
        );
        assert_eq!(
            pixel_at_point(origin, display, (0, 200), (50.0, 50.0)),
            None
        );
        assert_eq!(
            pixel_at_point(origin, (0.0, 100.0), (400, 200), (50.0, 50.0)),
            None
        );
    }

    #[test]
    fn samples_pixel_channels_in_rgb_order() {
        // BGRA bytes: blue 10, green 20, red 30.
        let frame = frame(2, 1, &[[10, 20, 30, 255], [40, 50, 60, 255]]);
        assert_eq!(sample_pixel(&frame, (2, 1), (0, 0)), Some([30, 20, 10]));
        assert_eq!(sample_pixel(&frame, (2, 1), (1, 0)), Some([60, 50, 40]));
    }

    #[test]
    fn rescales_source_coordinates_into_a_proxy_frame() {
        // Source 400x200 shown from a 200x100 proxy: each frame pixel covers 2x2.
        let mut pixels = Vec::new();
        for index in 0..(200u32 * 100) {
            let value = (index % 200) as u8;
            // Distinguish rows too, so a y-axis mismatch cannot pass.
            let value = value.wrapping_add(((index / 200) as u8).wrapping_mul(3));
            pixels.extend_from_slice(&[value, value, value, 255]);
        }
        let proxy = TestFrame {
            pixels,
            width: 200,
            height: 100,
        };
        let at =
            |x: u32, y: u32| sample_pixel(&proxy, (400, 200), (x, y)).map(|rgb| i32::from(rgb[0]));
        // (3, 1) → frame (1, 0): value 1.
        assert_eq!(at(3, 1), Some(1));
        // (399, 199) → frame (199, 99): 199 + 99*3 = 496 → 240 (u8 wrap).
        assert_eq!(at(399, 199), Some(240));
        // (2, 2) → frame (1, 1): 1 + 3 = 4.
        assert_eq!(at(2, 2), Some(4));
    }

    #[test]
    fn rejects_out_of_range_pixels_and_short_buffers() {
        let frame = frame(1, 1, &[[1, 2, 3, 255]]);
        assert_eq!(sample_pixel(&frame, (1, 1), (1, 0)), None);
        assert_eq!(sample_pixel(&frame, (1, 1), (0, 1)), None);
        assert_eq!(sample_pixel(&frame, (0, 0), (0, 0)), None);
        // A frame whose buffer is shorter than its declared size must not read
        // past the end.
        let truncated = TestFrame {
            pixels: vec![0, 1, 2, 3],
            width: 2,
            height: 2,
        };
        assert_eq!(sample_pixel(&truncated, (2, 2), (1, 1)), None);
        let empty = TestFrame {
            pixels: Vec::new(),
            width: 0,
            height: 0,
        };
        assert_eq!(sample_pixel(&empty, (2, 2), (0, 0)), None);
    }

    #[test]
    fn hex_string_is_uppercase_and_zero_padded() {
        assert_eq!(hex_string([0, 10, 255]), "#000AFF");
        assert_eq!(hex_string([0xAB, 0xCD, 0xEF]), "#ABCDEF");
    }

    #[test]
    fn readout_text_mirrors_the_chip_and_marks_approximate_readings() {
        assert_eq!(
            readout_text((1024, 768), [0x3A, 0x7B, 0xD5], false),
            "X 1024  Y 768  #3A7BD5  58 123 213"
        );
        assert_eq!(
            readout_text((0, 0), [0, 0, 0], true),
            "X 0  Y 0  ≈ #000000  0 0 0"
        );
    }
}
