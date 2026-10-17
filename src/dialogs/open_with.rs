//! A lightweight stand-in for qView's "Open With" application picker.

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{
    theme::{MATERIAL_ICONS, Palette},
    ui::widgets,
};

const APPS: &[(&str, &str, &str)] = &[
    ("Preview", "\u{e8b6}", "System"),
    ("Photos", "\u{e3f4}", "System"),
    ("Quick Look", "\u{e8b6}", "System"),
    ("Safari", "\u{e8b6}", "System"),
];

pub struct OpenWithDialog {
    selected: usize,
    focus_handle: FocusHandle,
    first_frame: bool,
    focus_requested: bool,
}

impl OpenWithDialog {
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        self.focus_requested = true;
        cx.notify();
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            selected: 0,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            focus_requested: true,
        }
    }
}

impl gpui_kit::Render for OpenWithDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
        }
        if self.focus_requested {
            self.focus_requested = false;
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);
        let mut list = div()
            .id("open-with-list")
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(palette.table_border))
            .bg(rgb(palette.control_bg))
            .overflow_y_scroll();

        for (index, (name, glyph, subtitle)) in APPS.iter().enumerate() {
            let selected = index == self.selected;
            list = list.child(
                div()
                    .id(("open-with-row", index as u64))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(px(38.))
                    .px(px(9.))
                    .bg(rgb(if selected {
                        palette.selection
                    } else {
                        palette.control_bg
                    }))
                    .text_color(rgb(if selected {
                        palette.on_accent
                    } else {
                        palette.text
                    }))
                    .cursor_pointer()
                    .on_click(
                        cx.listener(move |this, _: &gpui_kit::ClickEvent, _window, cx| {
                            this.selected = index;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .font_family(MATERIAL_ICONS)
                            .text_size(px(20.))
                            .child(*glyph),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(13.)).child(*name))
                            .child(div().text_size(px(11.)).opacity(0.7).child(*subtitle)),
                    ),
            );
        }

        div()
            .id("open-with-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.window_bg))
            .text_color(rgb(palette.text))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                if event.keystroke.key == "escape" {
                    crate::ui::window::hide_window(window);
                }
            }))
            .p(px(16.))
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.text))
                    .child("Choose an application to open the image with:"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(widgets::button(
                        cx,
                        "open-with-cancel",
                        "Cancel",
                        false,
                        true,
                        palette,
                        |_this, window, _cx| window.remove_window(),
                    ))
                    .child(widgets::button(
                        cx,
                        "open-with-open",
                        "Open",
                        true,
                        true,
                        palette,
                        |this, window, _cx| {
                            eprintln!(
                                "picViewerApp: launching {} is part of the file-operations stage.",
                                APPS[this.selected].0
                            );
                            crate::ui::window::hide_window(window);
                        },
                    )),
            )
    }
}
