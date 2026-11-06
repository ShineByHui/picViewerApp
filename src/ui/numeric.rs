//! Text-editing state shared by numeric spin boxes.

use gpui_kit::{ClipboardEntry, Context, FocusHandle, KeyDownEvent};

/// Editing buffer for one spin box. `caret == None` means the field is idle
/// and renders the value from the caller instead of `text`.
///
/// The focus handle lives in [`NumericEdit`] so this state can be unit tested
/// without a GPUI context.
#[derive(Default)]
struct NumericBuffer {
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

impl NumericBuffer {
    fn caret(&self) -> Option<usize> {
        self.caret
    }

    fn select_all(&self) -> bool {
        self.select_all
    }

    fn is_editing(&self) -> bool {
        self.caret.is_some()
    }

    fn display(&self, fallback: String) -> String {
        if self.caret.is_some() {
            self.text.clone()
        } else {
            fallback
        }
    }

    /// Focus the field. A fresh focus selects the whole value, like a native
    /// number field; clicking an already focused field places the caret.
    fn begin(&mut self, initial: String, index: Option<usize>) {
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

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn cancel(&mut self) {
        self.caret = None;
        self.select_all = false;
    }

    /// End editing and show the committed value.
    fn finish(&mut self, text: String) {
        self.text = text;
        self.cancel();
    }

    /// Refresh the buffer while the stepper changes the value in place.
    fn show(&mut self, text: String) {
        if self.caret.is_some() {
            self.text = text;
            self.caret = Some(self.text.len());
            self.select_all = false;
        }
    }

    fn parse(&self) -> Option<f64> {
        let text = self.text.trim();
        if text.is_empty() {
            return None;
        }
        text.parse::<f64>().ok().filter(|value| value.is_finite())
    }

    /// Insert clipboard text into the field, replacing the selection.
    fn paste(&mut self, text: &str) -> bool {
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

    fn key(&mut self, event: &KeyDownEvent) -> NumericKey {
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

pub struct NumericEdit {
    focus_handle: FocusHandle,
    buffer: NumericBuffer,
}

impl NumericEdit {
    pub fn new<T: 'static>(cx: &mut Context<T>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            buffer: NumericBuffer::default(),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub fn caret(&self) -> Option<usize> {
        self.buffer.caret()
    }

    pub fn select_all(&self) -> bool {
        self.buffer.select_all()
    }

    pub fn is_editing(&self) -> bool {
        self.buffer.is_editing()
    }

    pub fn display(&self, fallback: String) -> String {
        self.buffer.display(fallback)
    }

    pub fn begin(&mut self, initial: String, index: Option<usize>) {
        self.buffer.begin(initial, index);
    }

    pub fn reset(&mut self) {
        self.buffer.reset();
    }

    pub fn cancel(&mut self) {
        self.buffer.cancel();
    }

    pub fn finish(&mut self, text: String) {
        self.buffer.finish(text);
    }

    pub fn show(&mut self, text: String) {
        self.buffer.show(text);
    }

    pub fn parse(&self) -> Option<f64> {
        self.buffer.parse()
    }

    pub fn paste(&mut self, text: &str) -> bool {
        self.buffer.paste(text)
    }

    pub fn key(&mut self, event: &KeyDownEvent) -> NumericKey {
        self.buffer.key(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Keystroke;

    fn press(key: &str, key_char: Option<&str>) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: true,
        }
    }

    fn command_key(key: &str) -> KeyDownEvent {
        let mut event = press(key, None);
        event.keystroke.modifiers.control = true;
        event
    }

    #[test]
    fn fresh_focus_selects_the_value_and_idle_uses_the_fallback() {
        let mut buffer = NumericBuffer::default();
        assert_eq!(buffer.display("42".into()), "42");
        assert_eq!(buffer.caret(), None);

        buffer.begin("25".into(), None);
        assert_eq!(buffer.caret(), Some(2));
        assert!(buffer.select_all());
        assert_eq!(buffer.display("99".into()), "25");
    }

    #[test]
    fn typing_replaces_the_selection_and_filters_input() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("25".into(), None);
        assert!(matches!(
            buffer.key(&press("1", Some("1"))),
            NumericKey::Edited
        ));
        assert!(!buffer.select_all());
        assert_eq!(buffer.display(String::new()), "1");

        assert!(matches!(
            buffer.key(&press("a", Some("a"))),
            NumericKey::Ignored
        ));
        assert_eq!(buffer.display(String::new()), "1");

        assert!(matches!(
            buffer.key(&press(".", Some("."))),
            NumericKey::Edited
        ));
        assert!(matches!(
            buffer.key(&press(".", Some("."))),
            NumericKey::Ignored
        ));
        assert_eq!(buffer.display(String::new()), "1.");
    }

    #[test]
    fn paste_replaces_the_selection_and_keeps_one_dot() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("25".into(), None);
        assert!(buffer.paste("a1.2.3b"));
        assert_eq!(buffer.display(String::new()), "1.23");
        assert_eq!(buffer.caret(), Some(4));
        assert!(!buffer.select_all());

        let mut idle = NumericBuffer::default();
        assert!(!idle.paste("12"));

        // Long pastes are truncated to the five-character field limit.
        let mut buffer = NumericBuffer::default();
        buffer.begin("1".into(), None);
        assert!(buffer.paste("1234567"));
        assert_eq!(buffer.display(String::new()), "12345");
    }

    #[test]
    fn selection_is_replaced_but_caret_inserts() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("25".into(), None);
        buffer.key(&press("3", Some("3")));
        buffer.key(&press("4", Some("4")));
        assert_eq!(buffer.display(String::new()), "34");

        buffer.key(&press("home", None));
        buffer.key(&press("9", Some("9")));
        assert_eq!(buffer.display(String::new()), "934");
    }

    #[test]
    fn backspace_with_selection_clears_the_value() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("25".into(), None);
        assert!(matches!(
            buffer.key(&press("backspace", None)),
            NumericKey::Edited
        ));
        assert_eq!(buffer.display(String::new()), "");
        assert_eq!(buffer.caret(), Some(0));
    }

    #[test]
    fn enter_escape_and_steppers_report_commands() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("5".into(), None);
        assert!(matches!(buffer.key(&press("up", None)), NumericKey::StepUp));
        assert!(matches!(
            buffer.key(&press("down", None)),
            NumericKey::StepDown
        ));
        assert!(matches!(buffer.key(&press("enter", None)), NumericKey::Commit));
        assert!(buffer.is_editing());
        assert!(matches!(
            buffer.key(&press("escape", None)),
            NumericKey::Cancel
        ));
        assert!(!buffer.is_editing());
    }

    #[test]
    fn command_v_requests_a_paste() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("1".into(), None);
        assert!(matches!(
            buffer.key(&command_key("v")),
            NumericKey::Paste
        ));
    }

    #[test]
    fn parse_accepts_partial_decimals_and_rejects_empty() {
        let mut buffer = NumericBuffer::default();
        assert_eq!(buffer.parse(), None);
        buffer.begin("5.".into(), None);
        assert_eq!(buffer.parse(), Some(5.0));
    }
}
