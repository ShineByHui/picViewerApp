//! Binds core's renderer-agnostic frames to GPUI textures.
//!
//! `GpuFrameFactory::wrap` moves the decoded buffer into a `RenderImage`
//! without copying; the same `Arc<RenderImage>` then flows to `img()` and
//! `drop_image`, so atlas identity and the eviction/release chain stay exactly
//! as before the core decoupling.

use std::sync::Arc;

use gpui_kit::RenderImage;
use image::Frame;
use picviewer_core::frame::{FrameFactory, FrameImage};

pub struct GpuFrame(pub Arc<RenderImage>);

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
        Arc::new(GpuFrame(Arc::new(RenderImage::new(vec![frame]))))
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