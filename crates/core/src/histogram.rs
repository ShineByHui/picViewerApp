//! RGB/luma histograms for the inspector panel.
//!
//! The sample comes from the decoded frame the viewer is painting, so it
//! already lives in the working colour space (Display P3 on macOS, sRGB
//! elsewhere) and matches what the user sees rather than the file's raw
//! encoded values.

use crate::frame::FrameImage;

/// Bins per channel.
pub const BINS: usize = 256;

/// Pixels sampled per frame: enough for a stable shape, cheap enough to run on
/// the background executor even for a 40 MP original (about 65k reads).
const TARGET_SAMPLES: u64 = 65_536;

/// Counts for the three colour channels plus Rec.709 luma.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Histogram {
    pub red: [u32; BINS],
    pub green: [u32; BINS],
    pub blue: [u32; BINS],
    pub luma: [u32; BINS],
    /// Number of pixels that contributed; 0 for an empty frame.
    pub sampled: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        // `[u32; 256]` is longer than the standard `Default` impls cover.
        Self {
            red: [0; BINS],
            green: [0; BINS],
            blue: [0; BINS],
            luma: [0; BINS],
            sampled: 0,
        }
    }
}

impl Histogram {
    /// Largest bin across the colour channels, used to normalise the chart.
    pub fn peak(&self) -> u32 {
        self.red
            .iter()
            .chain(self.green.iter())
            .chain(self.blue.iter())
            .copied()
            .max()
            .unwrap_or(0)
    }
}

/// Sample `frame` and count channel/luma frequencies.
pub fn histogram(frame: &dyn FrameImage) -> Histogram {
    let (width, height) = frame.size();
    let pixels = u64::from(width) * u64::from(height);
    let bgra = frame.bgra();
    // Defensive: a frame whose buffer is shorter than its dimensions must not
    // index past the end.
    let pixels = pixels.min((bgra.len() / 4) as u64);
    if pixels == 0 {
        return Histogram::default();
    }

    let step = pixels.div_ceil(TARGET_SAMPLES).max(1);
    let mut histogram = Histogram::default();
    let mut index = 0;
    while index < pixels {
        let offset = (index as usize) * 4;
        let blue = usize::from(bgra[offset]);
        let green = usize::from(bgra[offset + 1]);
        let red = usize::from(bgra[offset + 2]);
        histogram.red[red] += 1;
        histogram.green[green] += 1;
        histogram.blue[blue] += 1;
        // Rec.709 in 8-bit fixed point: 54 + 183 + 19 = 256.
        let luma = (54 * red + 183 * green + 19 * blue) >> 8;
        histogram.luma[luma.min(BINS - 1)] += 1;
        histogram.sampled += 1;
        index += step;
    }
    histogram
}

/// Fold 256 bins into `buckets` columns by summing neighbours.
pub fn fold(bins: &[u32; BINS], buckets: usize) -> Vec<u32> {
    let buckets = buckets.max(1);
    let mut columns = vec![0; buckets];
    for (index, count) in bins.iter().enumerate() {
        columns[index * buckets / BINS] += *count;
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::Any;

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

    fn frame(pixels: &[[u8; 4]], width: u32) -> TestFrame {
        TestFrame {
            pixels: pixels.iter().flatten().copied().collect(),
            width,
            height: pixels.len() as u32 / width,
        }
    }

    #[test]
    fn counts_each_channel_in_bgra_order() {
        let histogram = histogram(&frame(&[[10, 20, 30, 255], [40, 50, 60, 255]], 2));
        assert_eq!(histogram.sampled, 2);
        assert_eq!(histogram.blue[10], 1);
        assert_eq!(histogram.green[20], 1);
        assert_eq!(histogram.red[30], 1);
        assert_eq!(histogram.blue[40], 1);
        assert_eq!(histogram.green[50], 1);
        assert_eq!(histogram.red[60], 1);
    }

    #[test]
    fn black_and_white_land_in_the_end_bins() {
        let histogram = histogram(&frame(&[[0, 0, 0, 255], [255, 255, 255, 255]], 2));
        assert_eq!(histogram.luma[0], 1);
        assert_eq!(histogram.luma[255], 1);
        assert_eq!(histogram.peak(), 1);
    }

    #[test]
    fn large_frames_are_sampled_under_the_budget() {
        let pixels = vec![[128, 128, 128, 255]; 1_000_000];
        let histogram = histogram(&frame(&pixels, 1000));
        assert!(histogram.sampled <= TARGET_SAMPLES);
        assert!(histogram.sampled > 0);
        assert_eq!(histogram.luma[128], histogram.sampled as u32);
    }

    #[test]
    fn folding_preserves_the_total() {
        let mut bins = [0u32; BINS];
        for (index, bin) in bins.iter_mut().enumerate() {
            *bin = index as u32;
        }
        let total: u32 = bins.iter().sum();
        let columns = fold(&bins, 64);
        assert_eq!(columns.len(), 64);
        assert_eq!(columns.iter().sum::<u32>(), total);
        assert_eq!(columns[0], 1 + 2 + 3);
    }

    #[test]
    fn empty_frame_has_no_samples() {
        let frame = TestFrame {
            pixels: Vec::new(),
            width: 0,
            height: 0,
        };
        assert_eq!(histogram(&frame), Histogram::default());
    }

    #[test]
    #[ignore = "manual perf probe"]
    fn bench_histogram_sampling_and_folds() {
        use std::time::Instant;
        let (width, height) = (8_000u32, 5_000u32);
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let value = (index.wrapping_mul(2_654_435_761) >> 24) as u8;
            pixel[0] = value;
            pixel[1] = value.rotate_left(3);
            pixel[2] = value.rotate_left(5);
            pixel[3] = 255;
        }
        let frame = TestFrame {
            pixels,
            width,
            height,
        };
        let mut samples: Vec<std::time::Duration> = (0..9)
            .map(|_| {
                let started = Instant::now();
                let histogram = histogram(&frame);
                std::hint::black_box(histogram);
                started.elapsed()
            })
            .collect();
        samples.sort();
        println!(
            "histogram 40MP: median {:?} (min {:?} max {:?})",
            samples[4], samples[0], samples[8]
        );

        let histogram = histogram(&frame);
        let mut folds: Vec<std::time::Duration> = (0..1001)
            .map(|_| {
                let started = Instant::now();
                let peak = histogram.peak();
                let red = fold(&histogram.red, 64);
                let green = fold(&histogram.green, 64);
                let blue = fold(&histogram.blue, 64);
                std::hint::black_box((peak, red, green, blue));
                started.elapsed()
            })
            .collect();
        folds.sort();
        println!(
            "old per-frame chart work (peak + 3 folds + 3 Vec allocations): median {:?} ({} ns)",
            folds[500],
            folds[500].as_nanos()
        );
    }
}
