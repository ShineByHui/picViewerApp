//! Typing support for the Settings dialog's numeric spin boxes.

use gpui_kit::{AnyElement, Context, KeyDownEvent, Window};

use super::OptionsDialog;
use crate::{
    settings::Settings,
    theme::Palette,
    ui::{
        numeric::{NumericEdit, NumericKey, clipboard_number},
        widgets,
    },
};

/// The numeric settings that accept typing.
#[derive(Clone, Copy)]
pub(super) enum NumericTarget {
    Timer,
    TimerDefault,
    Zoom,
}

impl NumericTarget {
    fn decimals(self) -> usize {
        match self {
            Self::Timer | Self::TimerDefault => 1,
            Self::Zoom => 0,
        }
    }

    fn step(self) -> f64 {
        match self {
            Self::Timer | Self::TimerDefault => 0.1,
            Self::Zoom => 5.0,
        }
    }

    fn clamp(self, value: f64) -> f64 {
        match self {
            Self::Timer | Self::TimerDefault => ((value * 10.0).round() / 10.0).clamp(0.1, 999.9),
            Self::Zoom => value.round().clamp(1.0, 200.0),
        }
    }

    fn get(self, settings: &Settings) -> f64 {
        match self {
            Self::Timer => settings.slideshow_timer,
            Self::TimerDefault => settings.slideshow_timer_default,
            Self::Zoom => settings.scale_factor as f64,
        }
    }

    fn set(self, settings: &mut Settings, value: f64) {
        match self {
            Self::Timer => settings.slideshow_timer = value,
            Self::TimerDefault => settings.slideshow_timer_default = value,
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
            NumericTarget::TimerDefault => &mut self.timer_default_edit,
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
        let root = self.shell.focus_handle().clone();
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
            NumericKey::Paste => {
                if let Some(text) = clipboard_number(cx) {
                    self.numeric_edit(target).paste(&text);
                }
                cx.notify();
            }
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
        window: &mut Window,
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
        let focused = focus.is_focused(window) && window.last_input_was_keyboard();
        let tab_focus = focus.clone().tab_stop(enabled);
        let step = target.step();
        let value = widgets::editable_value(
            cx,
            value_id,
            &text,
            caret,
            select_all,
            &tab_focus,
            palette,
            move |this, index, _window, cx| this.numeric_begin(target, index, cx),
            move |this, event, window, cx| this.numeric_key(target, event, window, cx),
        );
        self.spin_shell(
            cx,
            id,
            value,
            &focus,
            suffix,
            width,
            enabled,
            focused,
            palette,
            move |this, _window, cx| this.numeric_step(target, -step, cx),
            move |this, _window, cx| this.numeric_step(target, step, cx),
        )
    }

    /// Used by the UI test harness to focus the timer field like a click does.
    #[doc(hidden)]
    pub fn preview_focus_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self
            .numeric_edit(NumericTarget::Timer)
            .focus_handle()
            .clone();
        self.numeric_begin(NumericTarget::Timer, None, cx);
        window.focus(&focus, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_rounds_to_tenths_and_stays_in_range() {
        assert_eq!(NumericTarget::Timer.clamp(0.0), 0.1);
        assert_eq!(NumericTarget::Timer.clamp(5.04), 5.0);
        assert_eq!(NumericTarget::Timer.clamp(5.06), 5.1);
        assert_eq!(NumericTarget::Timer.clamp(9999.0), 999.9);
        assert_eq!(NumericTarget::TimerDefault.clamp(0.0), 0.1);
        assert_eq!(NumericTarget::TimerDefault.clamp(9999.0), 999.9);
    }

    #[test]
    fn zoom_rounds_to_whole_percents_and_stays_in_range() {
        assert_eq!(NumericTarget::Zoom.clamp(0.0), 1.0);
        assert_eq!(NumericTarget::Zoom.clamp(12.6), 13.0);
        assert_eq!(NumericTarget::Zoom.clamp(999.0), 200.0);
    }

    #[test]
    fn targets_read_and_write_the_settings() {
        let mut settings = Settings::default();
        NumericTarget::Timer.set(&mut settings, 2.5);
        assert_eq!(NumericTarget::Timer.get(&settings), 2.5);

        NumericTarget::TimerDefault.set(&mut settings, 3.5);
        assert_eq!(NumericTarget::TimerDefault.get(&settings), 3.5);
        assert_eq!(settings.slideshow_timer, 2.5);

        NumericTarget::Zoom.set(&mut settings, 33.0);
        assert_eq!(settings.scale_factor, 33);
        assert_eq!(NumericTarget::Zoom.get(&settings), 33.0);
    }
}
