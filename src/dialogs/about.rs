//! The About window: app identity, author and project page.
//!
//! Shares the always-dark surface language of the welcome window: an identity
//! row with the icon and version, a one-line tagline, and a single inset card
//! holding the author and a clickable repository row. Footer credits stay in
//! quiet metadata type so the identity and repository link carry the page.

use gpui_kit::{
    AnyElement, ClickEvent, Context, FocusHandle, IntoElement, KeyDownEvent, ObjectFit, Role,
    Window, div, img, prelude::*, px, rgb,
};

use crate::{
    app_state, i18n,
    image_document::ColorSpaceMode,
    theme::{APP_DISPLAY_NAME, APP_VERSION, LATO, Palette},
    ui::app_icon::app_icon,
};

const AUTHOR: &str = "ShineByHui";
const REPOSITORY_URL: &str = "https://github.com/ShineByHui/picViewerApp";
const REPOSITORY_LABEL: &str = "GitHub";

const BACKGROUND: u32 = 0x1C1C1E;
const INK: u32 = 0xF5F5F7;
const MUTED: u32 = 0x98989D;
const FOOTER_INK: u32 = 0x86868B;
const CARD_BG: u32 = 0xFFFFFF0A;
const CARD_BORDER: u32 = 0xFFFFFF14;
const ROW_DIVIDER: u32 = 0xFFFFFF12;
const ROW_HOVER: u32 = 0xFFFFFF0F;
const ROW_INK: u32 = 0xD6D6DB;

const PAGE_PADDING_X: f32 = 28.;
const ICON_SIZE: f32 = 46.;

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
            applied_language: i18n::language(),
        }
    }

    /// Icon, product name and version, matching the welcome identity row.
    fn identity(mode: ColorSpaceMode) -> AnyElement {
        let mut row = div().flex().items_center().gap(px(12.));
        if let Some(icon) = app_icon(mode) {
            row = row.child(
                img(icon)
                    .size(px(ICON_SIZE))
                    .object_fit(ObjectFit::Contain)
                    .rounded(px(11.)),
            );
        }
        row.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(INK))
                        .child(APP_DISPLAY_NAME),
                )
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child(APP_VERSION),
                ),
        )
        .into_any_element()
    }

    /// Author and repository as rows of one card, with the repository row
    /// opening the system browser.
    fn info_card(palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let author_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(14.))
            .py(px(9.))
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .child(i18n::t("Author")),
            )
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(12.5))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(rgb(ROW_INK))
                    .child(AUTHOR),
            );

        let repository_row = div()
            .id("about-repository")
            .role(Role::Link)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(14.))
            .py(px(9.))
            .cursor_pointer()
            .hover(move |style| style.bg(gpui_kit::rgba(ROW_HOVER)))
            .on_click(cx.listener(|_this, _: &ClickEvent, _window, cx| {
                if let Err(error) = crate::platform::current().open_url(REPOSITORY_URL) {
                    crate::windows::open_alert(cx, crate::ui::error_text::file_op_message(&error));
                }
            }))
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .child(REPOSITORY_LABEL),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .font_family(LATO)
                    .text_size(px(12.))
                    .text_color(rgb(palette.accent))
                    .child(REPOSITORY_URL),
            );

        div()
            .flex()
            .flex_col()
            .rounded(px(11.))
            .border_1()
            .border_color(gpui_kit::rgba(CARD_BORDER))
            .bg(gpui_kit::rgba(CARD_BG))
            .overflow_hidden()
            .child(author_row)
            .child(
                div()
                    .px(px(14.))
                    .child(div().h(px(1.)).w_full().bg(gpui_kit::rgba(ROW_DIVIDER))),
            )
            .child(repository_row)
            .into_any_element()
    }

    /// Build credits and license line, kept quiet at the bottom edge.
    fn footer() -> AnyElement {
        let line = |text: gpui_kit::SharedString| {
            div()
                .font_family(LATO)
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(rgb(FOOTER_INK))
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(line(i18n::t("Built with Rust + GPUI")))
            .child(line(i18n::t("Open source under GPLv3")))
            .child(
                div()
                    .mt(px(4.))
                    .child(line(i18n::t("Copyright © 2026 picViewerApp contributors"))),
            )
            .into_any_element()
    }
}

impl gpui_kit::Render for AboutDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, "About");
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let _ = crate::ui::window::ensure_working_color_space(window);
        let palette = Palette::dark_for_window(window);
        let mode =
            ColorSpaceMode::from_setting(app_state::state(cx).settings().color_space_conversion);

        crate::ui::title_bar::wrap(
            window,
            div()
                .id("about-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(BACKGROUND))
                .text_color(rgb(INK))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        crate::ui::window::hide_window(window);
                    }
                }))
                .px(px(PAGE_PADDING_X))
                .pt(px(22.))
                .pb(px(20.))
                .child(Self::identity(mode))
                .child(div().h(px(16.)))
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(rgb(MUTED))
                        .child(i18n::t("A lightweight, fast image viewer.")),
                )
                .child(div().h(px(18.)))
                .child(Self::info_card(palette, cx))
                .child(div().flex_1().min_h(px(14.)))
                .child(Self::footer())
                .into_any_element(),
            i18n::t("About"),
            palette,
            BACKGROUND,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}
