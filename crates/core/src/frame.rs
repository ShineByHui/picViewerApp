//! Renderer-agnostic decoded frames.
//!
//! Core stores and hands out `Arc<dyn FrameImage>`; the application binds its
//! renderer's frame type once at startup via [`set_frame_factory`]. Without a
//! registration (core tests, fuzz targets) frames stay plain CPU buffers, so
//! nothing here links a windowing system.

use std::{
    any::Any,
    sync::{Arc, OnceLock},
};

use image::{Frame, RgbaImage};

/// One decoded frame in BGRA byte order.
pub trait FrameImage: Send + Sync + 'static {
    /// Width * height * 4 bytes, blue first.
    fn bgra(&self) -> &[u8];
    fn size(&self) -> (u32, u32);
    /// Lets the application recover its concrete frame type at the boundary.
    fn as_any(&self) -> &dyn Any;
}

/// Wraps decoded pixels in the renderer's frame type. Implementations must
/// take ownership of the buffer without copying it.
pub trait FrameFactory: Send + Sync + 'static {
    fn wrap(&self, frame: Frame) -> Arc<dyn FrameImage>;
}

static FACTORY: OnceLock<Arc<dyn FrameFactory>> = OnceLock::new();

/// Bind the process-wide frame factory. Called once by the application before
/// the first decode; later calls (test harnesses re-initialising) are no-ops.
pub fn set_frame_factory(factory: Arc<dyn FrameFactory>) {
    let _ = FACTORY.set(factory);
}

/// Wrap decoded pixels with the registered factory (CPU fallback when the
/// application has not bound one).
pub fn wrap(frame: Frame) -> Arc<dyn FrameImage> {
    // The CPU fallback must not occupy the OnceLock: a decode that races
    // ahead of app startup (unit tests, headless probes) would otherwise pin
    // the process to CPU frames and make the later GPU registration a no-op.
    match FACTORY.get() {
        Some(factory) => factory.wrap(frame),
        None => CpuFrameFactory.wrap(frame),
    }
}

struct CpuFrameFactory;

impl FrameFactory for CpuFrameFactory {
    fn wrap(&self, frame: Frame) -> Arc<dyn FrameImage> {
        Arc::new(CpuFrame(frame.into_buffer()))
    }
}

/// Fallback frame for unregistered processes: owns the BGRA buffer directly.
struct CpuFrame(RgbaImage);

impl FrameImage for CpuFrame {
    fn bgra(&self) -> &[u8] {
        self.0.as_raw()
    }

    fn size(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn default_factory_keeps_bytes_and_size() {
        let frame = wrap(Frame::new(RgbaImage::from_pixel(3, 2, Rgba([1, 2, 3, 4]))));
        assert_eq!(frame.size(), (3, 2));
        assert_eq!(&frame.bgra()[..4], &[1, 2, 3, 4]);
    }
}
