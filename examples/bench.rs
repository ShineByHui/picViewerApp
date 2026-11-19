//! Manual decode/resample benchmark: `cargo run --offline --example bench -- <file> [iterations]`.
//!
//! Compares full decode with thumbnail decode for one image. It is a
//! repeatable local probe, not a statistical benchmark harness.

use std::{env, path::PathBuf, time::Duration, time::Instant};

use picviewer::image_document::{ColorSpaceMode, ImageDocument, thumbnail_budget};

fn measure(mut run: impl FnMut() -> bool, iterations: usize) -> Vec<Duration> {
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        let ok = run();
        samples.push(started.elapsed());
        if !ok {
            eprintln!("decode failed; timing unreliable");
        }
    }
    samples
}

fn report(label: &str, mut samples: Vec<Duration>) {
    if samples.is_empty() {
        return;
    }
    samples.sort_unstable();
    let total: Duration = samples.iter().sum();
    let median = samples[samples.len() / 2];
    println!(
        "{label}: min {:?}, median {:?}, mean {:?} ({} runs)",
        samples[0],
        median,
        total / samples.len() as u32,
        samples.len()
    );
}

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: cargo run --offline --example bench -- <image> [iterations]");
        return;
    };
    let iterations = args
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(10)
        .max(1);
    let path = PathBuf::from(path);
    let mode = ColorSpaceMode::Disabled;

    let full = measure(
        || ImageDocument::load_with(&path, mode).is_ok(),
        iterations,
    );
    report("full decode", full);

    let thumb_budget = thumbnail_budget(40);
    let thumb = measure(
        || ImageDocument::load_thumbnail(&path, mode, thumb_budget).is_ok(),
        iterations,
    );
    report("thumbnail decode (40 px)", thumb);
}