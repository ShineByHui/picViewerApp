//! Binds core's renderer-agnostic frames to GPUI textures.
//!
//! `GpuFrameFactory::wrap` moves the decoded buffer into a `RenderImage`
//! without copying; the same `Arc<RenderImage>` then flows to `img()` and
//! `drop_image`, so atlas identity and the eviction/release chain stay exactly
//! as before the core decoupling.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::RenderImage;
use image::Frame;
use picviewer_core::frame::{FrameFactory, FrameImage};

/// Only the debug ledger prints sizes, so release builds have no use for it.
#[cfg(debug_assertions)]
const MIB: f64 = 1_048_576.0;

/// Decoded frames currently alive anywhere in the process. Memory diagnostics
/// compare it with RSS: a flat count while RSS climbs rules out CPU-side image
/// buffers and points at the GPU texture atlas instead.
static LIVE_FRAMES: AtomicUsize = AtomicUsize::new(0);

pub fn live_frame_count() -> usize {
    LIVE_FRAMES.load(Ordering::Relaxed)
}

/// Per-frame ledger behind `log_live_images` (debug builds only).
///
/// `LIVE_FRAMES` counts wrappers, so a frame the viewer has already released
/// but that something else still owns is invisible there — it simply stops
/// being counted while its pixels stay resident. The ledger keeps `(id, bytes)`
/// next to a **weak** handle, so it can report exactly those frames: pruning a
/// dead `Weak` proves the pixels are gone, and a surviving one proves they are
/// not, without ever keeping a frame alive itself.
#[cfg(debug_assertions)]
mod ledger {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex, Weak};

    use gpui_kit::RenderImage;

    struct Tracked {
        /// Pixel bytes the image owned when it was wrapped. Captured up front
        /// because GPUI clears `as_bytes` once the pixels reach the atlas.
        bytes: usize,
        /// Set when the viewer dropped its `GpuFrame`: from here on, anything
        /// that keeps the pixels alive is outside the viewer's bookkeeping.
        released: bool,
        weak: Weak<RenderImage>,
    }

    #[derive(Default)]
    pub(super) struct Snapshot {
        pub live: usize,
        pub bytes: usize,
        /// `(id, bytes, handles)` of full-size frames released by the viewer
        /// but still held elsewhere, largest first. Small textures (thumbnails,
        /// icons) are only counted: they cannot explain hundreds of megabytes
        /// and would bury the entries that can.
        pub held: Vec<(usize, usize, usize)>,
        pub small_held: usize,
    }

    static LEDGER: Mutex<BTreeMap<usize, Tracked>> = Mutex::new(BTreeMap::new());

    fn ledger() -> std::sync::MutexGuard<'static, BTreeMap<usize, Tracked>> {
        // Diagnostics must never take the app down; a poisoned lock still holds
        // a usable map.
        LEDGER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn insert(image: &Arc<RenderImage>, bytes: usize) {
        ledger().insert(
            image.id.0,
            Tracked {
                bytes,
                released: false,
                weak: Arc::downgrade(image),
            },
        );
    }

    pub(super) fn mark_released(image: &Arc<RenderImage>) {
        if let Some(entry) = ledger().get_mut(&image.id.0) {
            entry.released = true;
        }
    }

    pub(super) fn snapshot() -> Snapshot {
        let mut entries = ledger();
        // `RenderImage` is a GPUI type, so there is no drop hook to unregister
        // from. A `Weak` that no longer upgrades is the same evidence: the last
        // handle is gone and the pixels went with it.
        entries.retain(|_, entry| entry.weak.strong_count() > 0);

        let mut snapshot = Snapshot::default();
        for (id, entry) in entries.iter() {
            snapshot.live += 1;
            snapshot.bytes += entry.bytes;
            if entry.released {
                if entry.bytes >= 1 << 20 {
                    snapshot
                        .held
                        .push((*id, entry.bytes, entry.weak.strong_count()));
                } else {
                    snapshot.small_held += 1;
                }
            }
        }
        snapshot
            .held
            .sort_unstable_by_key(|entry| std::cmp::Reverse(entry.1));
        snapshot
    }
}

/// Pixel bytes owned by one image, summed over its frames.
#[cfg(debug_assertions)]
fn pixel_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|index| image.as_bytes(index))
        .map(<[u8]>::len)
        .sum()
}

/// Print what the viewer still owns, once per UI-thread tick.
///
/// The first half is the ledger's own accounting; the second half names frames
/// the viewer released while another handle kept the pixels resident. Those are
/// the ones that make RSS climb without showing up in any cache number. Debug
/// builds only, and only with `PICVIEWER_LOG=debug`.
pub fn log_live_images() {
    #[cfg(debug_assertions)]
    {
        if !crate::logging::enabled(crate::logging::Level::Debug) {
            return;
        }
        let snapshot = ledger::snapshot();
        if snapshot.held.is_empty() {
            crate::log_debug!(
                "frame ledger: {} live, {:.1} MiB; no large frame released-but-held ({} small)",
                snapshot.live,
                snapshot.bytes as f64 / MIB,
                snapshot.small_held,
            );
            return;
        }
        let held_bytes: usize = snapshot.held.iter().map(|entry| entry.1).sum();
        let mut detail = String::new();
        for (id, bytes, handles) in snapshot.held.iter().take(8) {
            if !detail.is_empty() {
                detail.push_str(", ");
            }
            detail.push_str(&format!("#{id} {:.1} MiB x{handles}", *bytes as f64 / MIB));
        }
        let hidden = snapshot.held.len().saturating_sub(8);
        if hidden > 0 {
            detail.push_str(&format!(" (+{hidden} more)"));
        }
        crate::log_debug!(
            "frame ledger: {} live, {:.1} MiB; {} released-but-held, {:.1} MiB: {} (+{} small)",
            snapshot.live,
            snapshot.bytes as f64 / MIB,
            snapshot.held.len(),
            held_bytes as f64 / MIB,
            detail,
            snapshot.small_held,
        );
    }
}

pub struct GpuFrame(pub Arc<RenderImage>);

impl GpuFrame {
    /// Wrap a texture while keeping the live-frame counter balanced. Every
    /// construction path must use this so `Drop`'s decrement never underflows.
    pub fn new(image: Arc<RenderImage>) -> Self {
        LIVE_FRAMES.fetch_add(1, Ordering::Relaxed);
        #[cfg(debug_assertions)]
        ledger::insert(&image, pixel_bytes(&image));
        Self(image)
    }
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        LIVE_FRAMES.fetch_sub(1, Ordering::Relaxed);
        // Mark before releasing pages: from here the frame is no longer ours,
        // and any handle that keeps it alive should be reported by name.
        #[cfg(debug_assertions)]
        ledger::mark_released(&self.0);
        discard_pages_if_last(&self.0);
    }
}

/// Drop a large frame's physical pages once this is the only remaining handle.
///
/// A dead frame would otherwise land in libmalloc's large cache and keep
/// ~150 MB camera buffers in the process footprint until the OS reclaims them
/// minutes later. GPUI's sprite-atlas entry holds its own `Arc`, so a frame
/// still on screen has a higher strong count and is left alone.
pub(crate) fn discard_pages_if_last(image: &Arc<RenderImage>) {
    if Arc::strong_count(image) != 1 {
        crate::log_debug!(
            "frame discard skipped: {} handles still hold it",
            Arc::strong_count(image)
        );
        return;
    }
    let Some(bytes) = image.as_bytes(0) else {
        crate::log_debug!("frame discard skipped: pixels already moved into the atlas");
        return;
    };
    if bytes.len() < 1 << 20 {
        return;
    }
    crate::log_debug!("frame discard: {:.1} MiB", bytes.len() as f64 / 1_048_576.0);
    // SAFETY: this is the only handle and it is about to be dropped, so no
    // code can read the buffer afterwards.
    unsafe {
        crate::platform::current().discard_buffer_pages(bytes.as_ptr() as *mut u8, bytes.len());
    }
}

impl FrameImage for GpuFrame {
    fn bgra(&self) -> &[u8] {
        self.0.as_bytes(0).expect("GpuFrame wraps a single frame")
    }

    fn size(&self) -> (u32, u32) {
        let size = self.0.size(0);
        (size.width.0.max(0) as u32, size.height.0.max(0) as u32)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub struct GpuFrameFactory;

impl FrameFactory for GpuFrameFactory {
    fn wrap(&self, frame: Frame) -> Arc<dyn FrameImage> {
        Arc::new(GpuFrame::new(Arc::new(RenderImage::new(vec![frame]))))
    }
}

/// Called from `app_state::init`, the one entry point shared by the app, the
/// integration-test harnesses and the snapshot harness.
pub fn init() {
    picviewer_core::frame::set_frame_factory(Arc::new(GpuFrameFactory));
}

/// Every frame decoded in this process went through `GpuFrameFactory`, so the
/// downcast recovers the texture without a pixel copy.
pub fn gpu(frame: &Arc<dyn FrameImage>) -> Arc<RenderImage> {
    frame
        .as_any()
        .downcast_ref::<GpuFrame>()
        .expect("app frames are GpuFrames")
        .0
        .clone()
}

pub fn gpu_all(frames: Vec<Arc<dyn FrameImage>>) -> Vec<Arc<RenderImage>> {
    frames.iter().map(gpu).collect()
}

/// Print where the process's resident memory actually sits.
///
/// The cache snapshot can only account for the frames this crate owns; when
/// RSS rises without any of those numbers moving, the pages belong to a
/// mapping we never see through the allocator API — a driver buffer, a
/// file-backed shader cache, or a large anonymous arena. Reading
/// `/proc/self/smaps` is the only way to tell those apart, and it costs a few
/// megabytes per call, so it runs on the install/debug path only.
#[cfg(all(target_os = "linux", debug_assertions))]
pub(crate) fn log_memory_map_summary() {
    use std::collections::BTreeMap;

    let Ok(text) = std::fs::read_to_string("/proc/self/smaps") else {
        return;
    };
    let mut header = String::new();
    let mut groups: BTreeMap<&str, u64> = BTreeMap::new();
    let mut anonymous: Vec<(u64, String)> = Vec::new();
    for line in text.lines() {
        // Header lines start at column zero with `start-end perms ...`.
        if !line.starts_with(' ') && line.contains('-') {
            header.clear();
            header.push_str(line);
            continue;
        }
        let Some(rest) = line.strip_prefix("Rss:") else {
            continue;
        };
        let Some(kb) = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        if kb == 0 {
            continue;
        }
        let anonymous_mapping = !header.contains('/') && !header.contains('[');
        let key = if header.contains("[heap]") {
            "heap"
        } else if header.contains("/dev/dri") {
            "/dev/dri"
        } else if header.contains('/') {
            "file-backed"
        } else {
            "anon"
        };
        *groups.entry(key).or_default() += kb;
        if anonymous_mapping {
            anonymous.push((kb, header.clone()));
        }
    }
    anonymous.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
    let summary = groups
        .iter()
        .map(|(key, kb)| format!("{key} {:.0} MiB", *kb as f64 / 1024.0))
        .collect::<Vec<_>>()
        .join(", ");
    let largest = anonymous
        .iter()
        .take(3)
        .map(|(kb, header)| {
            let address = header.split_whitespace().next().unwrap_or("?");
            format!("{:.1} MiB @{address}", *kb as f64 / 1024.0)
        })
        .collect::<Vec<_>>()
        .join("; ");
    crate::log_debug!("memory maps: {summary}; largest anon: {largest}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Frame, Rgba, RgbaImage};

    fn frame(color: [u8; 4]) -> Arc<dyn FrameImage> {
        picviewer_core::frame::wrap(Frame::new(RgbaImage::from_pixel(2, 2, Rgba(color))))
    }

    #[test]
    fn gpu_hands_back_the_same_texture_without_copying() {
        init();
        let frame = frame([1, 2, 3, 4]);
        let texture = gpu(&frame);
        assert!(Arc::ptr_eq(&texture, &gpu(&frame)));
        // The trait view and the texture read one buffer: no boundary copy.
        assert_eq!(frame.bgra().as_ptr(), texture.as_bytes(0).unwrap().as_ptr());
    }

    #[test]
    fn distinct_frames_keep_distinct_textures() {
        init();
        let a = frame([1, 2, 3, 4]);
        let b = frame([5, 6, 7, 8]);
        assert!(!Arc::ptr_eq(&gpu(&a), &gpu(&b)));
        let all = gpu_all(vec![a.clone(), b.clone()]);
        assert!(Arc::ptr_eq(&all[0], &gpu(&a)));
        assert!(Arc::ptr_eq(&all[1], &gpu(&b)));
    }

    #[test]
    fn core_resample_output_stays_on_the_gpu_factory() {
        init();
        let source = frame([10, 20, 30, 255]);
        let resized = picviewer_core::resample::resize_frame_image(
            &*source,
            1,
            1,
            picviewer_core::resample::Resample::Nearest,
        )
        .expect("resample");
        assert_eq!(gpu(&resized).size(0).width.0, 1);
    }
}
