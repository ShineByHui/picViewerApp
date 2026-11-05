//! Direct typing for the Settings dialog's numeric spin boxes.

use gpui_kit::{AnyElement, Context, FocusHandle, KeyDownEvent, Window};

use super::OptionsDialog;
use crate::{settings::Settings, theme::Palette, ui::widgets};

/// Editing buffer for one spin box. `caret == None` means the field is idle
/// and renders the value from the draft instead of `text`.
pub(super) struct NumericEdit {
    focus_handle: FocusHandle,
    text: String,
    caret: Option<usize>,
    select_all: bool,
}

pub(super) enum NumericKey {
    Ignored,
    Edited,
    Commit,
    Cancel,
    StepUp,
    StepDown,
}

/// The numeric settings that accept typing.
#[derive(Clone, Copy)]
pub(super) enum NumericTarget {
    Timer,
    Zoom,
}

impl NumericEdit {
    pub(super) fn new(cx: &mut Context<OptionsDialog>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: String::new(),
            caret: None,
            select_all: false,
        }
    }

    pub(super) fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub(super) fn caret(&self) -> Option<usize> {
        self.caret
    }

    pub(super) fn select_all(&self) -> bool {
        self.select_all
    }

    pub(super) fn is_editing(&self) -> bool {
        self.caret.is_some()
    }

    pub(super) fn display(&self, fallback: String) -> String {
        if self.caret.is_some() {
            self.text.clone()
        } else {
            fallback
        }
    }

    /// Focus the field. A fresh focus selects the whole value, like a native
    /// number field; clicking an already focused field places the caret.
    pub(super) fn begin(&mut self, initial: String, index: Option<usize>) {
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

    pub(super) fn reset(&mut self) {
        self.text.clear();
        self.caret = None;
        self.select_all = false;
    }

    pub(super) fn cancel(&mut self) {
        self.caret = None;
        self.select_all = false;
    }

    /// End editing and show the committed value.
    pub(super) fn finish(&mut self, text: String) {
        self.text = text;
        self.cancel();
    }

    /// Refresh the buffer while the stepper changes the value in place.
    pub(super) fn show(&mut self, text: String) {
        if self.caret.is_some() {
            self.text = text;
            self.caret = Some(self.text.len());
            self.select_all = false;
        }
    }

    pub(super) fn parse(&self) -> Option<f64> {
        let text = self.text.trim();
        if text.is_empty() {
            return None;
        }
        text.parse::<f64>().ok().filter(|value| value.is_finite())
    }

    pub(super) fn key(&mut self, event: &KeyDownEvent) -> NumericKey {
        let Some(mut caret) = self.caret else {
            return NumericKey::Ignored;
        };
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        match key {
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

impl NumericTarget {
    fn decimals(self) -> usize {
        match self {
            Self::Timer => 1,
            Self::Zoom => 0,
        }
    }

    fn step(self) -> f64 {
        match self {
            Self::Timer => 0.1,
            Self::Zoom => 5.0,
        }
    }

    fn clamp(self, value: f64) -> f64 {
        match self {
            Self::Timer => ((value * 10.0).round() / 10.0).clamp(0.1, 999.9),
            Self::Zoom => value.round().clamp(1.0, 200.0),
        }
    }

    fn get(self, settings: &Settings) -> f64 {
        match self {
            Self::Timer => settings.slideshow_timer,
            Self::Zoom => settings.scale_factor as f64,
        }
    }

    fn set(self, settings: &mut Settings, value: f64) {
        match self {
            Self::Timer => settings.slideshow_timer = value,
            Self::Zoom => settings.scale_factor = value.round() as i32,
        }
    }
}

fn format_value(value: f64, decimals: usize) -> String {
    format!("{value:.decimals$}")
}

impl OptionsDialog {
    fn numeric_edit(&mut self, target: NumericTarget) -> &mut NumericEdit {
        match target {
            NumericTarget::Timer => &mut self.timer_edit,
            NumericTarget::Zoom => &mut self.zoom_edit,
        }
    }

    /// Fold the buffer into the draft when it parses, then leave edit mode.
    pub(super) fn numeric_commit(&mut self, target: NumericTarget) {
        if !self.numeric_edit(target).is_editing() {
            return;
        }
        let parsed = self.numeric_edit(target).parse();
        if let Some(value) = parsed {
            let value = target.clamp(value);
            target.set(&mut self.draft, value);
        }
        let text = format_value(target.get(&self.draft), target.decimals());
        self.numeric_edit(target).finish(text);
    }

    fn numeric_begin(
        &mut self,
        target: NumericTarget,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let text = format_value(target.get(&self.draft), target.decimals());
        self.numeric_edit(target).begin(text, index);
        cx.notify();
    }

    fn numeric_key(
        &mut self,
        target: NumericTarget,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.focus_handle.clone();
        let action = self.numeric_edit(target).key(event);
        match action {
            NumericKey::Ignored => {}
            NumericKey::Edited => cx.notify(),
            NumericKey::Commit => {
                self.numeric_commit(target);
                window.focus(&root, cx);
                cx.notify();
            }
            NumericKey::Cancel => {
                self.numeric_edit(target).cancel();
                window.focus(&root, cx);
                cx.notify();
            }
            NumericKey::StepUp => self.numeric_step(target, target.step(), cx),
            NumericKey::StepDown => self.numeric_step(target, -target.step(), cx),
        }
    }

    fn numeric_step(&mut self, target: NumericTarget, delta: f64, cx: &mut Context<Self>) {
        let editing = self.numeric_edit(target).is_editing();
        let parsed = if editing {
            self.numeric_edit(target).parse()
        } else {
            None
        };
        if let Some(value) = parsed {
            let value = target.clamp(value);
            target.set(&mut self.draft, value);
        }
        let next = target.clamp(target.get(&self.draft) + delta);
        target.set(&mut self.draft, next);
        if editing {
            let text = format_value(next, target.decimals());
            self.numeric_edit(target).show(text);
        }
        cx.notify();
    }

    /// A spin box whose value can be typed as well as stepped.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn numeric_spin(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
        target: NumericTarget,
        id: &'static str,
        value_id: &'static str,
        suffix: &'static str,
        width: f32,
        enabled: bool,
    ) -> AnyElement {
        let fallback = format_value(target.get(&self.draft), target.decimals());
        let edit = self.numeric_edit(target);
        let text = edit.display(fallback);
        let caret = edit.caret();
        let select_all = edit.select_all();
        let focus = edit.focus_handle().clone();
        let value = widgets::editable_value(
            cx,
            value_id,
            &text,
            caret,
            select_all,
            &focus,
            palette,
            move |this, index, _window, cx| this.numeric_begin(target, index, cx),
            move |this, event, window, cx| this.numeric_key(target, event, window, cx),
        );
        let step = target.step();
        widgets::spin_box_shell(
            cx,
            id,
            value,
            suffix,
            width,
            enabled,
            palette,
            move |this, _window, cx| this.numeric_step(target, -step, cx),
            move |this, _window, cx| this.numeric_step(target, step, cx),
        )
    }
}
