//! Native-looking confirmation dialog (qView uses QMessageBox).

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::theme::Palette;

pub struct MessageDialog {
    message: String,
    checkbox_label: Option<String>,
    checked: bool,
    confirm_label: &'static str,
    focus_handle: FocusHandle,
    first_frame: bool,
    focus_requested: bool,
}

impl MessageDialog {
    pub fn new(
        message: String,
        checkbox_label: Option<String>,
        confirm_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            message,
            checkbox_label,
            checked: false,
            confirm_label,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            focus_requested: true,
        }
    }

    pub fn reset(
        &mut self,
        message: String,
        checkbox_label: Option<String>,
        confirm_label: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.message = message;
        self.checkbox_label = checkbox_label;
        self.checked = false;
        self.confirm_label = confirm_label;
        self.focus_requested = true;
        cx.notify();
    }

    fn close(&mut self, window: &mut Window) {
        crate::ui::macos::hide_window(window);
    }
}

impl gpui_kit::Render for MessageDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::macos::install_hide_on_close(window, cx);
            crate::ui::macos::configure_dialog_window(window);
        }
        if self.focus_requested {
            self.focus_requested = false;
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);

        let mut root = div()
            .id("message-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.window_bg))
            .text_color(rgb(palette.text))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                if event.keystroke.key == "escape" {
                    crate::ui::macos::hide_window(window);
                }
            }))
            .p(px(20.))
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(rgb(palette.text))
                    .child(self.message.clone()),
            );

        if let Some(label) = &self.checkbox_label {
            root = root.child(crate::ui::widgets::checkbox(
                cx,
                "message-checkbox",
                label.clone(),
                self.checked,
                true,
                palette,
                |this, _window, cx| {
                    this.checked = !this.checked;
                    cx.notify();
                },
            ));
        }

        root.child(div().flex_1()).child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(crate::ui::widgets::button(
                    cx,
                    "message-no",
                    "No",
                    false,
                    true,
                    palette,
                    |this, window, _cx| this.close(window),
                ))
                .child(crate::ui::widgets::button(
                    cx,
                    "message-yes",
                    "Yes",
                    true,
                    true,
                    palette,
                    move |this, window, _cx| {
                        eprintln!(
                            "picViewerApp: confirmed `{}`; the file operation lands with the viewer core.",
                            this.confirm_label
                        );
                        this.close(window);
                    },
                )),
        )
    }
}
