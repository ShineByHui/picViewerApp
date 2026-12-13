//! qView's first-launch welcome window, restyled.
//!
//! qView stacks a 56pt "Welcome" label over a plain bullet list. This version
//! keeps the same four strings — it is a greeting, not a feature showcase —
//! but rebuilds the page around them: an identity row with the app icon and
//! version, a compact statement, the three hints as rows of one card, and a
//! single primary action. The window stays dark regardless of the system
//! appearance, like qView's.

use gpui_kit::{
    AnyElement, ClickEvent, Context, FocusHandle, IntoElement, KeyDownEvent, ObjectFit, Role,
    Window, div, img, prelude::*, px, rgb,
};

use crate::actions::Open;
use crate::app_state;
use crate::i18n;
use crate::image_document::ColorSpaceMode;
use crate::theme::{APP_DISPLAY_NAME, APP_VERSION, LATO, Palette};
use crate::ui::app_icon::app_icon;

/// Surface, ink and hairlines of the always-dark page.
const BACKGROUND: u32 = 0x1C1C1E;
const INK: u32 = 0xF5F5F7;
const MUTED: u32 = 0x98989D;
const CARD_BG: u32 = 0xFFFFFF0A;
const CARD_BORDER: u32 = 0xFFFFFF14;
const ROW_DIVIDER: u32 = 0xFFFFFF12;
const ROW_INK: u32 = 0xD6D6DB;

const PAGE_PADDING_X: f32 = 30.;
const ICON_SIZE: f32 = 38.;

pub struct WelcomeDialog {
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
}

impl WelcomeDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: i18n::language(),
        }
    }

    /// Icon, product name and version: the page's identity line.
    fn identity(mode: ColorSpaceMode) -> AnyElement {
        let mut row = div().flex().items_center().gap(px(11.));
        if let Some(icon) = app_icon(mode) {
            row = row.child(
                img(icon)
                    .size(px(ICON_SIZE))
                    .object_fit(ObjectFit::Contain)
                    .rounded(px(9.)),
            );
        }
        row.child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(15.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(INK))
                        .child(APP_DISPLAY_NAME),
                )
                .child(
                    div()
                        .font_family(LATO)
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(APP_VERSION),
                ),
        )
        .into_any_element()
    }

    /// The three hints as rows of one card, divided by hairlines instead of
    /// bullet glyphs: the same content, read as a list rather than a paragraph.
    fn hints(palette: Palette) -> AnyElement {
        let hints = [
            "Drop images or folders onto the window",
            "Double-click the image to toggle fullscreen",
            "Scroll to zoom, drag to pan",
        ];
        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(gpui_kit::rgba(CARD_BORDER))
            .bg(gpui_kit::rgba(CARD_BG))
            .overflow_hidden();
        for (index, hint) in hints.iter().enumerate() {
            if index > 0 {
                // Inset to the text column, not the card edge: the divider then
                // starts where the hint text does, so the rows read as one
                // aligned column. The wrapper carries the padding because a
                // bare 1px rule has no intrinsic width to stretch inside it.
                card = card.child(
                    div()
                        .pl(px(29.))
                        .pr(px(14.))
                        .child(div().h(px(1.)).w_full().bg(gpui_kit::rgba(ROW_DIVIDER))),
                );
            }
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(8.))
                    .child(div().size(px(5.)).rounded(px(2.5)).bg(rgb(palette.accent)))
                    .child(
                        div()
                            .flex_1()
                            .font_family(LATO)
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(ROW_INK))
                            .child(i18n::t(hint)),
                    ),
            );
        }
        card.into_any_element()
    }

    /// Primary action: open a file through the viewer's own open dialog and
    /// dismiss the greeting. Sized as a footer action rather than a full-width
    /// bar: the page is a greeting, not a call-to-action screen.
    fn open_button(palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let label = i18n::t("Choose File to Open");
        div()
            .id("welcome-open")
            .role(Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .justify_center()
            .h(px(28.))
            .px(px(14.))
            .flex_none()
            .rounded(px(7.))
            .bg(rgb(palette.accent))
            .font_family(LATO)
            .text_size(px(12.5))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(palette.on_accent))
            .cursor_pointer()
            .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(Open), cx);
                crate::ui::window::hide_window(window);
            }))
            .child(label)
            .into_any_element()
    }

    /// Footer line: what the viewer reads on the left, the action on the right.
    fn footer(palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    // Let the hint shrink and wrap instead of pushing the
                    // action out of the frame: its min-content width is the
                    // whole format list, which is wider than the footer.
                    .min_w(px(0.))
                    .font_family(LATO)
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(rgb(MUTED))
                    .child(i18n::t(
                        "Supports JPG, PNG, GIF, WEBP, SVG, HEIC, AVIF and more.",
                    )),
            )
            .child(Self::open_button(palette, cx))
            .into_any_element()
    }
}

impl gpui_kit::Render for WelcomeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, "Welcome");
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::dark_for_window(window);
        let mode =
            ColorSpaceMode::from_setting(app_state::state(cx).settings().color_space_conversion);

        let content = div()
            .id("welcome-window")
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
            .pt(px(20.))
            .pb(px(20.))
            .child(Self::identity(mode))
            .child(div().h(px(20.)))
            .child(
                div()
                    .font_family(LATO)
                    .text_size(px(24.))
                    .line_height(px(30.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(rgb(INK))
                    .child(i18n::t("Welcome")),
            )
            .child(
                div()
                    .mt(px(5.))
                    .font_family(LATO)
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .text_color(rgb(MUTED))
                    .child(i18n::t("A lightweight, fast image viewer.")),
            )
            .child(div().h(px(18.)))
            .child(Self::hints(palette))
            // The footer is pinned to the bottom edge. The stretch above it is
            // breathing room between the card and the action; the footer's own
            // hint keeps the bottom edge from reading as empty.
            .child(div().flex_1().min_h(px(14.)))
            .child(Self::footer(palette, cx))
            .into_any_element();

        // The welcome window is always dark, so its title bar is too.
        crate::ui::title_bar::wrap(
            window,
            content,
            i18n::t("Welcome"),
            palette,
            BACKGROUND,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}
