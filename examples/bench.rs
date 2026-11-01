//! Manual performance smoke benchmark.
//!
//! Run with:
//!   cargo run --release --offline --example bench
//!
//! The numbers are for comparing local changes, not a CI gate.

use std::{fs, time::Instant};

use image::{Frame as ImageFrame, ImageBuffer, Rgba};
use picviewer::{
    folder::Folder,
    image_document::ImageDocument,
    resample::{self, Resample},
    settings::Settings,
};

fn main() {
    let dir = std::env::temp_dir().join(format!("picviewer-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let count = 400;
    for index in 0..count {
        let path = dir.join(format!("img{index:04}.png"));
        ImageBuffer::from_pixel(32, 32, Rgba([index as u8, 0, 0, 255]))
            .save(&path)
            .unwrap();
    }
    let current = dir.join("img0000.png");

    let started = Instant::now();
    let folder = Folder::scan(&current, &Settings::default()).unwrap();
    println!(
        "scan (name): {:>10?}  {} entries",
        started.elapsed(),
        folder.len()
    );

    let by_date = Settings {
        sort_mode: 1,
        ..Default::default()
    };
    let started = Instant::now();
    let folder = Folder::scan(&current, &by_date).unwrap();
    println!(
        "scan (date): {:>10?}  {} entries",
        started.elapsed(),
        folder.len()
    );

    let big_path = dir.join("big.png");
    let big = ImageBuffer::from_pixel(3000, 2000, Rgba([10u8, 20, 30, 255]));
    big.save(&big_path).unwrap();
    let started = Instant::now();
    let document = ImageDocument::load(&big_path).unwrap();
    println!(
        "decode 6MP:  {:>10?}  {}x{}",
        started.elapsed(),
        document.meta.width,
        document.meta.height
    );

    let frame = ImageFrame::new(big);
    let started = Instant::now();
    let _ = resample::resize_frame(&frame, 1920, 1280, Resample::Smooth);
    println!("resample:    {:>10?}", started.elapsed());

    let _ = fs::remove_dir_all(&dir);
}
