//! Decoding, transform, proxy and thumbnail tests for `ImageDocument`.

use super::*;
use image::{ImageBuffer, Rgba};

static PROXY_BUDGET_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct ProxyBudgetTest;

impl ProxyBudgetTest {
    fn new(pixels: u64) -> Self {
        set_proxy_budget_override(pixels);
        Self
    }
}

impl Drop for ProxyBudgetTest {
    fn drop(&mut self) {
        set_proxy_budget_override(0);
    }
}

fn temp_path(extension: &str) -> PathBuf {
    // Tests run in parallel; the wall clock alone can hand the same
    // nanosecond to two threads, which made them overwrite each other's
    // fixtures (a GIF test occasionally reading a PNG, and vice versa).
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "picviewer-image-test-{}-{}-{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        serial,
        extension
    ))
}

#[test]
fn reads_png_metadata_and_decodes() {
    let path = temp_path("png");
    let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
    image.save(&path).unwrap();

    let meta = ImageMeta::read(&path).unwrap();
    assert_eq!((meta.width, meta.height), (7, 3));
    assert_eq!(meta.frames, 1);

    let document = ImageDocument::load(&path).unwrap();
    assert_eq!((document.meta.width, document.meta.height), (7, 3));
    assert_eq!(document.frame_count(), None);
    assert_eq!(document.first_render().unwrap().size().0, 7);
    assert_eq!(document.first_render().unwrap().size().1, 3);

    let _ = fs::remove_file(path);
}

#[test]
fn loads_from_memory_and_preserves_channel_order() {
    // Headless tests have no tagged window; compare raw sRGB pixels.
    use_srgb_working_space();
    let bytes = {
        let image = ImageBuffer::from_pixel(2, 1, Rgba([200u8, 100, 50, 255]));
        let mut output = std::io::Cursor::new(Vec::new());
        image.write_to(&mut output, ImageFormat::Png).unwrap();
        output.into_inner()
    };
    let path = temp_path("png");
    let document = ImageDocument::load_from_bytes(&path, &bytes, ColorSpaceMode::Disabled).unwrap();
    assert_eq!((document.meta.width, document.meta.height), (2, 1));
    assert!(matches!(document.origin, DocumentOrigin::Memory { .. }));
    assert_eq!(document.origin.file_path(), None);
    let rgba = document.frame_rgba(0).unwrap();
    assert_eq!(rgba.get_pixel(0, 0), &Rgba([200, 100, 50, 255]));

    let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
    assert!(matches!(rotated.origin, DocumentOrigin::Memory { .. }));
}

#[test]
fn file_documents_report_a_real_path() {
    let path = temp_path("png");
    ImageBuffer::from_pixel(2, 2, Rgba([1u8, 2, 3, 255]))
        .save(&path)
        .unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert_eq!(document.origin.file_path(), Some(path.as_path()));
    assert_eq!(
        document.origin.name(),
        path.file_name().unwrap().to_str().unwrap()
    );
    let _ = fs::remove_file(path);
}

#[test]
fn decoded_frame_swaps_rgba_to_bgra() {
    let mut frame = DecodedFrame::from_rgba(1, 1, vec![1, 2, 3, 4]).unwrap();
    assert_eq!(frame.bgra_mut(), &[3, 2, 1, 4]);
    assert!(DecodedFrame::from_rgba(2, 2, vec![0; 3]).is_none());
}

#[test]
fn transforms_swap_dimensions_for_quarter_turns() {
    let path = temp_path("png");
    let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
    image.save(&path).unwrap();
    let document = ImageDocument::load(&path).unwrap();

    let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
    assert_eq!((rotated.meta.width, rotated.meta.height), (3, 7));
    let mirrored = document.transformed(ImageTransform::Mirror).unwrap();
    assert_eq!((mirrored.meta.width, mirrored.meta.height), (7, 3));

    let _ = fs::remove_file(path);
}

#[test]
fn orientation_composition_matches_pixel_transforms() {
    let path = temp_path("png");
    let image = ImageBuffer::from_fn(3, 2, |x, y| {
        Rgba([(x * 40 + y * 10) as u8, (x * 5 + y * 60) as u8, 100, 255])
    });
    image.save(&path).unwrap();
    let raw = ImageDocument::load(&path).unwrap();

    let sequences = [
        vec![ImageTransform::Mirror],
        vec![ImageTransform::Flip],
        vec![ImageTransform::Rotate90, ImageTransform::Mirror],
        vec![ImageTransform::Mirror, ImageTransform::Rotate90],
        vec![ImageTransform::Mirror, ImageTransform::Flip],
        vec![
            ImageTransform::Rotate90,
            ImageTransform::Mirror,
            ImageTransform::Flip,
            ImageTransform::Rotate270,
        ],
    ];
    for sequence in sequences {
        let mut expected = raw.clone();
        let mut orientation = ImageOrientation::default();
        for transform in &sequence {
            expected = expected.transformed(*transform).unwrap();
            orientation = orientation.after(*transform);
        }
        let actual = orientation.apply(raw.clone()).unwrap();
        assert_eq!(
            actual.frame_rgba(0).unwrap(),
            expected.frame_rgba(0).unwrap(),
            "orientation {orientation:?} from {sequence:?}"
        );
        // Same result when starting from an already rotated document.
        for loaded in [0u16, 90, 180, 270] {
            let base = raw.clone().rotated(loaded).unwrap();
            let delta = orientation.delta_from_rotation(loaded);
            let via_delta = delta.apply(base).unwrap();
            assert_eq!(
                via_delta.frame_rgba(0).unwrap(),
                actual.frame_rgba(0).unwrap(),
                "delta from rotation {loaded}"
            );
        }
    }
    let _ = fs::remove_file(path);
}

#[test]
fn gif_frame_delays_are_interpreted_as_milliseconds() {
    use image::{Delay, Frame, ImageBuffer, Rgba};

    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        let make = |color| {
            Frame::from_parts(
                ImageBuffer::from_pixel(2, 2, Rgba(color)),
                0,
                0,
                // 100 ms, the unit `numer_denom_ms` reports back.
                Delay::from_numer_denom_ms(100, 1),
            )
        };
        encoder
            .encode_frames(vec![make([255, 0, 0, 255]), make([0, 0, 255, 255])])
            .unwrap();
    }
    let path = temp_path("gif");
    fs::write(&path, &bytes).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    // A 100 ms frame must stay 100 ms; the old conversion multiplied by
    // 1000 and turned it into 100 seconds.
    assert_eq!(document.delays, vec![100, 100]);
    let _ = fs::remove_file(path);
}

#[test]
fn decodes_animated_gif_and_frame_images() {
    use image::{Delay, Frame, ImageBuffer, Rgba};

    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        let make = |color| {
            Frame::from_parts(
                ImageBuffer::from_pixel(4, 3, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1000),
            )
        };
        encoder
            .encode_frames(vec![make([255, 0, 0, 255]), make([0, 0, 255, 255])])
            .unwrap();
    }
    let path = temp_path("gif");
    fs::write(&path, &bytes).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert!(document.is_animated());
    assert_eq!(document.meta.frames, 2);
    assert_eq!(document.delays.len(), 2);
    let frame = document.frame_image(1).unwrap();
    assert_eq!(frame.size().0, 4);
    assert_eq!(frame.size().1, 3);
    assert!(document.frame_png_bytes(1).is_some());
    let _ = fs::remove_file(path);
}

/// One frame of the synthesised APNG used by the tests.
struct ApngTestFrame {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    delay_ms: u16,
    dispose: u8,
    blend: u8,
}

/// Build an APNG by wrapping still PNG frames in animation chunks.
fn apng_bytes(canvas: (u32, u32), frames: &[ApngTestFrame]) -> Vec<u8> {
    apng_bytes_declaring(canvas, frames, frames.len() as u32)
}

/// Like [`apng_bytes`], but writes an arbitrary `acTL` frame count so
/// oversized declarations can be tested cheaply.
fn apng_bytes_declaring(
    canvas: (u32, u32),
    frames: &[ApngTestFrame],
    declared_frames: u32,
) -> Vec<u8> {
    let encode = |width: u32, height: u32, pixels: Vec<u8>| -> Vec<u8> {
        let buffer = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width, height, pixels)
            .expect("frame buffer size");
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    };
    let idat_of = |png: &[u8]| -> Vec<u8> {
        let mut data = Vec::new();
        for chunk in png_chunks(png).unwrap() {
            if &chunk.kind == b"IDAT" {
                data.extend_from_slice(chunk.data);
            }
        }
        data
    };

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&canvas.0.to_be_bytes());
    ihdr[4..8].copy_from_slice(&canvas.1.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    let mut actl = [0u8; 8];
    actl[0..4].copy_from_slice(&declared_frames.to_be_bytes());
    push_png_chunk(&mut out, b"acTL", &actl);

    for (index, frame) in frames.iter().enumerate() {
        let mut control = Vec::new();
        control.extend_from_slice(&(index as u32).to_be_bytes());
        control.extend_from_slice(&frame.width.to_be_bytes());
        control.extend_from_slice(&frame.height.to_be_bytes());
        control.extend_from_slice(&frame.x.to_be_bytes());
        control.extend_from_slice(&frame.y.to_be_bytes());
        control.extend_from_slice(&frame.delay_ms.to_be_bytes());
        control.extend_from_slice(&1000u16.to_be_bytes());
        control.push(frame.dispose);
        control.push(frame.blend);
        push_png_chunk(&mut out, b"fcTL", &control);

        let png = encode(frame.width, frame.height, frame.pixels.clone());
        let data = idat_of(&png);
        if index == 0 {
            push_png_chunk(&mut out, b"IDAT", &data);
        } else {
            let mut fdat = Vec::new();
            fdat.extend_from_slice(&(index as u32 + 1).to_be_bytes());
            fdat.extend_from_slice(&data);
            push_png_chunk(&mut out, b"fdAT", &fdat);
        }
    }
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        pixels.extend_from_slice(&color);
    }
    pixels
}

#[test]
fn decodes_animated_apng_with_delays() {
    use_srgb_working_space();
    // (pixels, width, height, x, y, delay_ms, dispose, blend)
    let apng = apng_bytes(
        (4, 3),
        &[
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 250,
                dispose: 0,
                blend: 0,
            },
        ],
    );
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let document = ImageDocument::load(&path).unwrap();

    assert!(document.is_animated());
    assert_eq!(document.meta.frames, 2);
    assert_eq!((document.meta.width, document.meta.height), (4, 3));
    assert_eq!(document.delays, vec![100, 250]);

    // Second frame is BGRA blue, not the first frame's red.
    let frame = document.frame_image(1).unwrap();
    let bytes = frame.bgra();
    assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);

    // Frames are stored individually: looking one up is an Arc clone, and
    // distinct frames are distinct allocations.
    let first_again = document.frame_image(0).unwrap();
    let first = document.frame_image(0).unwrap();
    assert!(Arc::ptr_eq(&first, &first_again));
    assert!(!Arc::ptr_eq(&first, &frame));
    let _ = fs::remove_file(path);
}

#[test]
fn apng_zero_delay_denominator_means_one_hundred() {
    use_srgb_working_space();
    let mut apng = apng_bytes(
        (4, 3),
        &[ApngTestFrame {
            pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
            width: 4,
            height: 3,
            x: 0,
            y: 0,
            delay_ms: 100,
            dispose: 0,
            blend: 0,
        }],
    );
    // Zero the fcTL delay_den field (chunk data offset 22).
    let den_at = png_chunks(&apng)
        .unwrap()
        .iter()
        .find(|chunk| &chunk.kind == b"fcTL")
        .map(|chunk| chunk.start + 22)
        .expect("an APNG fixture has a frame control chunk");
    apng[den_at..den_at + 2].fill(0);
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let document = ImageDocument::load(&path).unwrap();

    // delay_num = 100, delay_den = 0 (treated as 100) => 1000 ms.
    assert_eq!(document.delays, vec![1000]);
    let _ = fs::remove_file(path);
}

#[test]
fn composites_apng_subframes_with_over_blend() {
    use_srgb_working_space();
    // A full red canvas, then a half-transparent green 2x2 patch at (1,1).
    let apng = apng_bytes(
        (4, 4),
        &[
            ApngTestFrame {
                pixels: solid_rgba(4, 4, [255, 0, 0, 255]),
                width: 4,
                height: 4,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                pixels: solid_rgba(2, 2, [0, 255, 0, 128]),
                width: 2,
                height: 2,
                x: 1,
                y: 1,
                delay_ms: 100,
                dispose: 0,
                blend: 1,
            },
        ],
    );
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let document = ImageDocument::load(&path).unwrap();

    let frame = document.frame_image(1).unwrap();
    let bytes = frame.bgra();
    let pixel = |x: u32, y: u32| -> [u8; 4] {
        let offset = ((y * 4 + x) * 4) as usize;
        bytes[offset..offset + 4].try_into().unwrap()
    };
    // Outside the patch the red background is untouched (BGRA).
    assert_eq!(pixel(0, 0), [0, 0, 255, 255]);
    // Inside the patch green is blended over red.
    let blended = pixel(1, 1);
    assert_eq!(blended[3], 255);
    assert!((blended[0] as i32).abs() <= 2, "blue={}", blended[0]);
    assert!((blended[1] as i32 - 128).abs() <= 2, "green={}", blended[1]);
    assert!((blended[2] as i32 - 127).abs() <= 2, "red={}", blended[2]);
    let _ = fs::remove_file(path);
}

#[test]
fn maps_persisted_rotation_to_transform() {
    assert!(ImageTransform::for_rotation(0).is_none());
    assert!(matches!(
        ImageTransform::for_rotation(90),
        Some(ImageTransform::Rotate90)
    ));
    assert!(matches!(
        ImageTransform::for_rotation(180),
        Some(ImageTransform::Rotate180)
    ));
    assert!(matches!(
        ImageTransform::for_rotation(270),
        Some(ImageTransform::Rotate270)
    ));
    // Degrees wrap around the circle.
    assert!(matches!(
        ImageTransform::for_rotation(450),
        Some(ImageTransform::Rotate90)
    ));
    assert!(ImageTransform::for_rotation(360).is_none());
}

#[test]
fn crop_keeps_the_requested_pixels() {
    use_srgb_working_space();
    let path = temp_path("png");
    let mut image = ImageBuffer::from_pixel(6, 4, Rgba([0u8, 0, 0, 255]));
    for y in 1..3 {
        for x in 2..5 {
            image.put_pixel(x, y, Rgba([200, 10, 30, 255]));
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png).unwrap();
    let document =
        ImageDocument::load_from_bytes(&path, bytes.get_ref(), ColorSpaceMode::Disabled).unwrap();

    let cropped = document
        .cropped(CropArea {
            x: 2,
            y: 1,
            width: 3,
            height: 2,
        })
        .unwrap();
    assert_eq!((cropped.meta.width, cropped.meta.height), (3, 2));
    let rgba = cropped.frame_rgba(0).unwrap();
    assert_eq!(rgba.dimensions(), (3, 2));
    assert_eq!(rgba.get_pixel(0, 0), &Rgba([200, 10, 30, 255]));

    // Out-of-bounds areas are clamped to the image.
    let clamped = document
        .cropped(CropArea {
            x: 5,
            y: 3,
            width: 10,
            height: 10,
        })
        .unwrap();
    assert_eq!((clamped.meta.width, clamped.meta.height), (1, 1));
    let _ = fs::remove_file(path);
}

#[test]
fn rotated_documents_swap_dimensions() {
    let path = temp_path("png");
    let image = ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]));
    image.save(&path).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    let rotated = document.rotated(90).unwrap();
    assert_eq!((rotated.meta.width, rotated.meta.height), (3, 7));
    let _ = fs::remove_file(path);
}

#[test]
fn static_png_still_decodes_as_one_frame() {
    let path = temp_path("png");
    let buffer = image::ImageBuffer::from_pixel(3, 2, image::Rgba([1u8, 2, 3, 255]));
    image::DynamicImage::ImageRgba8(buffer).save(&path).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert!(!document.is_animated());
    assert_eq!(document.meta.frames, 1);
    let _ = fs::remove_file(path);
}

fn animated_gif_bytes(frames: usize) -> Vec<u8> {
    use image::{Delay, Frame, ImageBuffer, Rgba};

    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        let list: Vec<Frame> = (0..frames)
            .map(|index| {
                let color = [(index * 30) as u8, 40, 210, 255];
                Frame::from_parts(
                    ImageBuffer::from_pixel(4, 3, Rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                )
            })
            .collect();
        encoder.encode_frames(list).unwrap();
    }
    bytes
}

fn push_riff_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
}

#[test]
fn apng_parser_survives_truncated_and_mutated_input() {
    let bytes = apng_bytes(
        (4, 3),
        &[0, 1, 2].map(|index| ApngTestFrame {
            pixels: solid_rgba(4, 3, [index * 60, 10, 200, 255]),
            width: 4,
            height: 3,
            x: 0,
            y: 0,
            delay_ms: 100,
            dispose: 0,
            blend: 0,
        }),
    );

    for end in (0..=bytes.len()).step_by(19) {
        let _ = parse_apng(&bytes[..end]);
        let _ = is_apng(&bytes[..end]);
    }

    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..300 {
        let mut copy = bytes.clone();
        for _ in 0..3 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let index = (state as usize) % copy.len();
            copy[index] ^= ((state >> 33) as u8) | 1;
        }
        let _ = parse_apng(&copy);
    }
}

#[test]
fn gif_metadata_survives_truncated_and_mutated_input() {
    let bytes = animated_gif_bytes(4);
    for end in (0..=bytes.len()).step_by(11) {
        let _ = gif_animation_meta(&bytes[..end]);
    }
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    for _ in 0..300 {
        let mut copy = bytes.clone();
        for _ in 0..3 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let index = (state as usize) % copy.len();
            copy[index] ^= ((state >> 33) as u8) | 1;
        }
        let _ = gif_animation_meta(&copy);
    }
}

#[test]
fn gif_metadata_matches_the_decoded_timeline() {
    let bytes = animated_gif_bytes(5);
    let meta = gif_animation_meta(&bytes).expect("GIF metadata");
    assert_eq!(meta.frame_count, 5);
    assert_eq!(meta.delays, vec![100; 5]);
    assert_eq!((meta.width, meta.height), (4, 3));

    let path = temp_path("gif");
    fs::write(&path, &bytes).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert_eq!(document.delays, meta.delays);
    assert_eq!(document.meta.frames, meta.frame_count as u32);
    let _ = fs::remove_file(path);
}

#[test]
fn webp_metadata_reads_vp8x_and_anmf() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBP");

    let mut vp8x = vec![0u8; 10];
    vp8x[0] = 0x02; // animation flag
    vp8x[4..7].copy_from_slice(&9u32.to_le_bytes()[0..3]); // canvas 10x7
    vp8x[7..10].copy_from_slice(&6u32.to_le_bytes()[0..3]);
    push_riff_chunk(&mut bytes, b"VP8X", &vp8x);

    let mut anmf = vec![0u8; 16];
    anmf[12..15].copy_from_slice(&250u32.to_le_bytes()[0..3]);
    push_riff_chunk(&mut bytes, b"ANMF", &anmf);
    anmf[12..15].copy_from_slice(&0u32.to_le_bytes()[0..3]);
    push_riff_chunk(&mut bytes, b"ANMF", &anmf);

    let size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());

    let meta = webp_animation_meta(&bytes).expect("WebP metadata");
    assert_eq!((meta.width, meta.height), (10, 7));
    assert_eq!(meta.frame_count, 2);
    assert_eq!(meta.delays, vec![250, 100]);
}

#[test]
fn large_animations_are_decoded_lazily() {
    // Headless tests have no tagged window; compare raw sRGB pixels.
    use_srgb_working_space();
    let bytes = animated_gif_bytes(8);
    let path = temp_path("gif");
    fs::write(&path, &bytes).unwrap();

    // Default threshold: the whole animation fits, so it stays eager.
    let eager = ImageDocument::load(&path).unwrap();
    assert!(!eager.is_lazily_decoded());
    assert_eq!(eager.meta.frames, 8);

    // A one-byte threshold forces the lazy path.
    let lazy = ImageDocument::load_with_threshold(&path, ColorSpaceMode::Disabled, 1).unwrap();
    assert!(lazy.is_lazily_decoded());
    assert_eq!(lazy.meta.frames, 8);
    assert_eq!((lazy.meta.width, lazy.meta.height), (4, 3));
    assert_eq!(lazy.delays, vec![100; 8]);

    // The first frames are seeded, so rendering starts immediately (BGRA).
    let first = lazy.frame_image(0).expect("seeded first frame");
    let first_pixels = first.bgra();
    assert_eq!(&first_pixels[0..4], &[210, 40, 0, 255]);

    // Frame 7 lies beyond the seed window; the resample-safe lookup must
    // refuse to substitute the nearest decoded frame while it is scheduling
    // the real one. Check the seeded frame first and query frame 7 before
    // anything else requests it, so the background worker cannot race these
    // assertions.
    assert!(lazy.frame_image_if_ready(0).is_some());
    assert!(lazy.frame_image_if_ready(7).is_none());
    assert!(lazy.frame_image(7).is_some());

    // Frame 7 lies beyond the seed window; `frame_rgba` blocks until the
    // worker has decoded it (this is the Save Frame As / Copy path).
    let seventh = lazy.frame_rgba(7).expect("worker decoded frame 7");
    let pixel = seventh.get_pixel(0, 0);
    assert!((pixel[0] as i32 - 210).abs() <= 3, "red={}", pixel[0]);
    assert_eq!(pixel[1], 40);
    assert_eq!(pixel[2], 210);

    // The render path always has something to show while decoding.
    lazy.prefetch_frame(6);
    assert!(lazy.frame_image(6).is_some());
    assert!(
        lazy.frame_png_bytes(7).is_some(),
        "Save Frame As encodes a lazy frame"
    );

    // Seeking backwards restarts the decoder from frame 0.
    let restart = lazy.frame_rgba(0).expect("worker restarted at frame 0");
    assert_eq!(restart.get_pixel(0, 0)[1], 40);

    // Rotating a lazy animation keeps it lazy and swaps the dimensions.
    let rotated = lazy.rotated(90).unwrap();
    assert!(rotated.is_lazily_decoded());
    assert_eq!((rotated.meta.width, rotated.meta.height), (3, 4));
    assert!(rotated.frame_image(2).is_some());
    // Frames decoded *after* the rotation are transformed by the worker.
    let rotated_seventh = rotated.frame_rgba(7).expect("rotated frame 7");
    assert_eq!(rotated_seventh.dimensions(), (3, 4));

    let _ = fs::remove_file(path);
}

#[test]
fn large_apngs_are_decoded_lazily() {
    let mut list = Vec::new();
    for index in 0..8u8 {
        list.push(ApngTestFrame {
            pixels: solid_rgba(4, 3, [index * 20, 10, 200, 255]),
            width: 4,
            height: 3,
            x: 0,
            y: 0,
            delay_ms: 100,
            dispose: 0,
            blend: 0,
        });
    }
    let apng = apng_bytes((4, 3), &list);
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();

    let lazy = ImageDocument::load_with_threshold(&path, ColorSpaceMode::Disabled, 1).unwrap();
    assert!(lazy.is_lazily_decoded());
    assert_eq!(lazy.meta.frames, 8);
    assert_eq!(lazy.delays, vec![100; 8]);

    // Readiness drives the buffering indicator: the seeded window is
    // ready, later frames are not until the worker decodes them.
    assert!(lazy.frame_ready(0));
    assert!(!lazy.frame_ready(7));

    // Seeded first frame is BGRA (RGBA [0,10,200] -> [200,10,0]).
    let first = lazy.frame_image(0).unwrap();
    assert_eq!(&first.bgra()[0..4], &[200, 10, 0, 255]);

    // Frame 7 is composed by the worker.
    let seventh = lazy.frame_rgba(7).unwrap();
    assert!(lazy.frame_ready(7));
    let pixel = seventh.get_pixel(0, 0);
    assert_eq!((pixel[0], pixel[1], pixel[2]), (140, 10, 200));

    // Rotation keeps laziness and transforms worker-decoded frames.
    let rotated = lazy.rotated(90).unwrap();
    assert!(rotated.is_lazily_decoded());
    assert_eq!((rotated.meta.width, rotated.meta.height), (3, 4));
    let rotated_seventh = rotated.frame_rgba(7).unwrap();
    assert_eq!(rotated_seventh.dimensions(), (3, 4));

    let _ = fs::remove_file(path);
}

/// Encode a solid RGBA PNG and return just its IDAT payload.
fn png_idat(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let buffer = image::ImageBuffer::from_pixel(width, height, image::Rgba(color));
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(buffer)
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    let mut idat = Vec::new();
    for chunk in png_chunks(&png).unwrap() {
        if &chunk.kind == b"IDAT" {
            idat.extend_from_slice(chunk.data);
        }
    }
    idat
}

fn apng_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6;
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    out
}

fn apng_control(index: u32, width: u32, height: u32, x: u32, y: u32) -> Vec<u8> {
    let mut control = Vec::new();
    control.extend_from_slice(&index.to_be_bytes());
    control.extend_from_slice(&width.to_be_bytes());
    control.extend_from_slice(&height.to_be_bytes());
    control.extend_from_slice(&x.to_be_bytes());
    control.extend_from_slice(&y.to_be_bytes());
    control.extend_from_slice(&100u16.to_be_bytes());
    control.extend_from_slice(&1000u16.to_be_bytes());
    control.push(0);
    control.push(0);
    control
}

#[test]
fn rejects_apng_frame_outside_the_canvas() {
    let apng = apng_bytes(
        (4, 3),
        &[ApngTestFrame {
            pixels: solid_rgba(4, 3, [1, 2, 3, 255]),
            width: 4,
            height: 3,
            x: 2,
            y: 0,
            delay_ms: 100,
            dispose: 0,
            blend: 0,
        }],
    );
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let error = match ImageDocument::load(&path) {
        Ok(_) => panic!("out-of-canvas frame must be rejected"),
        Err(error) => error,
    };
    // The `png` crate rejects out-of-bounds APNG subframes before our own
    // validation runs; either message is an acceptable rejection.
    assert!(
        error.to_string().contains("outside the canvas")
            || error.to_string().contains("out-of-bounds"),
        "{error}"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn rejects_truncated_apng() {
    let mut apng = apng_bytes(
        (4, 3),
        &[
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
        ],
    );
    // Cut into the second frame's compressed data, not just the IEND tail.
    apng.truncate(apng.len() / 2);
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    assert!(ImageDocument::load(&path).is_err());
    let _ = fs::remove_file(path);
}

#[test]
fn rejects_apng_without_pixel_data() {
    let mut apng = apng_header(4, 3);
    let mut actl = [0u8; 8];
    actl[0..4].copy_from_slice(&1u32.to_be_bytes());
    push_png_chunk(&mut apng, b"acTL", &actl);
    push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
    push_png_chunk(&mut apng, b"IEND", &[]);
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let error = match ImageDocument::load(&path) {
        Ok(_) => panic!("APNG without pixel data must be rejected"),
        Err(error) => error,
    };
    assert!(!error.to_string().is_empty());
    let _ = fs::remove_file(path);
}

#[test]
fn rejects_short_fdat_payload() {
    let mut apng = apng_header(4, 3);
    let mut actl = [0u8; 8];
    actl[0..4].copy_from_slice(&2u32.to_be_bytes());
    push_png_chunk(&mut apng, b"acTL", &actl);
    push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
    push_png_chunk(&mut apng, b"IDAT", &png_idat(4, 3, [255, 0, 0, 255]));
    push_png_chunk(&mut apng, b"fcTL", &apng_control(1, 4, 3, 0, 0));
    // fdAT must carry a 4-byte sequence number before its payload.
    push_png_chunk(&mut apng, b"fdAT", &[0, 0]);
    push_png_chunk(&mut apng, b"IEND", &[]);
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let error = match ImageDocument::load(&path) {
        Ok(_) => panic!("short fdAT must be rejected"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("truncated fdAT"), "{error}");
    let _ = fs::remove_file(path);
}

#[test]
fn accepts_idat_split_into_multiple_chunks() {
    use_srgb_working_space();
    let idat = png_idat(4, 3, [10, 20, 30, 255]);
    let (first, second) = idat.split_at(idat.len() / 2);
    let mut apng = apng_header(4, 3);
    let mut actl = [0u8; 8];
    actl[0..4].copy_from_slice(&1u32.to_be_bytes());
    push_png_chunk(&mut apng, b"acTL", &actl);
    push_png_chunk(&mut apng, b"fcTL", &apng_control(0, 4, 3, 0, 0));
    push_png_chunk(&mut apng, b"IDAT", first);
    push_png_chunk(&mut apng, b"IDAT", second);
    push_png_chunk(&mut apng, b"IEND", &[]);

    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert_eq!(document.meta.frames, 1);
    let frame = document.frame_image(0).unwrap();
    assert_eq!(&frame.bgra()[0..4], &[30, 20, 10, 255]);
    let _ = fs::remove_file(path);
}

#[test]
fn reports_broken_images() {
    let path = temp_path("png");
    fs::write(&path, b"this is not an image").unwrap();
    assert!(ImageMeta::read(&path).is_err());
    assert!(ImageDocument::load(&path).is_err());
    let _ = fs::remove_file(path);
}

#[test]
fn decodes_svg_to_a_render_image() {
    let path = temp_path("svg");
    fs::write(
        &path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="red"/></svg>"#,
    )
    .unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert_eq!((document.meta.width, document.meta.height), (64, 32));
    assert_eq!(document.meta.frames, 1);
    let render = document.first_render().unwrap();
    assert!(render.size().0 > 0);
    // The red rect must come back as straight BGRA red, guarding the
    // premultiplied-RGBA -> BGRA conversion in the SVG rasterizer.
    let bytes = render.bgra();
    assert_eq!(&bytes[..4], &[0, 0, 255, 255]);
    let _ = fs::remove_file(path);
}

#[test]
fn svg_viewer_load_starts_at_display_proxy_and_upgrades_to_the_full_raster() {
    let path = temp_path("svg");
    fs::write(
        &path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="red"/></svg>"#,
    )
    .unwrap();
    let document = ImageDocument::load(&path).unwrap();
    // The viewer opens with a 1024 px display raster (16x the 64 px source)
    // instead of rendering the 4096 px target up front.
    let (width, height) = document.first_render().unwrap().size();
    assert_eq!((width, height), (1024, 512));
    assert!(document.is_proxy());
    assert!((document.proxy_scale() - 16.0).abs() < f32::EPSILON);
    assert!(!document.needs_full_resolution(8.0, 2.0));
    assert!(document.needs_full_resolution(10.0, 2.0));

    let full = document
        .full_resolution(ImageOrientation::default())
        .unwrap();
    assert!(!full.is_proxy());
    // The 32x upscale cap keeps the full raster at 2048x1024.
    let (width, height) = full.first_render().unwrap().size();
    assert_eq!((width, height), (2048, 1024));
    assert!((full.proxy_scale() - 32.0).abs() < f32::EPSILON);
    let _ = fs::remove_file(path);
}

#[test]
fn tiny_svg_proxy_already_reaches_the_full_raster() {
    let path = temp_path("svg");
    fs::write(
        &path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>"#,
    )
    .unwrap();
    // 8 px upscaled by the 32x cap is 256 px: the display proxy already is
    // the full raster, so there is nothing for an upgrade to add.
    let document = ImageDocument::load(&path).unwrap();
    assert_eq!(document.first_render().unwrap().size(), (256, 256));
    assert!(!document.is_proxy());
    assert!(!document.needs_full_resolution(64.0, 2.0));
    let _ = fs::remove_file(path);
}

#[test]
#[ignore = "manual perf probe"]
fn bench_svg_proxy_vs_full_raster() {
    use std::time::Instant;
    let mut svg = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512"><rect width="512" height="512" fill="#f4f1ea"/>"##,
    );
    for index in 0..1_500 {
        let x = (index * 37) % 480;
        let y = (index * 53) % 480;
        let radius = 6 + (index % 45);
        let hue = (index * 53) % 360;
        svg.push_str(&format!(
            r##"<circle cx="{x}" cy="{y}" r="{radius}" fill="hsl({hue}, 70%, 55%)" fill-opacity="0.55" stroke="#1b1b1f" stroke-width="0.6"/>"##
        ));
    }
    svg.push_str(
        r##"<text x="30" y="490" font-family="sans-serif" font-size="28" fill="#111">SVG stress fixture 512</text></svg>"##,
    );
    let path = temp_path("svg");
    fs::write(&path, &svg).unwrap();

    let mut proxy_times = Vec::new();
    let mut proxy = None;
    for _ in 0..5 {
        let started = Instant::now();
        let document = ImageDocument::load(&path).unwrap();
        proxy_times.push(started.elapsed());
        proxy = Some(document);
    }
    let proxy = proxy.unwrap();
    let mut full_times = Vec::new();
    let mut full = None;
    for _ in 0..5 {
        let started = Instant::now();
        let document = ImageDocument::load_full(&path, ColorSpaceMode::Disabled).unwrap();
        full_times.push(started.elapsed());
        full = Some(document);
    }
    let full = full.unwrap();
    proxy_times.sort();
    full_times.sort();
    let proxy_mib = proxy.memory_estimate() as f64 / (1024.0 * 1024.0);
    let full_mib = full.memory_estimate() as f64 / (1024.0 * 1024.0);
    let proxy_size = proxy.first_render().unwrap().size();
    let full_size = full.first_render().unwrap().size();
    println!("SVG 512x512 (1500 circles + text):");
    println!(
        "  viewer load (1024 px proxy): {:?}  raster {}x{}  {:.1} MiB  is_proxy={} proxy_scale={:.1}",
        proxy_times[2],
        proxy_size.0,
        proxy_size.1,
        proxy_mib,
        proxy.is_proxy(),
        proxy.proxy_scale()
    );
    println!(
        "  load_full (4096 px target):  {:?}  raster {}x{}  {:.1} MiB  is_proxy={} proxy_scale={:.1}",
        full_times[2],
        full_size.0,
        full_size.1,
        full_mib,
        full.is_proxy(),
        full.proxy_scale()
    );
    println!(
        "  first-frame speedup {:.1}x, memory {:.1}x lower",
        full_times[2].as_secs_f64() / proxy_times[2].as_secs_f64(),
        full_mib / proxy_mib
    );
    for (zoom, pixel_ratio) in [(1.0f32, 1.0f32), (2.0, 1.0), (2.3, 1.0), (1.0, 2.0)] {
        println!(
            "  needs_full_resolution(zoom={zoom}, pixel_ratio={pixel_ratio}) = {}",
            proxy.needs_full_resolution(zoom, pixel_ratio)
        );
    }
    let _ = fs::remove_file(path);
}

#[test]
fn decodes_the_bundled_demo_jpeg() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg");
    let document = ImageDocument::load(&path).unwrap();
    assert!(document.meta.width > 0);
    assert!(document.meta.height > 0);
    assert_eq!(document.frame_count(), None);
}

#[test]
fn parses_svg_dimensions() {
    let path = temp_path("svg");
    fs::write(
        &path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"></svg>"#,
    )
    .unwrap();
    let meta = ImageMeta::read(&path).unwrap();
    assert_eq!((meta.width, meta.height), (120, 80));
    assert!(meta.is_svg);
    let _ = fs::remove_file(path);
}

#[test]
fn huge_svg_scales_down_to_the_requested_longest_side() {
    let bytes = br#"<svg xmlns="http://www.w3.org/2000/svg" width="5000" height="5000"><rect width="5000" height="5000" fill="red"/></svg>"#;
    let frame = super::svg::decode_svg_scaled(bytes, 10.0).expect("SVG should rasterize");
    assert_eq!(
        frame.dimensions(),
        (10, 10),
        "a large SVG must shrink to the requested target instead of being clamped to 1%"
    );
}

#[test]
fn color_mode_maps_setting_values() {
    assert_eq!(ColorSpaceMode::from_setting(0), ColorSpaceMode::Disabled);
    assert_eq!(ColorSpaceMode::from_setting(1), ColorSpaceMode::AutoDetect);
    assert_eq!(ColorSpaceMode::from_setting(2), ColorSpaceMode::Srgb);
    assert_eq!(ColorSpaceMode::from_setting(3), ColorSpaceMode::DisplayP3);
    assert_eq!(ColorSpaceMode::from_setting(99), ColorSpaceMode::Disabled);
}

#[test]
fn working_profile_resolves_on_every_platform() {
    // Regression guard: this used to resolve to `None` off macOS, which made
    // `resolve_color_pipeline` return no steps and silently ignored every
    // embedded ICC profile on Windows and Linux.
    assert!(
        super::color::working_pipeline_profile().is_some(),
        "the working-space profile must resolve, or ICC conversion disappears"
    );
}

#[test]
fn pipeline_converts_linear_pixels_to_srgb() {
    // Built from ICC bytes rather than a CMS builder API, so the test also
    // covers `moxcms` parsing the v2 matrix/TRC profile this app writes.
    let source = super::color::profile_from_icc(&linear_srgb_icc())
        .expect("the hand-built linear profile must parse");
    let steps = vec![(source, super::color::srgb_profile())];

    let mut frames =
        vec![DecodedFrame::from_rgba(1, 1, vec![128, 128, 128, 255]).expect("valid RGBA buffer")];
    apply_color_pipeline_decoded(&mut frames, &steps);

    // Linear 0.5 encodes to ~0.735 in sRGB (~187/255). Assert a band instead
    // of an exact pixel so the test survives intent/rounding differences.
    let bgra = frames[0].bgra_mut();
    assert!(
        (165..=205).contains(&bgra[2]),
        "linear mid-gray should brighten, got R={}",
        bgra[2]
    );
}

/// The built-in sRGB profile must be recognised as sRGB, or every load would
/// pay for an identity transform and every save would think the file needs a
/// second decode.
#[test]
fn builtin_srgb_profile_is_recognised_as_srgb() {
    let icc = moxcms::ColorProfile::new_srgb()
        .encode()
        .expect("the built-in sRGB profile must serialise");
    assert!(
        super::color::profile_from_icc(&icc).is_some(),
        "moxcms must parse its own encoded profile"
    );
    assert!(
        super::is_srgb_profile(&icc),
        "the built-in sRGB profile must classify as sRGB"
    );
}

/// A wide-gamut profile must not be mistaken for sRGB: it is the transform
/// source for Adobe RGB / ProPhoto files. ProPhoto is used for the pixel check
/// because its gamma 1.8 curve moves mid-gray by ~19 steps, while Adobe RGB's
/// gamma 2.2 is close enough to sRGB to differ by one step at 128.
#[test]
fn wide_gamut_profiles_are_not_srgb_and_change_pixels() {
    let adobe = moxcms::ColorProfile::new_adobe_rgb()
        .encode()
        .expect("the built-in Adobe RGB profile must serialise");
    assert!(!super::is_srgb_profile(&adobe));

    let icc = moxcms::ColorProfile::new_pro_photo_rgb()
        .encode()
        .expect("the built-in ProPhoto profile must serialise");
    assert!(!super::is_srgb_profile(&icc));
    let steps = vec![(
        super::color::profile_from_icc(&icc).expect("ProPhoto must parse"),
        super::color::srgb_profile(),
    )];
    let mut frames = vec![
        DecodedFrame::from_rgba(2, 1, vec![128, 128, 128, 40, 255, 0, 0, 128])
            .expect("valid RGBA buffer"),
    ];
    apply_color_pipeline_decoded(&mut frames, &steps);

    let bgra = frames[0].bgra_mut();
    // ProPhoto's gamma 1.8 lifts mid-gray well beyond rounding.
    assert!(
        (bgra[2] as i32 - 128).abs() >= 10,
        "ProPhoto mid-gray must be converted, got R={}",
        bgra[2]
    );
    assert_eq!(
        [bgra[0], bgra[1], bgra[2]],
        [bgra[2], bgra[2], bgra[2]],
        "neutral gray must stay neutral through the R/B swap"
    );
    // A pure red must come back red in BGRA order; a missed swap would put the
    // red byte in the blue channel and leave the pixel looking blue.
    assert!(
        bgra[6] > 200 && bgra[4] < 40,
        "pure red must stay red, got B,G,R = {:?}",
        &bgra[4..7]
    );
    // Alpha survives the round trip through moxcms' RGBA layout.
    assert_eq!(bgra[3], 40);
    assert_eq!(bgra[7], 128);
}

/// Buffers above the parallel threshold are chunked across threads; the chunk
/// boundaries must not corrupt pixels or shift the channels.
#[test]
fn parallel_chunks_keep_pixels_and_alpha_intact() {
    let icc = moxcms::ColorProfile::new_pro_photo_rgb()
        .encode()
        .expect("the built-in ProPhoto profile must serialise");
    let steps = vec![(
        super::color::profile_from_icc(&icc).expect("ProPhoto must parse"),
        super::color::srgb_profile(),
    )];

    // 2 MiB is the parallel threshold; go past it with whole pixels.
    const PIXELS: usize = 600_000;
    let mut rgba = Vec::with_capacity(PIXELS * 4);
    for index in 0..PIXELS {
        let alpha = (index % 256) as u8;
        rgba.extend_from_slice(&[200, 120, 60, alpha]);
    }
    let mut frames =
        vec![DecodedFrame::from_rgba(PIXELS as u32, 1, rgba).expect("valid RGBA buffer")];
    apply_color_pipeline_decoded(&mut frames, &steps);

    let bgra = frames[0].bgra_mut();
    let first = [bgra[0], bgra[1], bgra[2]];
    // The conversion must actually happen: an empty chain would also be
    // uniform and keep alpha, so pin the source color against the result.
    assert_ne!(
        [first[2], first[1], first[0]],
        [200, 120, 60],
        "the pipeline must convert, not pass pixels through"
    );
    let pixels = bgra.as_chunks::<4>().0;
    for pixel in pixels {
        assert_eq!(
            [pixel[0], pixel[1], pixel[2]],
            first,
            "every pixel starts from the same source color"
        );
    }
    for (index, pixel) in pixels.iter().enumerate() {
        assert_eq!(
            pixel[3],
            (index % 256) as u8,
            "alpha must survive conversion at pixel {index}"
        );
    }
}

/// Display P3 conversion is exercised without the platform working space:
/// sRGB red must move towards P3's wider red primary (green and blue rise from
/// zero) and a neutral gray must stay neutral; converting back must return the
/// original values within rounding.
#[test]
fn srgb_and_display_p3_round_trip() {
    let srgb = super::color::profile_from_icc(
        &moxcms::ColorProfile::new_srgb()
            .encode()
            .expect("sRGB must encode"),
    )
    .expect("sRGB must parse");
    let p3 = super::color::profile_from_icc(
        &moxcms::ColorProfile::new_display_p3()
            .encode()
            .expect("Display P3 must encode"),
    )
    .expect("Display P3 must parse");

    let mut frames = vec![
        DecodedFrame::from_rgba(2, 1, vec![255, 0, 0, 255, 128, 128, 128, 255])
            .expect("valid RGBA buffer"),
    ];
    apply_color_pipeline_decoded(&mut frames, &[(srgb.clone(), p3.clone())]);
    let bgra = frames[0].bgra_mut();
    assert!(bgra[2] > 200, "sRGB red stays red in P3, got R={}", bgra[2]);
    assert!(
        bgra[1] > 10 && bgra[0] > 5,
        "P3 needs green/blue to describe an sRGB red, got B,G,R={:?}",
        &bgra[..3]
    );
    assert!(
        (bgra[6] as i32 - 128).abs() <= 1,
        "neutral gray must stay neutral, got R={}",
        bgra[6]
    );

    apply_color_pipeline_decoded(&mut frames, &[(p3, srgb)]);
    let bgra = frames[0].bgra_mut();
    assert!(
        (bgra[2] as i32 - 255).abs() <= 2 && bgra[1] <= 2 && bgra[0] <= 2,
        "the round trip must return sRGB red, got B,G,R={:?}",
        &bgra[..3]
    );
}

/// An RGB profile without tone curves parses, but no matrix/TRC transform can
/// be built from it. Loading must degrade to "untagged" instead of failing the
/// whole image, which is what the strict path used to do.
#[test]
fn profiles_that_cannot_build_a_transform_still_open() {
    let icc = matrix_srgb_icc(false);
    let source = super::color::profile_from_icc(&icc).expect("the profile still parses");
    let steps = vec![(source, super::color::srgb_profile())];
    assert!(
        super::color::ColorPipeline::new(&steps).is_err(),
        "a profile without TRC must not build a transform, or this test proves nothing"
    );

    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([128u8, 128, 128, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(icc),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    let document = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect)
        .expect("an unbuildable profile must not fail the load");
    let pixel = document.frame_image(0).expect("one frame").bgra()[2];
    let _ = fs::remove_file(path);

    assert_eq!(
        pixel, 128,
        "an unbuildable profile must leave pixels untouched"
    );
    assert!(
        document.meta.color_profile_unapplied,
        "File Info must know the profile was not applied"
    );
}

/// Hand-built ICC v2 matrix/TRC profile: sRGB primaries with a linear (gamma
/// 1.0) tone curve. Used to prove the reader honours an embedded profile
/// without shipping a binary fixture.
fn linear_srgb_icc() -> Vec<u8> {
    matrix_srgb_icc(true)
}

/// The same profile with the tone curves optionally dropped, so it parses but
/// cannot be turned into a transform.
fn matrix_srgb_icc(include_trc: bool) -> Vec<u8> {
    fn fixed(value: f32) -> [u8; 4] {
        ((value * 65_536.0).round() as i32).to_be_bytes()
    }
    fn xyz_tag(x: f32, y: f32, z: f32) -> Vec<u8> {
        let mut tag = b"XYZ \0\0\0\0".to_vec();
        tag.extend_from_slice(&fixed(x));
        tag.extend_from_slice(&fixed(y));
        tag.extend_from_slice(&fixed(z));
        tag
    }
    fn gamma_tag() -> Vec<u8> {
        // A single u8Fixed8 entry is the ICC shorthand for a pure gamma curve.
        let mut tag = b"curv\0\0\0\0".to_vec();
        tag.extend_from_slice(&1u32.to_be_bytes());
        tag.extend_from_slice(&0x0100u16.to_be_bytes());
        tag
    }

    let mut tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"wtpt", xyz_tag(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz_tag(0.4360, 0.2225, 0.0139)),
        (b"gXYZ", xyz_tag(0.3851, 0.7169, 0.0971)),
        (b"bXYZ", xyz_tag(0.1431, 0.0606, 0.7141)),
    ];
    if include_trc {
        tags.extend([
            (b"rTRC", gamma_tag()),
            (b"gTRC", gamma_tag()),
            (b"bTRC", gamma_tag()),
        ]);
    }

    let table = 128 + 4 + tags.len() * 12;
    let mut entries = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    for (signature, data) in &tags {
        entries.extend_from_slice(*signature);
        entries.extend_from_slice(&((table + body.len()) as u32).to_be_bytes());
        entries.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(data);
        while !body.len().is_multiple_of(4) {
            body.push(0);
        }
    }

    let size = table + body.len();
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&(size as u32).to_be_bytes());
    icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"RGB ");
    icc[20..24].copy_from_slice(b"XYZ ");
    // Profile creation date: 2024-01-01 00:00:00.
    for (index, value) in [2024u16, 1, 1, 0, 0, 0].into_iter().enumerate() {
        let at = 24 + index * 2;
        icc[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }
    icc[36..40].copy_from_slice(b"acsp");
    icc[68..72].copy_from_slice(&fixed(0.9642));
    icc[72..76].copy_from_slice(&fixed(1.0));
    icc[76..80].copy_from_slice(&fixed(0.8249));
    icc.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    icc.extend_from_slice(&entries);
    icc.extend_from_slice(&body);
    icc
}

#[test]
fn embedded_linear_icc_is_applied_when_a_file_is_loaded() {
    let icc = linear_srgb_icc();
    assert!(
        super::color::profile_from_icc(&icc).is_some(),
        "the hand-built profile must parse, or the test proves nothing"
    );

    // Mid-gray encodes to 128 in a linear profile but ~187 in sRGB, so a
    // correct conversion is unmistakable.
    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([128u8, 128, 128, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(icc),
            ..Default::default()
        },
    )
    .expect("PNG should encode");

    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();
    let document = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect).unwrap();
    let frame = document.frame_image(0).expect("one frame");
    let red = frame.bgra()[2];
    let _ = fs::remove_file(path);

    assert!(
        (165..=205).contains(&red),
        "an embedded linear profile must be converted on load, got R={red}"
    );
}

#[test]
fn disabled_mode_ignores_the_embedded_profile() {
    let icc = linear_srgb_icc();
    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([128u8, 128, 128, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(icc),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    let ignored = ImageDocument::load_with(&path, ColorSpaceMode::Disabled).unwrap();
    let ignored = ignored.frame_image(0).expect("one frame").bgra()[2];
    let converted = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect).unwrap();
    let converted = converted.frame_image(0).expect("one frame").bgra()[2];
    let _ = fs::remove_file(path);

    // Neutral gray keeps its encoded value when converted into the working
    // space (both profiles share the sRGB transfer curve), so the ignored
    // profile must leave the byte at 128 while auto-detect lifts it to ~187.
    assert!(
        (120..=136).contains(&ignored),
        "Disabled must ignore the profile, got R={ignored}"
    );
    assert!(
        (165..=205).contains(&converted),
        "Auto-detect must still apply the profile, got R={converted}"
    );
    assert!(
        converted > ignored + 20,
        "the two modes must not be interchangeable (ignored={ignored}, converted={converted})"
    );
}

#[test]
fn unreadable_icc_degrades_to_untagged_instead_of_failing_the_load() {
    let mut icc = linear_srgb_icc();
    // The CMS needs the tag table at offset 128; truncating keeps a
    // valid-looking "RGB " header while making the profile impossible to parse.
    icc.truncate(64);
    assert!(super::is_rgb_profile(&icc));
    assert!(super::color::profile_from_icc(&icc).is_none());

    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([90u8, 90, 90, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(icc),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    let document = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect)
        .expect("a corrupt profile must not make the image unopenable");
    let pixel = document.frame_image(0).expect("one frame").bgra()[2];
    let ignored = ImageDocument::load_with(&path, ColorSpaceMode::Disabled)
        .expect("Disabled still opens the file");
    let _ = fs::remove_file(path);

    assert_eq!(
        pixel, 90,
        "an unreadable profile must be treated as untagged"
    );
    assert!(
        document.meta.color_profile_unapplied,
        "File Info must flag a profile that could not be parsed"
    );
    assert_eq!(
        document.meta.photo.color_profile, None,
        "a corrupt profile must not be reported as sRGB"
    );
    assert!(
        !ignored.meta.color_profile_unapplied,
        "Disabled ignores the profile on purpose, not as a degradation"
    );
}

#[test]
fn source_space_load_keeps_the_original_encoding() {
    let icc = linear_srgb_icc();
    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([128u8, 128, 128, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(icc.clone()),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    // The header probe reports the profile without decoding pixels.
    assert_eq!(
        super::embedded_profile(&path).as_deref(),
        Some(icc.as_slice())
    );
    assert!(super::is_rgb_profile(&icc));
    assert!(!super::is_srgb_profile(&icc));

    // The viewer converts into the working space (sRGB here)...
    let displayed = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect).unwrap();
    assert!(
        displayed.frame_image(0).expect("one frame").bgra()[2] > 165,
        "the display document must be converted"
    );

    // ...while a save-in-place decode keeps the encoded value, so rewriting the
    // file with its own profile does not change what the pixels mean.
    let source = ImageDocument::load_source_space(&path).unwrap();
    assert_eq!(source.frame_image(0).expect("one frame").bgra()[2], 128);
    let area = CropArea {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let cropped = source.cropped(area).unwrap();
    assert_eq!(
        cropped.frame_rgba(0).unwrap().get_pixel(0, 0).0,
        [128, 128, 128, 255]
    );

    let _ = fs::remove_file(path);
}

#[test]
fn untagged_files_report_no_embedded_profile() {
    let path = temp_path("png");
    image::RgbaImage::from_pixel(1, 1, Rgba([1u8, 2, 3, 255]))
        .save(&path)
        .unwrap();
    assert!(super::embedded_profile(&path).is_none());
    let _ = fs::remove_file(path);
}

#[test]
fn gray_profiles_are_not_rgb_profiles() {
    let mut gray = vec![0u8; 32];
    gray[16..20].copy_from_slice(b"GRAY");
    assert!(!super::is_rgb_profile(&gray));
    assert!(!super::is_rgb_profile(b"short"));
}

#[test]
fn source_space_is_preserved_for_rgb_and_untagged_files() {
    assert!(
        super::can_preserve_source_space(None),
        "untagged bytes are still the source values"
    );
    let mut rgb = vec![0u8; 132];
    rgb[0..4].copy_from_slice(&132u32.to_be_bytes());
    rgb[16..20].copy_from_slice(b"RGB ");
    assert!(super::can_preserve_source_space(Some(&rgb)));
    for space in [b"GRAY", b"CMYK"] {
        let mut other = rgb.clone();
        other[16..20].copy_from_slice(space);
        assert!(
            !super::can_preserve_source_space(Some(&other)),
            "{space:?} is decoded into RGB, so its profile no longer applies"
        );
    }
}

#[test]
fn source_redecode_policy_follows_the_profile_and_working_space() {
    // Grayscale/CMYK profiles cannot describe the RGB bytes a decode produced.
    let mut gray = vec![0u8; 132];
    gray[0..4].copy_from_slice(&132u32.to_be_bytes());
    gray[16..20].copy_from_slice(b"GRAY");
    for working_is_srgb in [true, false] {
        assert!(
            !super::load::source_redecode_worthwhile(Some(&gray), working_is_srgb),
            "a non-RGB profile must never be re-encoded as RGB"
        );
    }

    // An sRGB/untagged source is already in the working space on
    // Windows/Linux, so a second decode would only cost time; on macOS the
    // working space is P3 and the extra decode is what keeps sRGB values.
    assert!(
        !super::load::source_redecode_worthwhile(None, true),
        "an untagged file needs no second decode when the working space is sRGB"
    );
    assert!(
        super::load::source_redecode_worthwhile(None, false),
        "a P3 working space must re-decode untagged files to keep their values"
    );
}

#[test]
fn non_rgb_profiles_do_not_enter_the_pipeline() {
    // Only the header is needed: the RGB guard runs before the CMS parses the
    // profile, so this pins the decision regardless of what the rest contains.
    for space in [b"GRAY", b"CMYK"] {
        let mut icc = vec![0u8; 132];
        icc[0..4].copy_from_slice(&132u32.to_be_bytes());
        icc[16..20].copy_from_slice(space);
        icc[20..24].copy_from_slice(b"XYZ ");
        icc[36..40].copy_from_slice(b"acsp");
        assert!(!super::is_rgb_profile(&icc));

        let steps = super::color::resolve_color_pipeline(Some(&icc), ColorSpaceMode::AutoDetect)
            .expect("a non-RGB profile must not fail the load");
        assert!(
            steps.is_empty(),
            "{space:?} must not produce a BGRA8 transform"
        );

        let mut frame = Frame::new(ImageBuffer::from_pixel(1, 1, Rgba([90u8, 90, 90, 255])));
        apply_color_conversion(
            std::slice::from_mut(&mut frame),
            Some(&icc),
            &ColorProfile::srgb(),
        )
        .expect("a non-RGB profile must not fail the conversion");
        assert_eq!(
            frame.buffer().get_pixel(0, 0).0,
            [90, 90, 90, 255],
            "{space:?} must leave the pixels untouched"
        );
    }
}

#[test]
fn gray_tagged_png_loads_with_untouched_pixels() {
    // A Gray profile cannot drive an RGBA transform; before the guard this
    // path failed the whole load (`could not create the ICC transform`) or,
    // once the CMS accepted it, read the buffer as GrayA and shifted every
    // pixel. The profile only needs a valid header here: the RGB check runs
    // before the CMS parses it.
    let mut gray = vec![0u8; 132];
    gray[0..4].copy_from_slice(&132u32.to_be_bytes());
    gray[16..20].copy_from_slice(b"GRAY");
    gray[20..24].copy_from_slice(b"XYZ ");
    gray[36..40].copy_from_slice(b"acsp");

    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([90u8, 90, 90, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(gray),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    let document = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect)
        .expect("a gray-tagged PNG must still open");
    let frame = document.frame_image(0).expect("one frame");
    let pixel = frame.bgra();
    let _ = fs::remove_file(path);

    assert_eq!(
        [pixel[2], pixel[1], pixel[0], pixel[3]],
        [90, 90, 90, 255],
        "a gray profile must leave the decoded pixels untouched"
    );
}

#[test]
fn gray_icc_tone_curve_is_applied_on_load() {
    // A Gray Gamma 2.2 profile is not the sRGB curve: 20 encodes to ~10 in
    // sRGB, while treating the file as untagged would leave it at 20.
    fn gray_icc(gamma: f32) -> Vec<u8> {
        fn fixed(value: f32) -> [u8; 4] {
            ((value * 65536.0).round() as i32).to_be_bytes()
        }
        let mut tag = b"curv\0\0\0\0".to_vec();
        tag.extend_from_slice(&1u32.to_be_bytes());
        tag.extend_from_slice(&((gamma * 256.0).round() as u16).to_be_bytes());

        let table = 128 + 4 + 12;
        let size = table + tag.len();
        let mut icc = vec![0u8; table];
        icc[0..4].copy_from_slice(&(size as u32).to_be_bytes());
        icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
        icc[12..16].copy_from_slice(b"mntr");
        icc[16..20].copy_from_slice(b"GRAY");
        icc[20..24].copy_from_slice(b"XYZ ");
        icc[36..40].copy_from_slice(b"acsp");
        icc[68..72].copy_from_slice(&fixed(0.9642));
        icc[72..76].copy_from_slice(&fixed(1.0));
        icc[76..80].copy_from_slice(&fixed(0.8249));
        icc[128..132].copy_from_slice(&1u32.to_be_bytes());
        icc[132..136].copy_from_slice(b"kTRC");
        icc[136..140].copy_from_slice(&(table as u32).to_be_bytes());
        icc[140..144].copy_from_slice(&(tag.len() as u32).to_be_bytes());
        icc.extend_from_slice(&tag);
        icc
    }

    let rgba = image::RgbaImage::from_pixel(2, 2, Rgba([20u8, 20, 20, 255]));
    let bytes = crate::exporter::encode_rgba(
        &rgba,
        crate::exporter::ExportOptions {
            format: ImageFormat::Png,
            icc: Some(gray_icc(2.2)),
            ..Default::default()
        },
    )
    .expect("PNG should encode");
    let path = temp_path("png");
    fs::write(&path, &bytes).unwrap();

    let document = ImageDocument::load_with(&path, ColorSpaceMode::AutoDetect).unwrap();
    let frame = document.frame_image(0).expect("one frame");
    let pixel = frame.bgra();
    let ignored = ImageDocument::load_with(&path, ColorSpaceMode::Disabled).unwrap();
    let ignored = ignored.frame_image(0).expect("one frame").bgra()[2];
    let _ = fs::remove_file(path);

    assert!(
        (6..=14).contains(&pixel[2]),
        "a gray 2.2 profile must darken 20 to ~10, got R={}",
        pixel[2]
    );
    assert_eq!(
        [pixel[0], pixel[1], pixel[2]],
        [pixel[2], pixel[2], pixel[2]],
        "the tone map must keep the channels neutral"
    );
    assert_eq!(ignored, 20, "Disabled must ignore the gray profile");
}

#[test]
fn srgb_target_leaves_srgb_pixels_alone() {
    let mut frame = Frame::new(ImageBuffer::from_pixel(2, 2, Rgba([10u8, 20, 30, 255])));
    let target = ColorProfile::srgb();
    // No embedded profile and an sRGB target: the pipeline short-circuits
    // instead of paying for an identity transform.
    apply_color_conversion(std::slice::from_mut(&mut frame), None, &target).unwrap();
    assert_eq!(frame.buffer().get_pixel(0, 0).0, [10, 20, 30, 255]);
}

#[test]
fn sniffs_known_image_signatures() {
    assert_eq!(sniff_image(&PNG_SIGNATURE), Some("image/png"));
    assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xDB]), Some("image/jpeg"));
    assert_eq!(sniff_image(b"GIF89a...."), Some("image/gif"));
    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&[0, 0, 0, 0]);
    webp.extend_from_slice(b"WEBPVP8 ");
    assert_eq!(sniff_image(&webp), Some("image/webp"));
    let mut avif = vec![0, 0, 0, 0];
    avif.extend_from_slice(b"ftypavif");
    assert_eq!(sniff_image(&avif), Some("image/avif"));
    let mut heic = vec![0, 0, 0, 0];
    heic.extend_from_slice(b"ftypheic");
    assert_eq!(sniff_image(&heic), Some("image/heic"));
    assert_eq!(
        sniff_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"),
        Some("image/svg+xml")
    );
    assert_eq!(sniff_image(b"this is not an image"), None);
}

#[test]
fn recognises_supported_extensions() {
    assert!(is_image_path(Path::new("photo.JPG")));
    assert!(is_image_path(Path::new("animation.webp")));
    assert!(is_image_path(Path::new("vector.svg")));
    assert!(!is_image_path(Path::new("notes.txt")));
    assert!(is_image_path(Path::new("photo.heic")));
    assert!(is_image_path(Path::new("photo.avif")));
    assert!(is_image_path(Path::new("photo.jxl")));
    assert!(is_image_path(Path::new("photo.jp2")));
    // Extra extensions qView advertises beyond the decoders' own lists.
    assert!(is_image_path(Path::new("vector.svgz")));
    assert!(is_image_path(Path::new("photo.heics")));
    assert!(is_image_path(Path::new("photo.heifs")));
    assert!(is_image_path(Path::new("photo.hif")));
    assert!(is_image_path(Path::new("photo.jpe")));
    assert!(is_image_path(Path::new("photo.jfi")));
}

#[test]
fn rejects_apng_declaring_too_many_frames() {
    let apng = apng_bytes_declaring(
        (4, 3),
        &[ApngTestFrame {
            pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
            width: 4,
            height: 3,
            x: 0,
            y: 0,
            delay_ms: 100,
            dispose: 0,
            blend: 0,
        }],
        MAX_ANIMATION_FRAMES as u32 + 1,
    );
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let error = match ImageDocument::load(&path) {
        Ok(_) => panic!("oversized frame declaration should fail"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("too many frames"), "{error}");
    let _ = fs::remove_file(path);
}

#[test]
fn ignores_bytes_after_apng_iend() {
    let mut apng = apng_bytes(
        (4, 3),
        &[
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [255, 0, 0, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
            ApngTestFrame {
                pixels: solid_rgba(4, 3, [0, 0, 255, 255]),
                width: 4,
                height: 3,
                x: 0,
                y: 0,
                delay_ms: 100,
                dispose: 0,
                blend: 0,
            },
        ],
    );
    // Some editors append trailers after IEND.
    apng.extend_from_slice(b"trailing junk");
    let path = temp_path("png");
    fs::write(&path, &apng).unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert!(document.is_animated());
    assert_eq!(document.meta.frames, 2);
    let _ = fs::remove_file(path);
}

#[test]
fn metadata_can_reuse_decoded_bytes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg");
    let bytes = fs::read(&path).unwrap();
    let from_path = ImageMeta::read(&path).unwrap();
    let from_bytes = ImageMeta::read_with_bytes(&path, &bytes).unwrap();
    assert_eq!(
        (from_path.width, from_path.height),
        (from_bytes.width, from_bytes.height)
    );
    assert_eq!(from_path.format, from_bytes.format);
}

#[test]
#[ignore = "allocates a ~30MP JPEG"]
fn huge_jpegs_use_scaled_decoding() {
    let _lock = PROXY_BUDGET_LOCK.lock().unwrap();
    let _budget = ProxyBudgetTest::new(4_000_000);
    let path = temp_path("jpg");
    image::RgbImage::from_pixel(6000, 5000, image::Rgb([1, 2, 3]))
        .save(&path)
        .unwrap();
    let document = ImageDocument::load(&path).unwrap();
    assert!(document.is_proxy());
    assert_eq!((document.meta.width, document.meta.height), (6000, 5000));
    assert!(document.decoded_width as u64 * document.decoded_height as u64 <= 4_000_000 + 2 * 7000);
    let full = document
        .full_resolution(ImageOrientation::default())
        .unwrap();
    assert!(!full.is_proxy());
    let _ = fs::remove_file(path);
}

#[test]
fn full_resolution_replays_mirror_and_composed_rotation() {
    let _lock = PROXY_BUDGET_LOCK.lock().unwrap();
    let _budget = ProxyBudgetTest::new(64);
    let path = temp_path("png");
    let image = ImageBuffer::from_fn(32, 32, |x, y| {
        Rgba([(x * 8) as u8, (y * 8) as u8, 100, 255])
    });
    image.save(&path).unwrap();

    let proxy = ImageDocument::load(&path).unwrap();
    assert!(
        proxy.is_proxy(),
        "the test budget must force a proxy decode"
    );
    let raw = ImageDocument::load_full(&path, ColorSpaceMode::Disabled).unwrap();
    let mut orientation = ImageOrientation::default();
    let mut expected = raw.clone();
    for transform in [
        ImageTransform::Mirror,
        ImageTransform::Rotate90,
        ImageTransform::Flip,
    ] {
        orientation = orientation.after(transform);
        expected = expected.transformed(transform).unwrap();
    }

    let full = proxy.full_resolution(orientation).unwrap();
    assert!(!full.is_proxy());
    assert_eq!(
        full.frame_rgba(0).unwrap(),
        expected.frame_rgba(0).unwrap(),
        "the full-resolution reload must replay mirror/flip and rotations"
    );
    let _ = fs::remove_file(path);
}

#[test]
fn thumbnail_budget_scales_with_the_tile() {
    assert_eq!(thumbnail_budget(1), 16);
    assert_eq!(thumbnail_budget(80), 320 * 320);
    // A 24 MP camera original is two orders of magnitude away from the
    // budget a 40 px tile (80 px on a 2x display) asks for.
    let camera_original = 24_000_000u64;
    assert!(camera_original / thumbnail_budget(80) > 200);
}

#[test]
fn thumbnail_decode_downscales_jpeg_to_the_tile_budget() {
    let path = temp_path("jpg");
    image::RgbImage::from_fn(1200, 800, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
    })
    .save(&path)
    .unwrap();

    let budget = thumbnail_budget(40);
    let document = ImageDocument::load_thumbnail(&path, ColorSpaceMode::Disabled, budget).unwrap();
    let (width, height) = document.first_render().unwrap().size();
    assert!(width < 1200 && height < 800, "decoded {width}x{height}");
    assert!(width as u64 * height as u64 <= budget + 2 * 1200);
    // The document still reports the source dimensions, like a proxy.
    assert_eq!((document.meta.width, document.meta.height), (1200, 800));
    assert!(document.is_proxy());
    let _ = fs::remove_file(path);
}

#[test]
fn thumbnail_decode_streams_png_to_the_tile_budget() {
    let path = temp_path("png");
    ImageBuffer::from_pixel(900, 600, Rgba([10u8, 20, 30, 255]))
        .save(&path)
        .unwrap();

    let budget = thumbnail_budget(40);
    let document = ImageDocument::load_thumbnail(&path, ColorSpaceMode::Disabled, budget).unwrap();
    let (width, height) = document.first_render().unwrap().size();
    assert!(width < 900 && height < 600, "decoded {width}x{height}");
    assert!(width as u64 * height as u64 <= budget + 2 * 900);
    assert_eq!((document.meta.width, document.meta.height), (900, 600));
    let _ = fs::remove_file(path);
}

#[test]
fn thumbnail_decode_leaves_small_images_alone() {
    let path = temp_path("png");
    ImageBuffer::from_pixel(7, 3, Rgba([10u8, 20, 30, 255]))
        .save(&path)
        .unwrap();

    let document =
        ImageDocument::load_thumbnail(&path, ColorSpaceMode::Disabled, thumbnail_budget(40))
            .unwrap();
    let (width, height) = document.first_render().unwrap().size();
    // No upscaling: a 7x3 source stays 7x3 even though the budget is larger.
    assert_eq!((width, height), (7, 3));
    assert!(!document.is_proxy());
    let _ = fs::remove_file(path);
}

#[test]
fn proxy_documents_upgrade_and_transform() {
    let path = temp_path("png");
    let image = ImageBuffer::from_pixel(4, 3, Rgba([10u8, 20, 30, 255]));
    image.save(&path).unwrap();
    let mut document = ImageDocument::load(&path).unwrap();
    // Simulate a 4000x3000 source stored as a 2000x1500 proxy.
    document.meta.width = 4000;
    document.meta.height = 3000;
    document.decoded_width = 2000;
    document.decoded_height = 1500;
    document.is_proxy = true;

    assert!(document.is_proxy());
    assert!((document.proxy_scale() - 0.5).abs() < f32::EPSILON);
    assert!(document.needs_full_resolution(1.0, 1.0));
    assert!(!document.needs_full_resolution(0.4, 1.0));

    let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
    assert!(rotated.is_proxy());
    assert_eq!(
        (rotated.decoded_width, rotated.decoded_height),
        (1500, 2000)
    );
    assert_eq!((rotated.meta.width, rotated.meta.height), (3000, 4000));

    let full = document
        .full_resolution(ImageOrientation::default())
        .unwrap();
    assert!(!full.is_proxy());
    assert_eq!((full.meta.width, full.meta.height), (4, 3));
    let _ = fs::remove_file(path);
}

#[test]
fn thumbnail_decode_rasterises_svg_at_the_tile_budget() {
    let path = temp_path("svg");
    fs::write(
        &path,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32"><rect width="64" height="32" fill="red"/></svg>"#,
    )
    .unwrap();
    // thumbnail_budget(40) is 160x160, so the 64x32 source lands at 160x80
    // instead of the viewer's 4096 px rasterisation.
    let document =
        ImageDocument::load_thumbnail(&path, ColorSpaceMode::Disabled, thumbnail_budget(40))
            .unwrap();
    let (width, height) = document.first_render().unwrap().size();
    assert_eq!((width, height), (160, 80));
    assert_eq!((document.meta.width, document.meta.height), (64, 32));
    assert!(document.is_proxy());
    let _ = fs::remove_file(path);
}

#[test]
#[ignore = "allocates a ~30MP fixture"]
fn huge_stills_are_downscaled_to_a_proxy() {
    let _lock = PROXY_BUDGET_LOCK.lock().unwrap();
    let _budget = ProxyBudgetTest::new(4_000_000);
    let path = temp_path("png");
    let image = ImageBuffer::from_pixel(6000, 5000, Rgba([1u8, 2, 3, 255]));
    image.save(&path).unwrap();

    let document = ImageDocument::load(&path).unwrap();
    assert!(document.is_proxy());
    assert_eq!((document.meta.width, document.meta.height), (6000, 5000));
    assert!(document.decoded_width as u64 * document.decoded_height as u64 <= 4_000_000 + 2 * 6000);

    let full = document
        .full_resolution(ImageOrientation::default())
        .unwrap();
    assert!(!full.is_proxy());
    assert_eq!((full.meta.width, full.meta.height), (6000, 5000));
    let _ = fs::remove_file(path);
}

#[test]
fn decoded_frames_can_be_downscaled_for_proxies() {
    let frame = DecodedFrame::from_rgba(4, 2, vec![0; 4 * 2 * 4]).unwrap();
    let resized = frame.resized(2, 1).unwrap();
    assert_eq!(resized.dimensions(), (2, 1));
}
