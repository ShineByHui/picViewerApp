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

/// Decoded frames currently alive anywhere in the process. Memory diagnostics
/// compare it with RSS: a flat count while RSS climbs rules out CPU-side image
/// buffers and points at the GPU texture atlas instead.
static LIVE_FRAMES: AtomicUsize = AtomicUsize::new(0);

pub fn live_frame_count() -> usize {
    LIVE_FRAMES.load(Ordering::Relaxed)
}

pub struct GpuFrame(pub Arc<RenderImage>);

impl GpuFrame {
    /// Wrap a texture while keeping the live-frame counter balanced. Every
    /// construction path must use this so `Drop`'s decrement never underflows.
    pub fn new(image: Arc<RenderImage>) -> Self {
        LIVE_FRAMES.fetch_add(1, Ordering::Relaxed);
        Self(image)
    }
}

impl Drop for GpuFrame {
    fn drop(&mut self) {
        LIVE_FRAMES.fetch_sub(1, Ordering::Relaxed);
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
        return;
    }
    let Some(bytes) = image.as_bytes(0) else {
        return;
    };
    if bytes.len() < 1 << 20 {
        return;
    }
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
