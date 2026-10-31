#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use picviewer::image_document::{ColorSpaceMode, ImageDocument, sniff_image};

/// Pick a path hint from the container magic so the same corpus can exercise
/// the format-specific decoders as well as the generic `image` path.
fn hint(data: &[u8]) -> &'static str {
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        return match &data[8..12] {
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heis" | b"heim" | b"hevm"
            | b"mif1" | b"msf1" => "fuzz.heic",
            b"avif" | b"avis" => "fuzz.avif",
            _ => "fuzz.png",
        };
    }
    if data.starts_with(&[0xFF, 0x0A])
        || data.starts_with(&[0, 0, 0, 0x0C, b'J', b'X', b'L', b' '])
    {
        return "fuzz.jxl";
    }
    if data.starts_with(&[0, 0, 0, 0x0C, b'j', b'P', b' ', b' ']) {
        return "fuzz.jp2";
    }
    if data.starts_with(b"<") {
        return "fuzz.svg";
    }
    // PNG/JPEG/GIF/WebP/TIFF/... are detected from the bytes themselves.
    "fuzz.png"
}

fuzz_target!(|data: &[u8]| {
    let _ = sniff_image(data);
    let path = Path::new(hint(data));
    let _ = ImageDocument::load_from_bytes(path, data, ColorSpaceMode::Disabled);
});
