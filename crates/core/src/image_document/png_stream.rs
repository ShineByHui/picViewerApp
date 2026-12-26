//! Row-streaming PNG downscale for the large-still proxy path.
//!
//! Mirrors the JPEG DCT-scaled path: when only the proxy is needed, decode
//! straight to the proxy size so the full-resolution buffer never exists.
//! Peak memory is one source row plus the accumulator and the proxy.
//! Interlaced or EXIF-rotated PNGs fall back to the normal decode path, which
//! re-checks the single-decode limit.

use std::io::Cursor;

use image::{ImageDecoder, ImageReader, metadata::Orientation};

use super::DecodedFrame;
use super::proxy::{budget_dimensions, proxy_is_worthwhile};

/// Largest source row the streaming proxy will ask the PNG reader to buffer.
/// Real panoramas are far smaller; a malformed huge-width header must not turn
/// into a multi-gigabyte allocation.
const MAX_SOURCE_ROW_BYTES: u64 = 64 * 1024 * 1024;

/// Decode a non-interlaced PNG straight to the proxy budget by box-averaging
/// source rows into target pixels. `None` when the proxy would not shrink the
/// image meaningfully or the file needs the normal path.
pub(super) fn decode_png_scaled(bytes: &[u8], budget: u64) -> Option<Vec<DecodedFrame>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info().clone();
    if info.interlaced {
        return None;
    }
    let (full_width, full_height) = (info.width, info.height);
    let (target_width, target_height) = budget_dimensions(full_width, full_height, budget)?;
    if !proxy_is_worthwhile(full_width, full_height, (target_width, target_height)) {
        return None;
    }
    // Rotation would reorder the streamed rows/columns after the fact; leave
    // those to the normal path (rare for PNG, same trade as JPEG's CMYK fallback).
    let orientation = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_decoder().ok())
        .and_then(|mut decoder| decoder.orientation().ok())
        .unwrap_or(Orientation::NoTransforms);
    if orientation != Orientation::NoTransforms {
        return None;
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let expected_row_bytes = (full_width as u64).checked_mul(channels as u64)?;
    if expected_row_bytes > MAX_SOURCE_ROW_BYTES {
        return None;
    }
    // Guard the target buffers too: budget_dimensions keeps the pixel count
    // near the budget for normal aspect ratios, but a malformed extreme-ratio
    // header (width = 0x7fffffff, height = 1) would otherwise still produce a
    // huge target side after rounding the short side up to 1.
    let budget = budget.max(1);
    if target_width as u64 > budget || target_height as u64 > budget {
        return None;
    }
    let target_pixels = (target_width as u64).checked_mul(target_height as u64)?;
    let tolerance = target_width.max(target_height) as u64 * 2;
    if target_pixels > budget.saturating_add(tolerance) {
        return None;
    }
    let output_bytes = usize::try_from(target_pixels.checked_mul(4)?).ok()?;

    // Source column -> target column partition (box widths differ by at most
    // one, so the inverse of `x * tw / W` is not exact at the seams). Mapped
    // incrementally per row so no array proportional to full_width is allocated.
    let mut col_count = vec![0u64; target_width as usize];
    for (tx, count) in col_count.iter_mut().enumerate() {
        let x0 = (tx as u64 * full_width as u64 / target_width as u64) as usize;
        let x1 = ((tx as u64 + 1) * full_width as u64 / target_width as u64) as usize;
        *count = (x1 - x0) as u64;
    }

    let mut output = vec![0u8; output_bytes];
    let mut sums = vec![0u64; target_width as usize * 4];
    let mut ty = 0usize;
    let mut band_rows = 0u64;
    let mut y = 0u32;
    while let Some(row) = reader.next_row().ok()? {
        let data = row.data();
        if data.len() as u64 != expected_row_bytes {
            return None;
        }
        let mut tx = 0usize;
        let target_count = target_width as usize;
        let mut next_boundary = (full_width as u64 / target_width as u64) as usize;
        for (x, pixel) in data.chunks_exact(channels).enumerate() {
            while tx + 1 < target_count && x >= next_boundary {
                tx += 1;
                next_boundary =
                    ((tx as u64 + 1) * full_width as u64 / target_width as u64) as usize;
            }
            let base = tx * 4;
            let (r, g, b, a) = match channels {
                1 => (pixel[0], pixel[0], pixel[0], 255),
                2 => (pixel[0], pixel[0], pixel[0], pixel[1]),
                3 => (pixel[0], pixel[1], pixel[2], 255),
                _ => (pixel[0], pixel[1], pixel[2], pixel[3]),
            };
            sums[base] += r as u64;
            sums[base + 1] += g as u64;
            sums[base + 2] += b as u64;
            sums[base + 3] += a as u64;
        }
        band_rows += 1;
        y += 1;
        let band_end = ((ty as u64 + 1) * full_height as u64 / target_height as u64) as u32;
        if y >= band_end {
            let count = band_rows.max(1);
            for tx in 0..target_width as usize {
                let divisor = count * col_count[tx].max(1);
                let out = (ty * target_width as usize + tx) * 4;
                for c in 0..4 {
                    output[out + c] = (sums[tx * 4 + c] / divisor) as u8;
                    sums[tx * 4 + c] = 0;
                }
            }
            ty += 1;
            band_rows = 0;
        }
    }
    if y != full_height || ty != target_height as usize {
        return None;
    }
    crate::log_debug!(
        "png proxy {}x{} for {}x{}",
        target_width,
        target_height,
        full_width,
        full_height
    );
    let frame = DecodedFrame::from_rgba(target_width, target_height, output)?;
    Some(vec![frame])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn png_bytes(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let image = ImageBuffer::from_pixel(width, height, Rgba(color));
        let mut out = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn solid_png_downscales_to_the_budget_in_bgra() {
        let bytes = png_bytes(400, 300, [10, 20, 30, 255]);
        let mut frames = decode_png_scaled(&bytes, 2_000).expect("streaming proxy");
        let (width, height) = frames[0].dimensions();
        assert!(width as u64 * height as u64 <= 2_000 + 2 * 400);
        assert!(width < 400);
        assert_eq!(&frames[0].bgra_mut()[..4], &[30, 20, 10, 255]);
    }

    #[test]
    fn box_average_keeps_quadrant_colors_exact() {
        // 8x8 with four solid quadrants; a 2x2 proxy must reproduce them.
        let image = ImageBuffer::from_fn(8, 8, |x, y| match (x < 4, y < 4) {
            (true, true) => Rgba([255u8, 0, 0, 255]),
            (false, true) => Rgba([0, 255, 0, 255]),
            (true, false) => Rgba([0, 0, 255, 255]),
            (false, false) => Rgba([255, 255, 255, 255]),
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let mut frames = decode_png_scaled(&bytes, 4).expect("streaming proxy");
        assert_eq!(frames[0].dimensions(), (2, 2));
        let bgra = frames[0].bgra_mut();
        assert_eq!(&bgra[0..4], &[0, 0, 255, 255]);
        assert_eq!(&bgra[4..8], &[0, 255, 0, 255]);
        assert_eq!(&bgra[8..12], &[255, 0, 0, 255]);
        assert_eq!(&bgra[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn grayscale_and_16bit_rows_normalize_to_rgba() {
        let luma = ImageBuffer::from_pixel(64, 64, image::Luma([77u8]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(luma)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let mut frames = decode_png_scaled(&bytes, 64).expect("grayscale proxy");
        assert_eq!(&frames[0].bgra_mut()[..4], &[77, 77, 77, 255]);

        let rgba16 = ImageBuffer::from_pixel(64, 64, image::Rgba([1000u16, 2000, 3000, 65535]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba16(rgba16)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let mut frames = decode_png_scaled(&bytes, 64).expect("16-bit proxy");
        // STRIP_16 keeps the high byte (1000/2000/3000 -> 3/7/11).
        assert_eq!(&frames[0].bgra_mut()[..4], &[11, 7, 3, 255]);
    }

    #[test]
    fn small_or_truncated_pngs_fall_back() {
        assert!(decode_png_scaled(&png_bytes(10, 10, [1, 2, 3, 255]), 1_000).is_none());
        let bytes = png_bytes(64, 64, [1, 2, 3, 255]);
        assert!(decode_png_scaled(&bytes[..bytes.len() / 2], 64).is_none());
        assert!(decode_png_scaled(b"not a png", 64).is_none());
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for &byte in bytes {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = 0u32.wrapping_sub(crc & 1);
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 2; // RGB
        let mut chunk = b"IHDR".to_vec();
        chunk.extend_from_slice(&ihdr);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&crc32(&chunk).to_be_bytes());
        let iend = b"IEND";
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(iend);
        out.extend_from_slice(&crc32(iend).to_be_bytes());
        out
    }

    #[test]
    fn malformed_huge_width_png_is_rejected_before_allocating() {
        let bytes = png_header(0x7fff_ffff, 1);
        assert!(decode_png_scaled(&bytes, 4_000_000).is_none());
    }
}
