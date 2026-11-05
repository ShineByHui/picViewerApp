pub mod actions;
pub mod animation;
pub mod app_menu;
pub mod app_state;
pub mod dialogs;
pub mod errors;
pub mod exporter;
pub mod folder;
pub mod i18n;
pub mod image_document;
pub mod logging;
pub mod main_window;
mod migration;
pub mod net;
pub mod platform;
pub mod resample;
pub mod settings;
pub mod shortcuts;
#[cfg(feature = "snapshot")]
pub mod snapshot;
mod temp_file;
pub mod theme;
pub mod ui;
pub mod viewport;
pub mod windows;

pub fn load_fonts(cx: &mut gpui_kit::App) {
    let _ = cx.text_system().add_fonts(vec![
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Lato-Regular.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Lato-Light.ttf")),
        std::borrow::Cow::Borrowed(include_bytes!(
            "../assets/fonts/MaterialIconsOutlined-Regular.otf"
        )),
    ]);
}
