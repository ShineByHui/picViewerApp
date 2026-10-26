//! Colours and metrics approximating qView's native appearance.
//!
//! The main viewer always paints qView's dark canvas (`#212121`); dialogs
//! follow the window's light/dark appearance like Qt's native dialogs do.

use gpui_kit::{Window, WindowAppearance, rgb, rgba};

pub const APP_NAME: &str = "picViewerApp";
/// Single-sourced from `Cargo.toml`: `--version`, the About dialog, the config
/// version stamp and the packaging scripts all read this, so bumping the crate
/// version is enough to move every one of them.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const VIEWER_BG: u32 = 0x212121;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub window_bg: u32,
    pub content_bg: u32,
    pub sidebar_bg: u32,
    pub text: u32,
    pub secondary_text: u32,
    pub disabled_text: u32,
    pub separator: u32,
    pub control_bg: u32,
    pub control_border: u32,
    pub control_border_focus: u32,
    pub button_bg: u32,
    pub button_border: u32,
    pub button_hover: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub selection: u32,
    pub menu_bg: u32,
    pub menu_border: u32,
    pub menu_separator: u32,
    pub hover: u32,
    pub table_header: u32,
    pub table_border: u32,
    pub field_text: u32,
    pub caret: u32,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            window_bg: 0xECECEC,
            content_bg: 0xECECEC,
            sidebar_bg: 0xE2E2E2,
            text: 0x1D1D1F,
            secondary_text: 0x5F5F64,
            disabled_text: 0xA0A0A5,
            separator: 0xC8C8CC,
            control_bg: 0xFFFFFF,
            control_border: 0xB8B8BD,
            control_border_focus: 0x0A84FF,
            button_bg: 0xFBFBFB,
            button_border: 0xC2C2C7,
            button_hover: 0xF0F0F0,
            accent: 0x0A84FF,
            on_accent: 0xFFFFFF,
            selection: 0x0A84FF,
            menu_bg: 0xF6F6F6,
            menu_border: 0xBEBEC3,
            menu_separator: 0xD4D4D8,
            hover: 0x0A84FF,
            table_header: 0xF2F2F4,
            table_border: 0xD1D1D6,
            field_text: 0x1D1D1F,
            caret: 0x1D1D1F,
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            window_bg: 0x2B2B2D,
            content_bg: 0x2B2B2D,
            sidebar_bg: 0x242426,
            text: 0xF2F2F7,
            secondary_text: 0xAEAEB2,
            disabled_text: 0x6E6E73,
            separator: 0x48484A,
            control_bg: 0x3A3A3C,
            control_border: 0x545457,
            control_border_focus: 0x0A84FF,
            button_bg: 0x3A3A3C,
            button_border: 0x545457,
            button_hover: 0x48484C,
            accent: 0x0A84FF,
            on_accent: 0xFFFFFF,
            selection: 0x0A84FF,
            menu_bg: 0x2C2C2E,
            menu_border: 0x3F3F42,
            menu_separator: 0x3F3F42,
            hover: 0x0A84FF,
            table_header: 0x323234,
            table_border: 0x48484A,
            field_text: 0xF2F2F7,
            caret: 0xF2F2F7,
        }
    }

    pub fn for_window(window: &Window) -> Self {
        match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            _ => Self::light(),
        }
    }

    pub fn bg(self, color: u32) -> gpui_kit::Hsla {
        rgb(color).into()
    }

    pub fn translucent(self, color: u32, alpha: u8) -> gpui_kit::Hsla {
        let r = (color >> 16) as u8;
        let g = (color >> 8) as u8;
        let b = color as u8;
        rgba(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | alpha as u32).into()
    }
}

/// Font used by the qView-style welcome/about screens.
pub const LATO: &str = "Lato";
/// Material Icons Outlined font shipped with qView.
pub const MATERIAL_ICONS: &str = "Material Icons Outlined";

pub mod icons {
    pub const WINDOW: &str = "\u{e069}";
    pub const IMAGE: &str = "\u{e3f4}";
    pub const TUNE: &str = "\u{e429}";
    pub const KEYBOARD: &str = "\u{e312}";
    pub const FOLDER_OPEN: &str = "\u{e2c8}";
    pub const LINK: &str = "\u{e157}";
    pub const HISTORY: &str = "\u{e889}";
    pub const OPEN_IN_NEW: &str = "\u{e89e}";
    pub const INFO: &str = "\u{e88e}";
    pub const EDIT: &str = "\u{e3c9}";
    pub const DELETE: &str = "\u{e872}";
    pub const CHEVRON_LEFT: &str = "\u{e5cb}";
    pub const CHEVRON_RIGHT: &str = "\u{e5cc}";
    pub const ZOOM_IN: &str = "\u{e8ff}";
    pub const ZOOM_OUT: &str = "\u{e900}";
    pub const SETTINGS: &str = "\u{e8b8}";
    pub const HELP: &str = "\u{e887}";
    pub const HELP_OUTLINE: &str = "\u{e8fd}";
    pub const CONTENT_COPY: &str = "\u{e14d}";
    pub const CONTENT_PASTE: &str = "\u{e14f}";
    pub const UNDO: &str = "\u{e166}";
    pub const FULLSCREEN: &str = "\u{e5d0}";
    pub const FULLSCREEN_EXIT: &str = "\u{e5d1}";
    pub const ROTATE_RIGHT: &str = "\u{e41a}";
    pub const ROTATE_LEFT: &str = "\u{e419}";
    pub const FLIP: &str = "\u{e3e8}";
    pub const PLAY: &str = "\u{e037}";
    pub const PAUSE: &str = "\u{e034}";
    pub const STOP: &str = "\u{e047}";
    pub const SKIP_NEXT: &str = "\u{e044}";
    pub const SAVE: &str = "\u{e161}";
    pub const FIRST: &str = "\u{e5dc}";
    pub const LAST: &str = "\u{e5dd}";
    pub const PREV: &str = "\u{e5cb}";
    pub const NEXT: &str = "\u{e5cc}";
    pub const SHUFFLE: &str = "\u{e043}";
    pub const CHECK: &str = "\u{e5ca}";
    pub const CLOSE: &str = "\u{e5cd}";
    pub const MINIMIZE: &str = "\u{e931}";
    pub const ZOOM_WINDOW: &str = "\u{e8a8}";
    pub const ARROW_DROP_DOWN: &str = "\u{e5c5}";
    pub const ARROW_UP: &str = "\u{e5d8}";
    pub const ARROW_DOWN: &str = "\u{e5db}";
    pub const ARROW_DROP_UP: &str = "\u{e5c7}";
    pub const ADD: &str = "\u{e145}";
    pub const REMOVE: &str = "\u{e15b}";
}
