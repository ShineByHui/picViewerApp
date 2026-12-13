//! The bundled app icon as a GPU image, decoded once per process and color
//! mode.
//!
//! Both the guide page and the welcome window show the icon. It goes through
//! the same decode pipeline as any other image so the pixels land in the
//! window's working color space (Display P3 on macOS); uploading raw sRGB bytes
//! into the P3-tagged layer would shift the icon's colours.

use crate::frame_bridge::gpu;
use crate::image_document::{ColorSpaceMode, ImageDocument};
use gpui_kit::RenderImage;
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

pub fn app_icon(mode: ColorSpaceMode) -> Option<Arc<RenderImage>> {
    thread_local! {
        static ICON: RefCell<Option<(ColorSpaceMode, Arc<RenderImage>)>> = const { RefCell::new(None) };
    }
    ICON.with(|cell| {
        if let Some((cached_mode, icon)) = cell.borrow().as_ref()
            && *cached_mode == mode
        {
            return Some(icon.clone());
        }
        let document = ImageDocument::load_from_bytes(
            Path::new("icon.png"),
            include_bytes!("../../assets/icon.png"),
            mode,
        )
        .ok()?;
        let frame = document.first_render()?;
        let resized = crate::resample::resize_frame_image(
            &*frame,
            256,
            256,
            crate::resample::Resample::Smooth,
        )?;
        let icon = gpu(&resized);
        *cell.borrow_mut() = Some((mode, icon.clone()));
        Some(icon)
    })
}
