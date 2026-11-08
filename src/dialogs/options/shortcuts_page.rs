use super::*;

impl super::OptionsDialog {
    pub(super) fn open_shortcut_editor(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let def = DEFS[index];
        let values = self
            .draft_shortcuts
            .get(def.key)
            .cloned()
            .unwrap_or_default();
        self.selected_shortcut = Some(index);
        self.overlay = Some(Overlay::Shortcut(ShortcutEditor {
            index,
            values,
            error: None,
        }));
        if !self.bindings_suspended {
            cx.clear_key_bindings();
            self.bindings_suspended = true;
        }
        window.focus(&self.capture_focus, cx);
        cx.notify();
    }
    pub(super) fn shortcut_conflict(
        &self,
        values: &[String],
        index: usize,
        os: gpui_kit::OperatingSystem,
    ) -> Option<SharedString> {
        for (other_index, def) in DEFS.iter().enumerate() {
            if other_index == index {
                continue;
            }
            let Some(other) = self.draft_shortcuts.get(def.key) else {
                continue;
            };
            for value in values {
                if !value.is_empty() && other.contains(value) {
                    let shortcut = crate::shortcut_format::readable_shortcut(value, os);
                    let action = shortcuts::readable_name(def.key);
                    return Some(
                        i18n::tf("\"{}\" is already bound to \"{}\"", &[&shortcut, &action]).into(),
                    );
                }
            }
        }
        None
    }
    pub(super) fn confirm_shortcut(&mut self, cx: &mut Context<Self>) {
        let (index, values) = match &self.overlay {
            Some(Overlay::Shortcut(editor)) => (editor.index, editor.values.clone()),
            _ => return,
        };
        if let Some(conflict) = self.shortcut_conflict(&values, index, cx.platform_info().os) {
            if let Some(Overlay::Shortcut(editor)) = &mut self.overlay {
                editor.error = Some(conflict);
            }
            cx.notify();
            return;
        }
        let def = DEFS[index];
        self.draft_shortcuts.insert(def.key.to_string(), values);
        self.overlay = None;
        self.restore_bindings(cx);
        cx.notify();
    }
    pub(super) fn render_shortcuts_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let header = div()
            .flex()
            .h(px(23.))
            .w_full()
            .bg(rgb(palette.table_header))
            .border_1()
            .border_color(rgb(palette.table_border))
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_text))
            .child(
                div()
                    .w(px(SHORTCUT_NAME_WIDTH))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .child(i18n::t("Action")),
            )
            .child(
                div()
                    .flex_1()
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .border_l_1()
                    .border_color(rgb(palette.table_border))
                    .child(i18n::t("Shortcuts")),
            );

        let mut rows = div().flex().flex_col().w_full();
        for (index, def) in DEFS.iter().enumerate() {
            let selected = self.selected_shortcut == Some(index);
            let shortcut_text = self
                .draft_shortcuts
                .get(def.key)
                .map(|values| {
                    crate::shortcut_format::readable_shortcuts(values, cx.platform_info().os)
                })
                .unwrap_or_default();
            let row = div()
                .id(("shortcut-row", index as u64))
                .flex()
                .h(px(22.))
                .w_full()
                .bg(rgb(if selected {
                    palette.selection
                } else if index % 2 == 0 {
                    palette.control_bg
                } else {
                    palette.table_header
                }))
                .text_size(px(12.))
                .text_color(rgb(if selected {
                    palette.on_accent
                } else {
                    palette.text
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.selected_shortcut = Some(index);
                    if is_double_click(event) {
                        this.open_shortcut_editor(index, window, cx);
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(SHORTCUT_NAME_WIDTH))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .child(shortcuts::display_name(def)),
                )
                .child(
                    div()
                        .flex_1()
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .border_l_1()
                        .border_color(rgb(palette.table_border))
                        .child(shortcut_text),
                );
            rows = rows.child(row);
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .p(px(10.))
            .child(header)
            .child(
                div()
                    .id("shortcut-table-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .border_l_1()
                    .border_r_1()
                    .border_b_1()
                    .border_color(rgb(palette.table_border))
                    .child(rows),
            )
            .into_any_element()
    }
}
