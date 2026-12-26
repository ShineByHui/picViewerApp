//! Simple input dialogs used by Rename and Open URL.

use std::path::PathBuf;

use gpui_kit::{
    ClipboardEntry, Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb,
};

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
    /// Byte offset of the caret. Always on a character boundary.
    caret: usize,
    /// The base name is still "selected": the next typed character replaces it
    /// and keeps the extension, like the pre-filled selection in qView.
    select_base: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
    focus_requested: bool,
    /// Language and title key last written to the native window; empty on the
    /// first frame so the title is always applied once.
    applied_language: String,
    applied_title: &'static str,
}

impl PromptDialog {
    fn new(
        kind: PromptKind,
        label: &'static str,
        value: String,
        select_base: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let caret = value.len();
        Self {
            kind,
            label,
            value,
            caret,
            select_base,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            focus_requested: true,
            applied_language: String::new(),
            applied_title: "",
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
        self.caret = self.value.len();
        self.select_base = true;
        self.focus_requested = true;
        cx.notify();
    }

    pub fn reset_open_url(&mut self, cx: &mut Context<Self>) {
        self.kind = PromptKind::OpenUrl;
        self.label = "URL of a supported image file:";
        self.value.clear();
        self.caret = 0;
        self.select_base = false;
        self.focus_requested = true;
        cx.notify();
    }

    /// Whether this prompt is already renaming `path`.
    pub fn is_rename_for(&self, path: &std::path::Path) -> bool {
        matches!(&self.kind, PromptKind::Rename { path: current, .. } if current == path)
    }

    pub fn is_open_url(&self) -> bool {
        matches!(self.kind, PromptKind::OpenUrl)
    }

    /// Test-only view of the current prompt target.
    #[doc(hidden)]
    pub fn kind_for_test(&self) -> &PromptKind {
        &self.kind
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

    /// Extension of the current value, dot included; kept when the base name is
    /// replaced so renaming does not silently drop it.
    fn extension(&self) -> String {
        self.value
            .rfind('.')
            .filter(|index| *index > 0)
            .map(|index| self.value[index..].to_string())
            .unwrap_or_default()
    }

    fn insert_text(&mut self, text: &str) {
        if self.select_base {
            self.select_base = false;
            let extension = self.extension();
            self.value = format!("{text}{extension}");
            self.caret = text.len();
            return;
        }
        let at = self.caret.min(self.value.len());
        self.value.insert_str(at, text);
        self.caret = at + text.len();
    }

    fn delete_backward(&mut self) {
        if self.select_base {
            // Deleting the "selection" leaves the extension behind, which is
            // what a pre-selected base name does in a native line edit.
            self.select_base = false;
            self.value = self.extension();
            self.caret = 0;
            return;
        }
        let at = self.caret.min(self.value.len());
        if at == 0 {
            return;
        }
        let start = prev_boundary(&self.value, at);
        self.value.replace_range(start..at, "");
        self.caret = start;
    }

    fn delete_forward(&mut self) {
        self.select_base = false;
        let at = self.caret.min(self.value.len());
        if at >= self.value.len() {
            return;
        }
        let end = next_boundary(&self.value, at);
        self.value.replace_range(at..end, "");
    }

    fn move_caret(&mut self, forward: bool) {
        self.select_base = false;
        let at = self.caret.min(self.value.len());
        self.caret = if forward {
            next_boundary(&self.value, at)
        } else {
            prev_boundary(&self.value, at)
        };
    }

    /// Put the caret where the user clicked. Clicking also drops the "base name
    /// is selected" state, so the next character inserts instead of replacing.
    fn place_caret(&mut self, index: usize) {
        self.select_base = false;
        let mut index = index.min(self.value.len());
        while index > 0 && !self.value.is_char_boundary(index) {
            index -= 1;
        }
        self.caret = index;
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        // Paste is the whole reason a URL is typed here by hand otherwise. It
        // has to be handled before the modifier guard below, which drops every
        // Ctrl/Cmd chord because the field has no other shortcuts.
        if command && key == "v" {
            if let Some(text) = clipboard_text(cx) {
                self.insert_text(&text);
            }
            return;
        }
        match key {
            "escape" => {
                crate::ui::window::hide_window(window);
                return;
            }
            "enter" => {
                self.submit(window, cx);
                return;
            }
            "backspace" => {
                self.delete_backward();
                return;
            }
            "delete" => {
                self.delete_forward();
                return;
            }
            "left" => {
                self.move_caret(false);
                return;
            }
            "right" => {
                self.move_caret(true);
                return;
            }
            "home" => {
                self.select_base = false;
                self.caret = 0;
                return;
            }
            "end" => {
                self.select_base = false;
                self.caret = self.value.len();
                return;
            }
            _ => {}
        }

        if command {
            return;
        }
        let Some(text) = &event.keystroke.key_char else {
            return;
        };
        if text.is_empty() {
            return;
        }
        self.insert_text(text);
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
        let title = self.title();
        crate::ui::window::sync_dialog_title_with(
            window,
            &mut self.applied_language,
            &mut self.applied_title,
            title,
        );
        let palette = Palette::for_window(window);
        let caret = self
            .focus_handle
            .is_focused(window)
            .then_some(self.caret.min(self.value.len()));

        crate::ui::title_bar::wrap(
            window,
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
                    caret,
                    palette,
                    &self.focus_handle,
                    |this, index, _window, cx| {
                        if let Some(index) = index {
                            this.place_caret(index);
                            cx.notify();
                        }
                    },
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
                .into_any_element(),
            i18n::t(self.title()),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}

/// Text on the clipboard, folded onto one line.
///
/// A URL is a single line, but copied links often arrive wrapped: strip the
/// line breaks and surrounding whitespace rather than pasting something the
/// validator will reject.
fn clipboard_text(cx: &mut Context<PromptDialog>) -> Option<String> {
    let item = cx.read_from_clipboard()?;
    let text = item.entries.into_iter().find_map(|entry| match entry {
        ClipboardEntry::String(text) => Some(text.text),
        _ => None,
    })?;
    let text: String = text
        .chars()
        .filter(|character| *character != '\r' && *character != '\n')
        .collect();
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Largest character boundary before `at`; the caret must never land inside a
/// multi-byte character, or slicing the value would panic.
fn prev_boundary(value: &str, at: usize) -> usize {
    let mut index = at.min(value.len());
    if index == 0 {
        return 0;
    }
    index -= 1;
    while index > 0 && !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Smallest character boundary after `at`.
fn next_boundary(value: &str, at: usize) -> usize {
    let mut index = at.min(value.len());
    if index >= value.len() {
        return value.len();
    }
    index += 1;
    while index < value.len() && !value.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::{next_boundary, prev_boundary};

    #[test]
    fn boundaries_step_over_whole_characters() {
        let value = "a中b";
        assert_eq!(prev_boundary(value, 0), 0);
        assert_eq!(prev_boundary(value, 1), 0);
        assert_eq!(prev_boundary(value, 4), 1); // start of 中
        assert_eq!(prev_boundary(value, 5), 4);
        assert_eq!(next_boundary(value, 0), 1);
        assert_eq!(next_boundary(value, 1), 4);
        assert_eq!(next_boundary(value, 4), 5);
        assert_eq!(next_boundary(value, 5), 5);
    }

    #[test]
    fn boundaries_clamp_out_of_range_offsets() {
        let value = "abc";
        assert_eq!(prev_boundary(value, 99), 2);
        assert_eq!(next_boundary(value, 99), 3);
    }
}
