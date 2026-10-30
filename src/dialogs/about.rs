//! qView's About window.

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{i18n, theme::LATO};

const LINK: u32 = 0x03A9F4;

pub struct AboutDialog {
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
    /// Mirrors qView's About dialog, which shows the update checker result.
    latest_version: Option<String>,
}

impl AboutDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
            latest_version: None,
        }
    }

    pub fn set_latest_version(&mut self, version: Option<String>, cx: &mut Context<Self>) {
        self.latest_version = version;
        cx.notify();
    }
}

fn link(
    text: &'static str,
    on_click: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .id("about-link")
        .font_family(LATO)
        .text_size(px(13.))
        .text_color(rgb(LINK))
        .cursor_pointer()
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(text)
}

impl gpui_kit::Render for AboutDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("About picViewerApp"));
        }
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }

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
                    // The upstream About screen uses a very large wordmark sized
                    // for "qView". Fit the longer product name on one line.
                    .text_size(px(48.))
                    .child(crate::theme::APP_NAME),
            )
            .child(div().font_family(LATO).text_size(px(21.)).child(format!(
                "{} {}",
                i18n::t("version"),
                crate::theme::APP_VERSION
            )))
            .child(div().h(px(8.)))
            .child(link("interversehq.com/qview", |_, cx| {
                cx.open_url("https://interversehq.com/qview/");
            }))
            .child(div().h(px(18.)))
            .when_some(self.latest_version.clone(), |this, latest| {
                this.child(
                    div()
                        .font_family(LATO)
                        .text_size(px(11.5))
                        .text_color(rgb(LINK))
                        .child(i18n::tf("Latest version: {}", &[&latest])),
                )
            })
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .text_color(rgb(0xE8E8E8))
                    .child(i18n::t("Built with Rust + GPUI"))
                    .child(div().child(i18n::t("UI modelled on qView, source under GPLv3")))
                    .child(div().child(i18n::t(
                        "Icon glyph created by Guilhem from the Noun Project",
                    )))
                    .child(div().child(i18n::t(
                        "Copyright © 2018-2025 jurplel and qView contributors",
                    ))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(11.5))
                    .text_color(rgb(0x8A8A8F))
                    .child(i18n::t("This build is a UI-focused Rust port.")),
            )
    }
}
