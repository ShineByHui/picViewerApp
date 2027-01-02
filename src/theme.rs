//! Colours and metrics approximating qView's native appearance.
//!
//! The main viewer always paints qView's dark canvas (`#212121`); dialogs
//! follow the window's light/dark appearance like Qt's native dialogs do.

use std::cell::RefCell;

use gpui_kit::{Window, WindowAppearance, rgb};

pub use picviewer_core::consts::{APP_DISPLAY_NAME, APP_NAME, APP_VERSION, VIEWER_BG};

/// Must match the name of the installed `.desktop` file (without the
/// extension) so Wayland and X11 window managers can associate the window with
/// its icon and file associations.
pub const APP_ID: &str = "com.picviewerapp.PicViewerApp";

/// Snapshot-only dark override; see [`Palette::for_window`].
#[cfg(feature = "snapshot")]
static DARK_APPEARANCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Force every window's palette dark (or back to auto) in headless captures.
#[cfg(feature = "snapshot")]
pub fn set_dark_appearance_override(dark: bool) {
    DARK_APPEARANCE.store(dark, std::sync::atomic::Ordering::Relaxed);
}

/// Process-wide "Force dark mode" override, synced from the saved setting at
/// startup and whenever the Settings dialog applies changes.
///
/// macOS also swaps the window's `NSAppearance`; Windows and Linux have no
/// portable window-appearance override, so their dialogs and window chrome
/// take their palette from here instead of the system appearance.
static FORCE_DARK_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_force_dark_mode(dark: bool) {
    FORCE_DARK_MODE.store(dark, std::sync::atomic::Ordering::Relaxed);
}

/// App name as the window title shows it: `PicViewerApp 7.0.100`.
pub fn app_title() -> String {
    format!("{APP_DISPLAY_NAME} {APP_VERSION}")
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Window title bar while the window is active (Adwaita-style: a shade
    /// away from the content).
    pub header_bg: u32,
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
    /// Grouped-settings surface (cards) and its hairline border.
    pub card_bg: u32,
    pub card_border: u32,
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            header_bg: 0xDDDDDD,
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
            hover: 0xDCDCE0,
            table_header: 0xF2F2F4,
            table_border: 0xD1D1D6,
            field_text: 0x1D1D1F,
            caret: 0x1D1D1F,
            card_bg: 0xFFFFFF,
            card_border: 0xE3E3E7,
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            header_bg: 0x3A3A3C,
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
            hover: 0x3A3A3C,
            table_header: 0x323234,
            table_border: 0x48484A,
            field_text: 0xF2F2F7,
            caret: 0xF2F2F7,
            card_bg: 0x323234,
            card_border: 0x3F3F42,
        }
    }

    pub fn for_window(window: &Window) -> Self {
        // Headless captures run on GPUI's test platform, whose windows never
        // deliver appearance changes; the snapshot walkthrough forces dark.
        #[cfg(feature = "snapshot")]
        if DARK_APPEARANCE.load(std::sync::atomic::Ordering::Relaxed) {
            return working_palette(window, Self::dark());
        }
        let dark = FORCE_DARK_MODE.load(std::sync::atomic::Ordering::Relaxed)
            || matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
        let base = if dark { Self::dark() } else { Self::light() };
        working_palette(window, base)
    }

    /// Welcome/About stay dark regardless of the system appearance, but their
    /// colors still have to match the window's working color space.
    pub fn dark_for_window(window: &Window) -> Self {
        working_palette(window, Self::dark())
    }

    pub fn bg(self, color: u32) -> gpui_kit::Hsla {
        rgb(color).into()
    }
}

/// Convert a palette into the window's working color space (Display P3 on
/// macOS) before it is painted. The converted light/dark palettes are cached
/// per thread; every render asks for one.
fn working_palette(window: &Window, base: Palette) -> Palette {
    if !crate::ui::window::ensure_working_color_space(window) {
        return base;
    }
    thread_local! {
        static CONVERTED: RefCell<Option<(Palette, Palette)>> = const { RefCell::new(None) };
    }
    CONVERTED.with(|cache| {
        let mut cache = cache.borrow_mut();
        let (light, dark) = cache.get_or_insert_with(|| {
            (
                palette_in_working_space(Palette::light()),
                palette_in_working_space(Palette::dark()),
            )
        });
        if base.dark { *dark } else { *light }
    })
}

fn palette_in_working_space(mut palette: Palette) -> Palette {
    let mut colors = [
        palette.window_bg,
        palette.content_bg,
        palette.sidebar_bg,
        palette.text,
        palette.secondary_text,
        palette.disabled_text,
        palette.separator,
        palette.control_bg,
        palette.control_border,
        palette.control_border_focus,
        palette.button_bg,
        palette.button_border,
        palette.button_hover,
        palette.accent,
        palette.on_accent,
        palette.selection,
        palette.menu_bg,
        palette.menu_border,
        palette.menu_separator,
        palette.hover,
        palette.table_header,
        palette.table_border,
        palette.field_text,
        palette.caret,
        palette.header_bg,
        palette.card_bg,
        palette.card_border,
    ];
    crate::image_document::convert_ui_colors(&mut colors);
    palette.window_bg = colors[0];
    palette.content_bg = colors[1];
    palette.sidebar_bg = colors[2];
    palette.text = colors[3];
    palette.secondary_text = colors[4];
    palette.disabled_text = colors[5];
    palette.separator = colors[6];
    palette.control_bg = colors[7];
    palette.control_border = colors[8];
    palette.control_border_focus = colors[9];
    palette.button_bg = colors[10];
    palette.button_border = colors[11];
    palette.button_hover = colors[12];
    palette.accent = colors[13];
    palette.on_accent = colors[14];
    palette.selection = colors[15];
    palette.menu_bg = colors[16];
    palette.menu_border = colors[17];
    palette.menu_separator = colors[18];
    palette.hover = colors[19];
    palette.table_header = colors[20];
    palette.table_border = colors[21];
    palette.field_text = colors[22];
    palette.caret = colors[23];
    palette.header_bg = colors[24];
    palette.card_bg = colors[25];
    palette.card_border = colors[26];
    palette
}

/// Convert an opaque sRGB color (e.g. the viewer background setting) into the
/// window's working color space.
pub fn display_color(window: &Window, color: u32) -> u32 {
    if crate::ui::window::ensure_working_color_space(window) {
        crate::image_document::convert_ui_color(color)
    } else {
        color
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
    pub const PUSH_PIN: &str = "\u{e8f1}";
    pub const SKIP_NEXT: &str = "\u{e044}";
    pub const SAVE: &str = "\u{e161}";
    pub const FIRST: &str = "\u{e5dc}";
    pub const LAST: &str = "\u{e5dd}";
    pub const PREV: &str = "\u{e5cb}";
    pub const NEXT: &str = "\u{e5cc}";
    pub const SHUFFLE: &str = "\u{e043}";
    pub const SEARCH: &str = "\u{e8b6}";
    /// Eyedropper glyph used by the View menu's Color Picker item.
    pub const COLORIZE: &str = "\u{e3b8}";
    pub const SYNC: &str = "\u{e627}";
    pub const CHECK: &str = "\u{e5ca}";
    pub const CLOSE: &str = "\u{e5cd}";
    pub const MINIMIZE: &str = "\u{e931}";
    pub const MAXIMIZE: &str = "\u{e3c6}";
    pub const RESTORE: &str = "\u{e3c8}";
    pub const ZOOM_WINDOW: &str = "\u{e8a8}";
    pub const ARROW_DROP_DOWN: &str = "\u{e5c5}";
    pub const ARROW_UP: &str = "\u{e5d8}";
    pub const ARROW_DOWN: &str = "\u{e5db}";
    pub const ARROW_DROP_UP: &str = "\u{e5c7}";
    pub const ADD: &str = "\u{e145}";
    pub const REMOVE: &str = "\u{e15b}";
    pub const VIEW_SIDEBAR: &str = "\u{e8f4}";
    pub const GRID_VIEW: &str = "\u{e9b0}";
    pub const COMPARE: &str = "\u{e3b9}";
    /// Checklist with check/cross rows: the view menu's Culling icon.
    pub const RULE: &str = "\u{f1c2}";
    /// Window with a bottom strip: the view menu's quick action bar icon.
    pub const DOCK: &str = "\u{e30e}";
}

/// Lucide icons (ISC, see `THIRD_PARTY_NOTICES.md`) as inline SVG, rendered
/// through GPUI's `svg().data()` alpha-mask path and tinted by `text_color`.
/// Used by the title bar action buttons, where the Material font glyphs read
/// too thin at 16px.
pub mod lucide {
    pub const PLAY: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><polygon points=\"6 3 20 12 6 21 6 3\"/></svg>";
    pub const SQUARE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/></svg>";
    pub const PIN: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M12 17v5\"/><path d=\"M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z\"/></svg>";
    pub const ZOOM_IN: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"11\" cy=\"11\" r=\"8\"/><path d=\"m21 21-4.3-4.3\"/><path d=\"M11 8v6\"/><path d=\"M8 11h6\"/></svg>";
    pub const ZOOM_OUT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"11\" cy=\"11\" r=\"8\"/><path d=\"m21 21-4.3-4.3\"/><path d=\"M8 11h6\"/></svg>";
    pub const FIT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M8 3v3a2 2 0 0 1-2 2H3\"/><path d=\"M21 8h-3a2 2 0 0 1-2-2V3\"/><path d=\"M3 16h3a2 2 0 0 1 2 2v3\"/><path d=\"M16 21v-3a2 2 0 0 1 2-2h3\"/></svg>";
    pub const PREV: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m12 8-4 4 4 4\"/><path d=\"M16 12H8\"/></svg>";
    pub const NEXT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m12 16 4-4-4-4\"/><path d=\"M8 12h8\"/></svg>";
    pub const ROTATE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8\"/><path d=\"M21 3v5h-5\"/></svg>";
    pub const CROP: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M6 2v14a2 2 0 0 0 2 2h14\"/><path d=\"M18 22V8a2 2 0 0 0-2-2H2\"/></svg>";
    pub const MIRROR: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m3 7 5 5-5 5V7\"/><path d=\"m21 7-5 5 5 5V7\"/><path d=\"M12 20v2\"/><path d=\"M12 14v2\"/><path d=\"M12 8v2\"/><path d=\"M12 2v2\"/></svg>";
    pub const TRASH: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M3 6h18\"/><path d=\"M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6\"/><path d=\"M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2\"/><line x1=\"10\" x2=\"10\" y1=\"11\" y2=\"17\"/><line x1=\"14\" x2=\"14\" y1=\"11\" y2=\"17\"/></svg>";
    pub const INFO: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M12 16v-4\"/><path d=\"M12 8h.01\"/></svg>";
    pub const MORE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"1\"/><circle cx=\"19\" cy=\"12\" r=\"1\"/><circle cx=\"5\" cy=\"12\" r=\"1\"/></svg>";
    /// Panel-left with two dots in the rail, matching Picview's sidebar toggle.
    pub const PANEL_LEFT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"M9 3v18\"/><path d=\"M6 8h.01\"/><path d=\"M6 12h.01\"/></svg>";
    pub const CHEVRON_LEFT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m15 18-6-6 6-6\"/></svg>";
    pub const CHEVRON_RIGHT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m9 18 6-6-6-6\"/></svg>";
}

/// Colors shared by the floating overlays: the bottom quick bar, the crop
/// window's toolbar and its review bar. One definition each so the bars cannot
/// drift apart (they are supposed to look like the same control).
pub mod overlay {
    /// Charcoal float behind the quick bar and the crop toolbars.
    pub const BAR_BG: u32 = 0x1C1C1EE6;
    /// Hover tint laid over `LABEL_COLOR`'s RGB with its own alpha.
    pub const HOVER_TINT: u32 = 0x24;
    /// Hairline between button groups.
    pub const SEPARATOR: u32 = 0xFFFFFF33;
    /// Icon and label color on the dark float.
    pub const LABEL_COLOR: u32 = 0xFFFFFF;
    /// Icon and label color for a disabled button.
    pub const DISABLED_COLOR: u32 = 0x8A8A8F;
    /// Picview's cyan-blue accent for active toggles and selections.
    pub const ACCENT: u32 = 0x29B3E7;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Menus draw the selected row with `accent`; hover must not reuse that
    /// color or an open dropdown shows two identical highlights.
    #[test]
    fn menu_hover_differs_from_the_selected_accent() {
        for palette in [Palette::light(), Palette::dark()] {
            assert_ne!(palette.hover, palette.accent);
        }
    }
}
