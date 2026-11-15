//! Native-looking confirmation dialog (qView uses QMessageBox).

use std::path::PathBuf;

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{i18n, theme::Palette};

pub struct MessageDialog {
    message: String,
    checkbox_label: Option<String>,
    checked: bool,
    confirm_label: &'static str,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
    focus_requested: bool,
    alert: bool,
    /// Optional "Download" target shown by update alerts.
    link: Option<String>,
    delete_action: Option<(PathBuf, bool)>,
    /// Runs when a non-delete confirmation is accepted (e.g. replace a file).
    confirm_action: Option<ConfirmAction>,
}

/// Callback run when a non-delete confirmation is accepted.
type ConfirmAction = Box<dyn FnOnce(&mut gpui_kit::App)>;

impl MessageDialog {
    pub fn new(
        message: String,
        checkbox_label: Option<String>,
        confirm_label: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            message: i18n::t(&message).to_string(),
            checkbox_label,
            checked: false,
            confirm_label,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
            focus_requested: true,
            alert: false,
            link: None,
            delete_action: None,
            confirm_action: None,
        }
    }

    pub fn new_alert(message: String, cx: &mut Context<Self>) -> Self {
        Self::new_alert_with_link(message, None, cx)
    }

    pub fn new_alert_with_link(
        message: String,
        link: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self::new(message, None, "OK", cx);
        dialog.alert = true;
        dialog.link = link;
        dialog
    }

    pub fn reset(
        &mut self,
        message: String,
        checkbox_label: Option<String>,
        confirm_label: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.message = i18n::t(&message).to_string();
        self.checkbox_label = checkbox_label;
        self.checked = false;
        self.confirm_label = confirm_label;
        self.focus_requested = true;
        self.alert = false;
        self.link = None;
        self.delete_action = None;
        self.confirm_action = None;
        cx.notify();
    }

    pub fn reset_alert(&mut self, message: String, cx: &mut Context<Self>) {
        self.reset_alert_with_link(message, None, cx);
    }

    pub fn reset_alert_with_link(
        &mut self,
        message: String,
        link: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.message = i18n::t(&message).to_string();
        self.checkbox_label = None;
        self.checked = false;
        self.confirm_label = "OK";
        self.alert = true;
        self.link = link;
        self.delete_action = None;
        self.confirm_action = None;
        self.focus_requested = true;
        cx.notify();
    }

    pub fn set_delete_action(&mut self, path: PathBuf, permanent: bool) {
        self.delete_action = Some((path, permanent));
    }

    pub fn set_confirm_action(&mut self, action: impl FnOnce(&mut gpui_kit::App) + 'static) {
        self.confirm_action = Some(Box::new(action));
    }

    fn close(&mut self, window: &mut Window) {
        crate::ui::window::hide_window(window);
    }
}

impl gpui_kit::Render for MessageDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        let title = if self.delete_action.is_some() {
            "Delete"
        } else if self.confirm_action.is_some() {
            "Replace File"
        } else {
            "Error"
        };
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t(title));
        }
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
                    crate::ui::window::hide_window(window);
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

        let footer = if self.alert {
            let mut buttons = div().flex().justify_end().gap(px(8.));
            if self.link.is_some() {
                buttons = buttons.child(crate::ui::widgets::button(
                    cx,
                    "message-download",
                    "Download",
                    true,
                    true,
                    palette,
                    |this, window, _cx| {
                        if let Some(url) = this.link.clone()
                            && let Err(error) = crate::platform::current().open_url(&url)
                        {
                            crate::log_warn!("could not open update page: {error}");
                        }
                        this.close(window);
                    },
                ));
            }
            buttons.child(crate::ui::widgets::button(
                cx,
                "message-ok",
                "OK",
                self.link.is_none(),
                true,
                palette,
                |this, window, _cx| this.close(window),
            ))
        } else {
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
                    |this, window, cx| {
                        let confirm = this.confirm_action.take();
                        let delete = this.delete_action.clone();
                        let remember = this.checked;
                        this.close(window);
                        if let Some(action) = confirm {
                            action(cx);
                        } else if let Some((path, permanent)) = delete {
                            crate::windows::perform_delete(cx, path, permanent, remember);
                        }
                    },
                ))
        };

        crate::ui::title_bar::wrap(
            window,
            root.child(div().flex_1()).child(footer).into_any_element(),
            crate::i18n::t(title),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}
