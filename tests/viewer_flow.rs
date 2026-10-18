//! Cross-module checks: folder scanning, decoding, transforms and animation.

use std::{fs, path::PathBuf};

use image::{Delay, Frame, ImageBuffer, Rgba, codecs::gif::GifEncoder};
use picviewer::{
    folder::Folder,
    image_document::{ImageDocument, ImageTransform, is_image_path, sniff_image},
    settings::Settings,
};

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "picviewer-it-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn write_png(path: &PathBuf, width: u32, height: u32, color: [u8; 4]) {
    ImageBuffer::from_pixel(width, height, Rgba(color))
        .save(path)
        .unwrap();
}

fn write_gif(path: &PathBuf) {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        let frame = |color| {
            Frame::from_parts(
                ImageBuffer::from_pixel(4, 3, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            )
        };
        encoder
            .encode_frames(vec![frame([255, 0, 0, 255]), frame([0, 0, 255, 255])])
            .unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn opens_navigates_and_rotates_through_a_folder() {
    let dir = temp_dir("flow");
    let a = dir.join("a.png");
    let b = dir.join("b.png");
    let anim = dir.join("anim.gif");
    write_png(&a, 2, 3, [0, 0, 255, 255]);
    write_png(&b, 5, 2, [0, 255, 0, 255]);
    write_gif(&anim);
    fs::write(dir.join("notes.txt"), b"not an image").unwrap();

    let mut folder = Folder::scan_directory(&dir, &Settings::default()).unwrap();
    assert_eq!(folder.len(), 3, "txt files must be skipped");
    assert_eq!(folder.current().unwrap(), &a);

    let document = ImageDocument::load(&a).unwrap();
    assert_eq!((document.meta.width, document.meta.height), (2, 3));
    let rotated = document.transformed(ImageTransform::Rotate90).unwrap();
    assert_eq!((rotated.meta.width, rotated.meta.height), (3, 2));

    let next = folder.step(1, false).expect("next file");
    assert_eq!(next, anim);
    let animation = ImageDocument::load(&next).unwrap();
    assert!(animation.is_animated());
    assert_eq!(animation.meta.frames, 2);
    assert_eq!(animation.frame_image(1).unwrap().size(0).width.0, 4);

    let last = folder.step(1, false).expect("last file");
    assert_eq!(last, b);
    assert!(folder.step(1, false).is_none(), "no looping by default");

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn signatures_drive_the_open_url_validation() {
    let dir = temp_dir("sniff");
    let png = dir.join("probe.png");
    write_png(&png, 1, 1, [1, 2, 3, 255]);
    let bytes = fs::read(&png).unwrap();
    assert_eq!(sniff_image(&bytes), Some("image/png"));
    assert_eq!(sniff_image(b"GIF89a...."), Some("image/gif"));
    assert_eq!(sniff_image(b"plain text"), None);
    assert!(is_image_path(&png));
    assert!(!is_image_path(&dir.join("notes.txt")));
    let _ = fs::remove_dir_all(dir);
}
