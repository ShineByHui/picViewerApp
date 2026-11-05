use super::*;

impl super::OptionsDialog {
    pub(super) fn render_misc_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let language_index = settings::language_index(&self.draft.language);
        let language_combo = self.combo(
            cx,
            palette,
            "language",
            SelectId::Language,
            Self::language_labels(),
            language_index,
            262.,
        );

        let sort_mode = self.draft.sort_mode as usize;
        let sort_combo = self.combo(
            cx,
            palette,
            "sort-mode",
            SelectId::Sort,
            Self::select_labels(SORT_MODES),
            sort_mode,
            185.,
        );
        let descending = self.draft.sort_descending;
        let order_radios = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(widgets::radio(
                cx,
                "options-ascending",
                "Ascending",
                !descending,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.sort_descending = false;
                    cx.notify();
                },
            ))
            .child(widgets::radio(
                cx,
                "options-descending",
                "Descending",
                descending,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.sort_descending = true;
                    cx.notify();
                },
            ));

        let preloading = self.draft.preloading_mode as usize;
        let preloading_combo = self.combo(
            cx,
            palette,
            "preloading",
            SelectId::Preloading,
            Self::select_labels(PRELOADING_MODES),
            preloading,
            185.,
        );

        let slideshow_direction = if self.draft.slideshow_reversed { 1 } else { 0 };
        let direction_combo = self.combo(
            cx,
            palette,
            "slideshow-direction",
            SelectId::SlideshowDirection,
            Self::select_labels(SLIDESHOW_DIRECTIONS),
            slideshow_direction,
            150.,
        );

        let timer_text = self.timer_display();
        let timer_area = widgets::editable_value(
            cx,
            "options-slideshow-timer-value",
            &timer_text,
            self.timer_caret,
            self.timer_select_all,
            &self.timer_focus,
            palette,
            |this, index, window, cx| this.start_timer_edit(index, window, cx),
            |this, event, window, cx| this.timer_key(event, window, cx),
        );
        let timer_spin = widgets::spin_box_shell(
            cx,
            "options-slideshow-timer",
            timer_area,
            "sec",
            82.,
            true,
            palette,
            |this, _window, cx| this.step_timer(-0.1, cx),
            |this, _window, cx| this.step_timer(0.1, cx),
        );

        let after_delete = self.draft.after_delete as usize;
        let after_delete_combo = self.combo(
            cx,
            palette,
            "after-delete",
            SelectId::AfterDelete,
            Self::select_labels(AFTER_DELETE_MODES),
            after_delete,
            160.,
        );

        let mut page = div().flex().flex_col().gap(px(4.));
        page = page.child(widgets::form_row("Language:", language_combo, palette));
        page = page.child(widgets::form_row("Sort files by:", sort_combo, palette));
        page = page.child(widgets::form_row_control(order_radios.into_any_element()));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("Preloading:", preloading_combo, palette));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-loop-folders",
            "Loop through folders",
            self.draft.loop_folders_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.loop_folders_enabled = !this.draft.loop_folders_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "Slideshow direction:",
            direction_combo,
            palette,
        ));
        page = page.child(widgets::form_row("Slideshow timer:", timer_spin, palette));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "After deletion:",
            after_delete_combo,
            palette,
        ));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-ask-delete",
            "Ask before deleting files",
            self.draft.ask_delete,
            true,
            palette,
            |this, _window, cx| {
                this.draft.ask_delete = !this.draft.ask_delete;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-mime-detection",
            "Allow MIME content detection",
            self.draft.allow_mime_content_detection,
            true,
            palette,
            |this, _window, cx| {
                this.draft.allow_mime_content_detection = !this.draft.allow_mime_content_detection;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-save-recents",
            "Save recent files",
            self.draft.save_recents,
            true,
            palette,
            |this, _window, cx| {
                this.draft.save_recents = !this.draft.save_recents;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-skip-hidden",
            "Skip hidden files",
            self.draft.skip_hidden,
            true,
            palette,
            |this, _window, cx| {
                this.draft.skip_hidden = !this.draft.skip_hidden;
                cx.notify();
            },
        )));
        page.into_any_element()
    }

    fn timer_display(&self) -> String {
        if self.timer_caret.is_some() {
            self.timer_text.clone()
        } else {
            format!("{:.1}", self.draft.slideshow_timer)
        }
    }

    /// Fold the edit buffer into the draft when it parses as a number.
    pub(super) fn commit_timer_value(&mut self) {
        if let Ok(value) = self.timer_text.trim().parse::<f64>() {
            if value.is_finite() {
                self.draft.slideshow_timer = value.clamp(0.1, 999.9);
            }
        }
    }

    fn start_timer_edit(
        &mut self,
        index: Option<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fresh = self.timer_caret.is_none();
        if fresh {
            self.timer_text = format!("{:.1}", self.draft.slideshow_timer);
            self.timer_select_all = true;
        } else {
            self.timer_select_all = false;
        }
        self.timer_caret = Some(if fresh {
            self.timer_text.len()
        } else {
            index.unwrap_or(self.timer_text.len()).min(self.timer_text.len())
        });
        cx.notify();
    }

    fn finish_timer_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_timer_value();
        self.timer_text = format!("{:.1}", self.draft.slideshow_timer);
        self.timer_caret = None;
        self.timer_select_all = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn step_timer(&mut self, delta: f64, cx: &mut Context<Self>) {
        if self.timer_caret.is_some() {
            self.commit_timer_value();
        }
        self.draft.slideshow_timer = (self.draft.slideshow_timer + delta).clamp(0.1, 999.9);
        if self.timer_caret.is_some() {
            self.timer_text = format!("{:.1}", self.draft.slideshow_timer);
            self.timer_caret = Some(self.timer_text.len());
            self.timer_select_all = false;
        }
        cx.notify();
    }

    fn timer_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut caret) = self.timer_caret else {
            return;
        };
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.platform || event.keystroke.modifiers.control;
        match key {
            "escape" => {
                self.timer_caret = None;
                self.timer_select_all = false;
                window.focus(&self.focus_handle, cx);
                cx.notify();
                return;
            }
            "enter" => {
                self.finish_timer_edit(window, cx);
                return;
            }
            "backspace" | "delete" if self.timer_select_all => {
                self.timer_text.clear();
                self.timer_caret = Some(0);
                self.timer_select_all = false;
            }
            "backspace" => {
                if caret > 0 {
                    caret -= 1;
                    self.timer_text.remove(caret);
                }
                self.timer_caret = Some(caret);
                self.timer_select_all = false;
            }
            "delete" => {
                if caret < self.timer_text.len() {
                    self.timer_text.remove(caret);
                }
                self.timer_caret = Some(caret);
                self.timer_select_all = false;
            }
            "left" => {
                self.timer_caret = Some(if self.timer_select_all {
                    0
                } else {
                    caret.saturating_sub(1)
                });
                self.timer_select_all = false;
            }
            "right" => {
                self.timer_caret = Some(if self.timer_select_all {
                    self.timer_text.len()
                } else {
                    (caret + 1).min(self.timer_text.len())
                });
                self.timer_select_all = false;
            }
            "home" => {
                self.timer_caret = Some(0);
                self.timer_select_all = false;
            }
            "end" => {
                self.timer_caret = Some(self.timer_text.len());
                self.timer_select_all = false;
            }
            "up" => {
                self.step_timer(0.1, cx);
                return;
            }
            "down" => {
                self.step_timer(-0.1, cx);
                return;
            }
            _ => {
                if command {
                    return;
                }
                if let Some(text) = &event.keystroke.key_char {
                    for ch in text.chars() {
                        if !(ch.is_ascii_digit() || ch == '.') {
                            continue;
                        }
                        if self.timer_select_all {
                            self.timer_text.clear();
                            caret = 0;
                            self.timer_select_all = false;
                        }
                        if ch == '.' && self.timer_text.contains('.') {
                            continue;
                        }
                        if self.timer_text.len() >= 5 {
                            continue;
                        }
                        self.timer_text.insert(caret, ch);
                        caret += 1;
                        self.timer_caret = Some(caret);
                    }
                }
            }
        }
        cx.notify();
    }
}
