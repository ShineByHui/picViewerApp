pub mod actions;
pub mod app_menu;
pub mod app_state;
mod crash;
mod decode_jobs;
pub mod dialogs;
mod document_cache;
pub mod frame_bridge;
pub mod i18n;
pub mod main_window;
mod menu_model;
pub mod net;
mod preload;
pub mod shortcut_format;
#[cfg(feature = "snapshot")]
pub mod snapshot;
mod temp_file;
pub mod theme;
mod thumbnail_cache;
mod thumbnail_disk;
pub mod ui;
pub mod windows;

// Core logic lives in picviewer-core; re-exported here so `crate::settings`,
// `picviewer::image_document` and the log macros keep their historical paths.
pub use picviewer_core::{
    action_scope, animation, culling, errors, exporter, folder, gallery, histogram, image_document,
    logging, pixel_probe, platform, resample, settings, shortcuts, viewport, workflow,
};
pub use picviewer_core::{log_debug, log_error, log_info, log_warn};

pub fn load_fonts(cx: &mut gpui_kit::App) {
    let _ = cx.text_system().add_fonts(vec![
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Lato-Regular.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Lato-Light.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!(
            "../assets/fonts/MaterialIconsOutlined-Regular.otf"
        )),
    ]);
}
