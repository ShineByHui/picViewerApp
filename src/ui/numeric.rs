//! Text-editing state shared by numeric spin boxes.

use gpui_kit::{ClipboardEntry, Context, FocusHandle, KeyDownEvent, Keystroke};

use super::widgets::floor_boundary;

/// Most characters a field holds. This only bounds the buffer: every field
/// clamps its value when an edit is committed, so an over-long number is
/// reduced to the field's maximum instead of being cut off mid-entry. Five
/// was too tight for that to hold: a sixth digit simply did not appear.
const MAX_INPUT_CHARS: usize = 10;

/// Byte offset just past the character that starts at `caret`, or `caret`
/// itself when the caret is at the end of the text.
fn next_boundary(text: &str, caret: usize) -> usize {
    let caret = floor_boundary(text, caret);
    text[caret..]
        .chars()
        .next()
        .map_or(caret, |character| caret + character.len_utf8())
}

/// The modifier that means "paste" on this platform. Each platform gets its own
/// convention only: Command on macOS, Ctrl elsewhere. Treating both as paste
/// made Win+V (the clipboard-history shortcut) paste into the field.
fn is_paste_command(keystroke: &Keystroke) -> bool {
    let modifiers = &keystroke.modifiers;
    if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.control
    }
}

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
    let text = cx
        .read_from_clipboard()?
        .entries
        .into_iter()
        .find_map(|entry| match entry {
            ClipboardEntry::String(text) => Some(text.text),
            _ => None,
        })?;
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
    ///
    /// `initial` and `index` come from the caller, so both are snapped to a
    /// character boundary: a non-ASCII digit is several bytes wide, and a
    /// caret inside one would make the next edit panic.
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
            floor_boundary(&self.text, index.unwrap_or(self.text.len()))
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
        let at = if replacing {
            0
        } else {
            floor_boundary(&self.text, caret)
        };
        let mut inserted = String::new();
        for ch in text.chars() {
            if !(ch.is_ascii_digit() || ch == '.') {
                continue;
            }
            if ch == '.' && (base.contains('.') || inserted.contains('.')) {
                continue;
            }
            if base.len() + inserted.len() >= MAX_INPUT_CHARS {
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
        self.key_keystroke(&event.keystroke)
    }

    fn key_keystroke(&mut self, keystroke: &Keystroke) -> NumericKey {
        let Some(caret) = self.caret else {
            return NumericKey::Ignored;
        };
        // Every path below slices the text at the caret, so start from a
        // boundary even if the stored offset is stale.
        let mut caret = floor_boundary(&self.text, caret);
        let key = keystroke.key.as_str();
        let command = is_paste_command(keystroke);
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
                let previous = floor_boundary(&self.text, caret.saturating_sub(1));
                if previous < caret {
                    self.text.replace_range(previous..caret, "");
                }
                self.caret = Some(previous);
                self.select_all = false;
                NumericKey::Edited
            }
            "delete" => {
                let next = next_boundary(&self.text, caret);
                if next > caret {
                    self.text.replace_range(caret..next, "");
                }
                self.caret = Some(caret);
                self.select_all = false;
                NumericKey::Edited
            }
            "left" => {
                self.caret = Some(if self.select_all {
                    0
                } else {
                    floor_boundary(&self.text, caret.saturating_sub(1))
                });
                self.select_all = false;
                NumericKey::Edited
            }
            "right" => {
                self.caret = Some(if self.select_all {
                    self.text.len()
                } else {
                    next_boundary(&self.text, caret)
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
                let Some(text) = &keystroke.key_char else {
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
                    if self.text.len() >= MAX_INPUT_CHARS {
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

    pub fn key_keystroke(&mut self, keystroke: &Keystroke) -> NumericKey {
        self.buffer.key_keystroke(keystroke)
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

    /// The paste shortcut of the current platform.
    fn command_key(key: &str) -> KeyDownEvent {
        let mut event = press(key, None);
        if cfg!(target_os = "macos") {
            event.keystroke.modifiers.platform = true;
        } else {
            event.keystroke.modifiers.control = true;
        }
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

        // Long pastes are cut at the input limit, which only bounds the buffer.
        let mut buffer = NumericBuffer::default();
        buffer.begin("1".into(), None);
        assert!(buffer.paste("123456789012345"));
        assert_eq!(buffer.display(String::new()), "1234567890");
    }

    #[test]
    fn the_input_limit_no_longer_cuts_off_the_sixth_digit() {
        // Every field clamps on commit, so the buffer only needs an upper bound
        // that no real entry reaches. 999.9 and 99999 % both fit well inside.
        let mut buffer = NumericBuffer::default();
        buffer.begin("1".into(), None);
        // Drop the selection so typing appends instead of replacing.
        buffer.key(&press("right", None));
        for digit in ["2", "3", "4", "5", "6", "7", "8", "9", "0", "1"] {
            buffer.key(&press(digit, Some(digit)));
        }
        assert_eq!(buffer.display(String::new()), "1234567890");

        // An eleventh digit is ignored rather than corrupting the field.
        assert!(matches!(
            buffer.key(&press("9", Some("9"))),
            NumericKey::Ignored
        ));
        assert_eq!(buffer.display(String::new()), "1234567890");
    }

    #[test]
    fn the_caret_moves_and_deletes_by_character() {
        // Full-width digits are three bytes each, so a one-byte step would
        // land inside a character and make the next edit panic.
        let mut buffer = NumericBuffer::default();
        buffer.begin("１２.５".into(), None);
        assert_eq!(buffer.caret(), Some(10));
        assert!(matches!(
            buffer.key(&press("left", None)),
            NumericKey::Edited
        ));
        assert_eq!(buffer.caret(), Some(0));
        assert!(matches!(
            buffer.key(&press("right", None)),
            NumericKey::Edited
        ));
        assert_eq!(buffer.caret(), Some(3));

        assert!(matches!(
            buffer.key(&press("backspace", None)),
            NumericKey::Edited
        ));
        assert_eq!(buffer.display(String::new()), "２.５");
        assert_eq!(buffer.caret(), Some(0));
        assert!(matches!(
            buffer.key(&press("delete", None)),
            NumericKey::Edited
        ));
        assert_eq!(buffer.display(String::new()), ".５");
        assert_eq!(buffer.caret(), Some(0));
    }

    #[test]
    fn a_click_inside_a_wide_character_snaps_to_its_start() {
        let mut buffer = NumericBuffer::default();
        buffer.begin("１２.５".into(), None);
        buffer.key(&press("right", None));
        // Byte 4 is one byte into the second digit.
        buffer.begin("unused".into(), Some(4));
        assert_eq!(buffer.caret(), Some(3));
        assert_eq!(buffer.display(String::new()), "１２.５");
        assert!(!buffer.select_all());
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
        assert!(matches!(
            buffer.key(&press("enter", None)),
            NumericKey::Commit
        ));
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
        assert!(matches!(buffer.key(&command_key("v")), NumericKey::Paste));
    }

    #[test]
    fn the_other_platforms_paste_modifier_is_not_a_paste() {
        // Ctrl on macOS, the Windows key elsewhere: neither is the local
        // paste shortcut, and the field must not swallow it.
        let mut buffer = NumericBuffer::default();
        buffer.begin("1".into(), None);
        let mut event = press("v", None);
        if cfg!(target_os = "macos") {
            event.keystroke.modifiers.control = true;
        } else {
            event.keystroke.modifiers.platform = true;
        }
        assert!(matches!(buffer.key(&event), NumericKey::Ignored));
        assert_eq!(buffer.display(String::new()), "1");
    }

    #[test]
    fn parse_accepts_partial_decimals_and_rejects_empty() {
        let mut buffer = NumericBuffer::default();
        assert_eq!(buffer.parse(), None);
        buffer.begin("5.".into(), None);
        assert_eq!(buffer.parse(), Some(5.0));
    }
}
