//! Text-editing state shared by numeric spin boxes.

use gpui_kit::{ClipboardEntry, Context, FocusHandle, KeyDownEvent};

/// Editing buffer for one spin box. `caret == None` means the field is idle
/// and renders the value from the caller instead of `text`.
pub struct NumericEdit {
    focus_handle: FocusHandle,
    text: String,
    caret: Option<usize>,
    select_all: bool,
}

pub enum NumericKey {
    Ignored,
    Edited,
    Commit,
    Cancel,
    StepUp,
    StepDown,
    Paste,
}

/// Text on the clipboard, filtered to what a numeric field accepts.
pub fn clipboard_number<T: 'static>(cx: &mut Context<T>) -> Option<String> {
    let text = cx.read_from_clipboard()?.entries.into_iter().find_map(
        |entry| match entry {
            ClipboardEntry::String(text) => Some(text.text),
            _ => None,
        },
    )?;
    let text: String = text
        .chars()
        .filter(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    (!text.is_empty()).then_some(text)
}

impl NumericEdit {
    pub fn new<T: 'static>(cx: &mut Context<T>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: String::new(),
            caret: None,
            select_all: false,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn caret(&self) -> Option<usize> {
        self.caret
    }

    pub fn select_all(&self) -> bool {
        self.select_all
    }

    pub fn is_editing(&self) -> bool {
        self.caret.is_some()
    }

    pub fn display(&self, fallback: String) -> String {
        if self.caret.is_some() {
            self.text.clone()
        } else {
            fallback
        }
    }

    /// Focus the field. A fresh focus selects the whole value, like a native
    /// number field; clicking an already focused field places the caret.
    pub fn begin(&mut self, initial: String, index: Option<usize>) {
        let fresh = self.caret.is_none();
        if fresh {
            self.text = initial;
            self.select_all = true;
        } else {
            self.select_all = false;
        }
        self.caret = Some(if fresh {
            self.text.len()
        } else {
            index
                .unwrap_or(self.text.len())
                .min(self.text.len())
        });
    }

    pub fn reset(&mut self) {
        self.text.clear();
        self.caret = None;
        self.select_all = false;
    }

    pub fn cancel(&mut self) {
        self.caret = None;
        self.select_all = false;
    }

    /// End editing and show the committed value.
    pub fn finish(&mut self, text: String) {
        self.text = text;
        self.cancel();
    }

    /// Refresh the buffer while the stepper changes the value in place.
    pub fn show(&mut self, text: String) {
        if self.caret.is_some() {
            self.text = text;
            self.caret = Some(self.text.len());
            self.select_all = false;
        }
    }

    pub fn parse(&self) -> Option<f64> {
        let text = self.text.trim();
        if text.is_empty() {
            return None;
        }
        text.parse::<f64>().ok().filter(|value| value.is_finite())
    }

    /// Insert clipboard text into the field, replacing the selection.
    pub fn paste(&mut self, text: &str) -> bool {
        let Some(caret) = self.caret else {
            return false;
        };
        let replacing = self.select_all;
        let mut base = if replacing {
            String::new()
        } else {
            self.text.clone()
        };
        let at = if replacing { 0 } else { caret };
        let mut inserted = String::new();
        for ch in text.chars() {
            if !(ch.is_ascii_digit() || ch == '.') {
                continue;
            }
            if ch == '.' && (base.contains('.') || inserted.contains('.')) {
                continue;
            }
            if base.len() + inserted.len() >= 5 {
                break;
            }
            inserted.push(ch);
        }
        if inserted.is_empty() {
            return false;
        }
        base.insert_str(at, &inserted);
        self.text = base;
        self.caret = Some(at + inserted.len());
        self.select_all = false;
        true
    }

    pub fn key(&mut self, event: &KeyDownEvent) -> NumericKey {
        let Some(mut caret) = self.caret else {
            return NumericKey::Ignored;
        };
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        match key {
            "v" if command => NumericKey::Paste,
            "escape" => {
                self.cancel();
                NumericKey::Cancel
            }
            "enter" => NumericKey::Commit,
            "backspace" | "delete" if self.select_all => {
                self.text.clear();
                self.caret = Some(0);
                self.select_all = false;
                NumericKey::Edited
            }
            "backspace" => {
                if caret > 0 {
                    caret -= 1;
                    self.text.remove(caret);
                }
                self.caret = Some(caret);
                self.select_all = false;
                NumericKey::Edited
            }
            "delete" => {
                if caret < self.text.len() {
                    self.text.remove(caret);
                }
                self.caret = Some(caret);
                self.select_all = false;
                NumericKey::Edited
            }
            "left" => {
                self.caret = Some(if self.select_all {
                    0
                } else {
                    caret.saturating_sub(1)
                });
                self.select_all = false;
                NumericKey::Edited
            }
            "right" => {
                self.caret = Some(if self.select_all {
                    self.text.len()
                } else {
                    (caret + 1).min(self.text.len())
                });
                self.select_all = false;
                NumericKey::Edited
            }
            "home" => {
                self.caret = Some(0);
                self.select_all = false;
                NumericKey::Edited
            }
            "end" => {
                self.caret = Some(self.text.len());
                self.select_all = false;
                NumericKey::Edited
            }
            "up" => NumericKey::StepUp,
            "down" => NumericKey::StepDown,
            _ => {
                if command {
                    return NumericKey::Ignored;
                }
                let Some(text) = &event.keystroke.key_char else {
                    return NumericKey::Ignored;
                };
                let mut edited = false;
                for ch in text.chars() {
                    if !(ch.is_ascii_digit() || ch == '.') {
                        continue;
                    }
                    if self.select_all {
                        self.text.clear();
                        caret = 0;
                        self.select_all = false;
                    }
                    if ch == '.' && self.text.contains('.') {
                        continue;
                    }
                    if self.text.len() >= 5 {
                        continue;
                    }
                    self.text.insert(caret, ch);
                    caret += 1;
                    self.caret = Some(caret);
                    edited = true;
                }
                if edited {
                    NumericKey::Edited
                } else {
                    NumericKey::Ignored
                }
            }
        }
    }
}
