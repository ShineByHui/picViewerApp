//! The About window.

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{i18n, theme::LATO};

pub struct AboutDialog {
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
}

impl AboutDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
        }
    }
}

impl gpui_kit::Render for AboutDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("About"));
        }
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let _ = crate::ui::window::ensure_working_color_space(window);

        crate::ui::title_bar::wrap(
            window,
            div()
                .id("about-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(0x212121))
                .text_color(rgb(0xFFFFFF))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        crate::ui::window::hide_window(window);
                    }
                }))
                .px(px(26.))
                .pt(px(20.))
                .pb(px(20.))
                .child(
                    div()
                        .font_family(LATO)
                        .font_weight(gpui_kit::FontWeight::LIGHT)
                        // Fit the longer product name on one line.
                        .text_size(px(48.))
                        .child(crate::theme::APP_DISPLAY_NAME),
                )
                .child(div().font_family(LATO).text_size(px(21.)).child(format!(
                    "{} {}",
                    i18n::t("version"),
                    crate::theme::APP_VERSION
                )))
                .child(div().h(px(8.)))
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(13.))
                        .text_color(rgb(0xE8E8E8))
                        .child(i18n::t("A lightweight, fast image viewer.")),
                )
                .child(div().h(px(18.)))
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(11.5))
                        .line_height(px(17.))
                        .text_color(rgb(0xE8E8E8))
                        .child(i18n::t("Built with Rust + GPUI"))
                        .child(div().child(i18n::t("Open source under GPLv3")))
                        .child(div().child(i18n::t(
                            "Copyright © 2026 picViewerApp contributors",
                        ))),
                )
                .into_any_element(),
            i18n::t("About"),
            crate::theme::Palette::dark_for_window(window),
            0x212121,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}
