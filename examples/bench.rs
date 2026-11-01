//! Manual performance smoke benchmark.
//!
//! Run with:
//!   cargo run --release --offline --example bench
//!   cargo run --release --offline --example bench -- --large
//!
//! The numbers are for comparing local changes, not a CI gate. `--large`
//! additionally writes a 48 MP JPEG fixture and measures the DCT proxy path,
//! the zoom-triggered full-resolution upgrade, and how JPEG decoding behaves
//! when it shares the machine with resampling work.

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
    image_document::{ColorSpaceMode, ImageDocument},
    resample::{self, Resample},
    settings::Settings,
};

fn main() {
    let dir = std::env::temp_dir().join(format!("picviewer-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    scan_and_resample(&dir);

    if std::env::args().any(|arg| arg == "--large") {
        large_jpeg(&dir);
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

    let started = Instant::now();
    let proxy = ImageDocument::load(&path).unwrap();
    let proxy_elapsed = started.elapsed();
    let proxy_mib = proxy.memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "jpeg proxy:  {:>10?}  is_proxy={}  {:.1} MiB  ({:.0}% of source pixels)",
        proxy_elapsed,
        proxy.is_proxy(),
        proxy_mib,
        f64::from(proxy.proxy_scale()).powi(2) * 100.0
    );

    let started = Instant::now();
    let full = ImageDocument::load_full(&path, ColorSpaceMode::Disabled).unwrap();
    let full_elapsed = started.elapsed();
    let full_mib = full.memory_estimate() as f64 / (1024.0 * 1024.0);
    println!(
        "jpeg full:   {:>10?}  {:.1} MiB  ({:.1}x proxy memory)",
        full_elapsed,
        full_mib,
        full_mib / proxy_mib.max(1.0)
    );

    let started = Instant::now();
    let upgraded = proxy.full_resolution(0).unwrap();
    println!(
        "upgrade:     {:>10?}  {:.1} MiB  (proxy -> full resolution)",
        started.elapsed(),
        upgraded.memory_estimate() as f64 / (1024.0 * 1024.0)
    );

    drop(full);
    drop(upgraded);
    drop(proxy);
    picviewer::image_document::set_proxy_budget_override(0);

    thread_pool_competition(&path, full_elapsed, cores);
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
    let started = Instant::now();
    let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
    let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
    let sequential = started.elapsed();

    let started = Instant::now();
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
            });
        }
    });
    let parallel = started.elapsed();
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
        let started = Instant::now();
        let _ = ImageDocument::load_full(path, ColorSpaceMode::Disabled).unwrap();
        let contended = started.elapsed();
        stop.store(true, Ordering::Relaxed);
        println!(
            "decode load: {:>10?}  under {} resample workers ({:.2}x solo)",
            contended,
            workers,
            contended.as_secs_f64() / solo.as_secs_f64().max(f64::EPSILON)
        );
    });
}
