//! Manual performance smoke benchmark.
//!
//! Run with:
//!   cargo run --release --offline --example bench
//!   cargo run --release --offline --example bench -- --large
//!
//! The numbers are for comparing local changes, not a CI gate. Every timing is
//! the median of `ROUNDS` runs: single runs on a desktop swing ~±20% with
//! background load, which hides real differences. `--large` additionally writes
//! a 48 MP JPEG fixture and measures the DCT proxy path, the zoom-triggered
//! full-resolution upgrade, and how JPEG decoding behaves when it shares the
//! machine with resampling work; a same-size PNG fixture compares the
//! row-streaming proxy against full decode (proxy ≈ full time means latency is
//! decode-bound and streaming's win is peak memory, not speed). The bench does
//! not go through the app startup path, so the rayon pool is uncapped here; set
//! `RAYON_NUM_THREADS=N` to compare against the app's half-cores cap.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use image::{Frame as ImageFrame, ImageBuffer, Rgb, Rgba};
use picviewer::{
    folder::Folder,
    image_document::{ColorSpaceMode, ImageDocument, ImageTransform, thumbnail_budget},
    resample::{self, Resample},
    settings::Settings,
};

const ROUNDS: usize = 5;

/// Median of `ROUNDS` timings of `f`.
fn measure(mut f: impl FnMut()) -> Duration {
    let mut samples: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let started = Instant::now();
            f();
            started.elapsed()
        })
        .collect();
    samples.sort();
    samples[ROUNDS / 2]
}

fn main() {
    let dir = std::env::temp_dir().join(format!("picviewer-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    println!("timings: median of {ROUNDS} runs");
    scan_and_resample(&dir);

    if std::env::args().any(|arg| arg == "--large") {
        large_jpeg(&dir);
        large_png(&dir);
    }

    let _ = fs::remove_dir_all(&dir);
}

fn scan_and_resample(dir: &Path) {
    let count = 400;
    for index in 0..count {
        let path = dir.join(format!("img{index:04}.png"));
        ImageBuffer::from_pixel(32, 32, Rgba([index as u8, 0, 0, 255]))
            .save(&path)
            .unwrap();
    }
    let current = dir.join("img0000.png");

    let mut entries = 0;
    let elapsed = measure(|| {
        let folder = Folder::scan(&current, &Settings::default()).unwrap();
        entries = folder.len();
    });
    println!("scan (name): {:>10?}  {} entries", elapsed, entries);

    let by_date = Settings {
        sort_mode: 1,
        ..Default::default()
    };
    let elapsed = measure(|| {
        let _ = Folder::scan(&current, &by_date).unwrap();
    });
    println!("scan (date): {:>10?}  {} entries", elapsed, entries);

    let big_path = dir.join("big.png");
    let big = ImageBuffer::from_pixel(3000, 2000, Rgba([10u8, 20, 30, 255]));
    big.save(&big_path).unwrap();
    let mut dimensions = (0, 0);
    let mut big_document = None;
    let elapsed = measure(|| {
        let document = ImageDocument::load(&big_path).unwrap();
        dimensions = (document.meta.width, document.meta.height);
        big_document = Some(document);
    });
    let big_document = big_document.unwrap();
    println!(
        "decode 6MP:  {:>10?}  {}x{}",
        elapsed, dimensions.0, dimensions.1
    );

    let elapsed = measure(|| {
        let _ = big_document.transformed(ImageTransform::Rotate90).unwrap();
    });
    println!("rotate 6MP:  {:>10?}  (BGRA, no channel swap)", elapsed);

    let elapsed = measure(|| {
        let _ = big_document.transformed(ImageTransform::Mirror).unwrap();
    });
    println!("mirror 6MP:  {:>10?}", elapsed);

    let frame = ImageFrame::new(big);
    let elapsed = measure(|| {
        let _ = resample::resize_frame(&frame, 1920, 1280, Resample::Smooth);
    });
    println!("resample:    {:>10?}", elapsed);

    let elapsed = measure(|| {
        let _ = ImageDocument::load_thumbnail(
            &big_path,
            ColorSpaceMode::Disabled,
            thumbnail_budget(40),
        )
        .unwrap();
    });
    println!("thumb 40px:  {:>10?}", elapsed);
}

const LARGE_WIDTH: u32 = 8_000;
const LARGE_HEIGHT: u32 = 6_000;
/// Fixed display proxy budget, so the proxy size does not depend on the
/// machine's RAM the way the adaptive production budget does.
const LARGE_PROXY_PIXELS: u64 = 8_000_000;

fn large_jpeg(dir: &Path) {
    let path = large_jpeg_fixture(dir);
    let file_bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    let file_mib = file_bytes as f64 / (1024.0 * 1024.0);
    let cores = thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    println!(
        "large JPEG:  {}x{} ({:.1} MiB), {} cores, proxy budget {} MP",
        LARGE_WIDTH,
        LARGE_HEIGHT,
        file_mib,
        cores,
        LARGE_PROXY_PIXELS / 1_000_000
    );

    picviewer::image_document::set_proxy_budget_override(LARGE_PROXY_PIXELS);

    let mut document = None;
    let proxy_elapsed = measure(|| {
        document = Some(ImageDocument::load(&path).unwrap());
    });
    let proxy = document.unwrap();
    let proxy_mib = proxy.memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "jpeg proxy:  {:>10?}  is_proxy={}  {:.1} MiB  ({:.0}% of source pixels)",
        proxy_elapsed,
        proxy.is_proxy(),
        proxy_mib,
        f64::from(proxy.proxy_scale()).powi(2) * 100.0
    );

    let mut full_document = None;
    let full_elapsed = measure(|| {
        full_document = Some(ImageDocument::load_full(&path, ColorSpaceMode::Disabled).unwrap());
    });
    let full_document = full_document.unwrap();
    let full_mib = full_document.memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "jpeg full:   {:>10?}  {:.1} MiB  ({:.1}x proxy memory)",
        full_elapsed,
        full_mib,
        full_mib / proxy_mib.max(1.0)
    );

    let elapsed = measure(|| {
        let _ = full_document.transformed(ImageTransform::Rotate90).unwrap();
    });
    println!("rotate 48MP: {:>10?}  (BGRA, no channel swap)", elapsed);

    let mut upgraded_mib = 0.0;
    let elapsed = measure(|| {
        let upgraded = proxy
            .full_resolution(picviewer::image_document::ImageOrientation::default())
            .unwrap();
        upgraded_mib = upgraded.memory_estimate() as f64 / (1024.0 * 1024.0);
    });
    println!(
        "upgrade:     {:>10?}  {:.1} MiB  (proxy -> full resolution)",
        elapsed, upgraded_mib
    );

    drop(proxy);
    picviewer::image_document::set_proxy_budget_override(0);

    thread_pool_competition(&path, full_elapsed, cores);
}

fn large_png(dir: &Path) {
    let path = dir.join("large.png");
    let started = Instant::now();
    // Same gradient + noise as the JPEG fixture: flat colour would make zlib
    // trivially cheap and skew the decode-bound comparison.
    let mut seed = 0x9e37_79b9_u32;
    let pixels = ImageBuffer::from_fn(LARGE_WIDTH, LARGE_HEIGHT, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 28) as u8;
        Rgba([
            ((x * 255) / LARGE_WIDTH) as u8,
            ((y * 255) / LARGE_HEIGHT) as u8,
            noise * 8,
            255,
        ])
    });
    pixels.save(&path).unwrap();
    println!(
        "fixture:     {:>10?}  wrote {}",
        started.elapsed(),
        path.display()
    );

    picviewer::image_document::set_proxy_budget_override(LARGE_PROXY_PIXELS);

    let mut document = None;
    let proxy_elapsed = measure(|| {
        document = Some(ImageDocument::load(&path).unwrap());
    });
    let proxy = document.unwrap();
    let proxy_mib = proxy.memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "png proxy:   {:>10?}  is_proxy={}  {:.1} MiB  (row-streaming)",
        proxy_elapsed,
        proxy.is_proxy(),
        proxy_mib
    );

    let mut full_document = None;
    let full_elapsed = measure(|| {
        full_document = Some(ImageDocument::load_full(&path, ColorSpaceMode::Disabled).unwrap());
    });
    let full_mib = full_document.unwrap().memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "png full:    {:>10?}  {:.1} MiB  ({:.2}x proxy time, {:.1}x memory)",
        full_elapsed,
        full_mib,
        full_elapsed.as_secs_f64() / proxy_elapsed.as_secs_f64().max(f64::EPSILON),
        full_mib / proxy_mib.max(1.0)
    );

    picviewer::image_document::set_proxy_budget_override(0);
}

fn large_jpeg_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("large.jpg");
    if path.exists() {
        return path;
    }
    let started = Instant::now();
    // A gradient plus light noise decodes like a photo instead of a flat
    // colour that JPEG would make trivially cheap.
    let mut seed = 0x9e37_79b9_u32;
    let pixels = ImageBuffer::from_fn(LARGE_WIDTH, LARGE_HEIGHT, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 28) as u8;
        // JPEG has no alpha channel; keep the fixture 8-bit RGB.
        Rgb([
            ((x * 255) / LARGE_WIDTH) as u8,
            ((y * 255) / LARGE_HEIGHT) as u8,
            noise * 8,
        ])
    });
    pixels.save(&path).unwrap();
    println!(
        "fixture:     {:>10?}  wrote {}",
        started.elapsed(),
        path.display()
    );
    path
}

/// `jpeg-decoder` parallelises internally with rayon. This measures whether
/// concurrent background decodes and foreground resampling fight over the
/// same cores, which would argue against overlapping preload decodes.
fn thread_pool_competition(path: &Path, solo: Duration, cores: usize) {
    let sequential = measure(|| {
        let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
        let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
    });

    let parallel = measure(|| {
        thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
                });
            }
        });
    });
    println!(
        "2 decodes:   seq {:>10?}  parallel {:>10?}  ({:.2}x)",
        sequential,
        parallel,
        sequential.as_secs_f64() / parallel.as_secs_f64().max(f64::EPSILON)
    );

    let frame = Arc::new(ImageFrame::new(ImageBuffer::from_pixel(
        3_000,
        2_000,
        Rgba([10u8, 20, 30, 255]),
    )));
    let stop = Arc::new(AtomicBool::new(false));
    let workers = cores.saturating_sub(1).max(1);
    thread::scope(|scope| {
        for _ in 0..workers {
            let frame = Arc::clone(&frame);
            let stop = Arc::clone(&stop);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = resample::resize_frame(&frame, 1920, 1280, Resample::Smooth);
                }
            });
        }
        // Workers keep running across rounds so every sample sees steady
        // contention, not a ramp-up.
        let contended = measure(|| {
            let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
        });
        stop.store(true, Ordering::Relaxed);
        println!(
            "decode load: {:>10?}  under {} resample workers ({:.2}x solo)",
            contended,
            workers,
            contended.as_secs_f64() / solo.as_secs_f64().max(f64::EPSILON)
        );
    });
}
