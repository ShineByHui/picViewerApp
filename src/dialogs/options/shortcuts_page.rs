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
    fn clear_all_shortcuts(&mut self, cx: &mut Context<Self>) {
        for def in DEFS {
            self.draft_shortcuts.insert(def.key.to_string(), Vec::new());
        }
        cx.notify();
    }
    fn restore_default_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.draft_shortcuts = shortcuts::default_map();
        cx.notify();
    }
    pub(super) fn render_shortcuts_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let os = cx.platform_info().os;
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
                    .flex_1()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .child(i18n::t("Action")),
            )
            .child(
                div()
                    .w(px(SHORTCUT_VALUE_WIDTH))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .border_l_1()
                    .border_color(rgb(palette.table_border))
                    .child(i18n::t("Shortcut")),
            );

        // Picview presents the shortcut list as grouped sections. The order
        // inside a section follows DEFS (qView's list order).
        const GROUP_ORDER: [&str; 4] = ["files", "view", "animation", "window"];
        let mut order: Vec<usize> = (0..DEFS.len()).collect();
        order.sort_by_key(|&index| {
            GROUP_ORDER
                .iter()
                .position(|candidate| *candidate == shortcuts::group(DEFS[index].key))
                .unwrap_or(GROUP_ORDER.len())
        });

        let mut rows = div().flex().flex_col().w_full();
        let mut last_group: Option<&'static str> = None;
        let mut stripe = 0usize;
        for &index in &order {
            let def = DEFS[index];
            let group = shortcuts::group(def.key);
            if last_group != Some(group) {
                rows = rows.child(
                    div()
                        .flex()
                        .h(px(28.))
                        .w_full()
                        .bg(rgb(palette.control_bg))
                        .text_size(px(12.))
                        .child(
                            div()
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .h_full()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.text))
                                .child(i18n::t(group_label(group))),
                        ),
                );
                stripe = 0;
                last_group = Some(group);
            }
            let selected = self.selected_shortcut == Some(index);
            let values = self
                .draft_shortcuts
                .get(def.key)
                .cloned()
                .unwrap_or_default();
            // Picview draws every binding as a bordered rounded chip; empty
            // actions keep one empty chip as the click target for adding one.
            let chips: Vec<AnyElement> = if values.is_empty() {
                vec![empty_chip(palette)]
            } else {
                values
                    .iter()
                    .map(|value| {
                        key_chip(
                            &crate::shortcut_format::readable_shortcut(value, os),
                            palette,
                        )
                    })
                    .collect()
            };
            let row = div()
                .flex()
                .h(px(30.))
                .w_full()
                .bg(rgb(if selected {
                    palette.selection
                } else if stripe % 2 == 0 {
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
                .child(
                    div()
                        .flex_1()
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .child(shortcuts::display_name(&def)),
                )
                .child(
                    div()
                        .id(("shortcut-value", index as u64))
                        .w(px(SHORTCUT_VALUE_WIDTH))
                        .h_full()
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .border_l_1()
                        .border_color(rgb(palette.table_border))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            // Single click on the key-value cell starts
                            // recording, like Picview's ShortcutRecorder cell.
                            this.open_shortcut_editor(index, window, cx);
                        }))
                        .children(chips),
                );
            rows = rows.child(row);
            stripe += 1;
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
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(10.))
                    .child(widgets::button(
                        cx,
                        "shortcuts-clear-all",
                        "Clear All",
                        false,
                        true,
                        palette,
                        |this, _window, cx| this.clear_all_shortcuts(cx),
                    ))
                    .child(widgets::button(
                        cx,
                        "shortcuts-restore",
                        "Restore Defaults",
                        false,
                        true,
                        palette,
                        |this, _window, cx| this.restore_default_shortcuts(cx),
                    )),
            )
            .into_any_element()
    }
}

fn group_label(group: &str) -> &'static str {
    match group {
        "files" => "Shortcut Group Files",
        "view" => "Shortcut Group View",
        "animation" => "Shortcut Group Animation",
        _ => "Shortcut Group Window",
    }
}

/// One recorded key combination, drawn like Picview's ShortcutRecorder cell:
/// a small bordered rounded box with the shortcut symbols inside.
fn key_chip(label: &str, palette: Palette) -> AnyElement {
    div()
        .flex()
        .h(px(22.))
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(palette.control_border))
        .bg(rgb(palette.window_bg))
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .text_color(rgb(palette.text))
        .child(label.to_string())
        .into_any_element()
}

fn empty_chip(palette: Palette) -> AnyElement {
    div()
        .flex()
        .w(px(64.))
        .h(px(22.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(palette.control_border))
        .bg(rgb(palette.window_bg))
        .into_any_element()
}
