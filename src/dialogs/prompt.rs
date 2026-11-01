//! Simple input dialogs used by Rename and Open URL.

use std::path::PathBuf;

use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::{i18n, theme::Palette};

#[derive(Clone, Debug)]
pub enum PromptKind {
    Rename { path: PathBuf, file_name: String },
    OpenUrl,
}

pub struct PromptDialog {
    kind: PromptKind,
    label: &'static str,
    value: String,
    select_base: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
    focus_requested: bool,
}

impl PromptDialog {
    fn new(
        kind: PromptKind,
        label: &'static str,
        value: String,
        select_base: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            kind,
            label,
            value,
            select_base,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            focus_requested: true,
        }
    }

    pub fn rename(path: PathBuf, file_name: String, cx: &mut Context<Self>) -> Self {
        Self::new(
            PromptKind::Rename {
                path,
                file_name: file_name.clone(),
            },
            "File name:",
            file_name,
            true,
            cx,
        )
    }

    pub fn open_url(cx: &mut Context<Self>) -> Self {
        Self::new(
            PromptKind::OpenUrl,
            "URL of a supported image file:",
            String::new(),
            false,
            cx,
        )
    }

    pub fn reset_rename(&mut self, path: PathBuf, file_name: String, cx: &mut Context<Self>) {
        self.kind = PromptKind::Rename {
            path,
            file_name: file_name.clone(),
        };
        self.label = "File name:";
        self.value = file_name;
        self.select_base = true;
        self.focus_requested = true;
        cx.notify();
    }

    pub fn reset_open_url(&mut self, cx: &mut Context<Self>) {
        self.kind = PromptKind::OpenUrl;
        self.label = "URL of a supported image file:";
        self.value.clear();
        self.select_base = false;
        self.focus_requested = true;
        cx.notify();
    }

    fn title(&self) -> &'static str {
        match self.kind {
            PromptKind::Rename { .. } => "Rename...",
            PromptKind::OpenUrl => "Open URL...",
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.kind {
            PromptKind::Rename { path, file_name } => {
                let new_name = self.value.trim().to_string();
                if new_name.is_empty() || new_name == *file_name {
                    crate::ui::window::hide_window(window);
                    return;
                }
                if !crate::platform::current().is_valid_file_name(&new_name) {
                    crate::windows::open_alert(
                        cx,
                        crate::i18n::t(
                            "File names cannot be empty, be '.' or '..', or contain '/' or '\\'.",
                        )
                        .to_string(),
                    );
                    return;
                }
                crate::windows::perform_rename(cx, path.clone(), new_name);
            }
            PromptKind::OpenUrl => {
                let url = self.value.trim().to_string();
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    crate::windows::open_alert(
                        cx,
                        crate::i18n::t("Only http:// and https:// URLs are supported.").to_string(),
                    );
                    return;
                }
                crate::windows::open_url(cx, url);
            }
        }
        crate::ui::window::hide_window(window);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, _cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                crate::ui::window::hide_window(window);
                return;
            }
            "enter" => {
                self.submit(window, _cx);
                return;
            }
            "backspace" => {
                if self.select_base {
                    self.select_base = false;
                }
                self.value.pop();
                return;
            }
            _ => {}
        }

        if event.keystroke.modifiers.platform || event.keystroke.modifiers.control {
            return;
        }
        let Some(text) = &event.keystroke.key_char else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if self.select_base {
            self.select_base = false;
            let extension = self
                .value
                .rfind('.')
                .filter(|index| *index > 0)
                .map(|index| self.value[index..].to_string())
                .unwrap_or_default();
            self.value = format!("{text}{extension}");
        } else {
            self.value.push_str(text);
        }
    }

    fn close(&mut self, window: &mut Window) {
        crate::ui::window::hide_window(window);
    }
}

impl gpui_kit::Render for PromptDialog {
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
        window.set_window_title(&i18n::t(self.title()));
        let palette = Palette::for_window(window);
        let focused = self.focus_handle.is_focused(window);

        div()
            .id("prompt-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.window_bg))
            .text_color(rgb(palette.text))
            .p(px(18.))
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.text))
                    .child(i18n::t(self.label)),
            )
            .child(crate::ui::widgets::text_field(
                cx,
                "prompt-field",
                &self.value,
                "",
                focused,
                palette,
                &self.focus_handle,
                |_, _window, _cx| {},
                |this, event, window, cx| {
                    this.on_key(event, window, cx);
                    cx.notify();
                },
            ))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(crate::ui::widgets::button(
                        cx,
                        "prompt-cancel",
                        "Cancel",
                        false,
                        true,
                        palette,
                        |this, window, _cx| this.close(window),
                    ))
                    .child(crate::ui::widgets::button(
                        cx,
                        "prompt-ok",
                        "OK",
                        true,
                        true,
                        palette,
                        |this, window, cx| this.submit(window, cx),
                    )),
            )
    }
}

#[allow(dead_code)]
fn _app(_: &mut gpui_kit::App) {}
