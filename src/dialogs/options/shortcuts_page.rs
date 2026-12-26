use super::controls;
use super::{
    InteractiveElement, IntoElement, Overlay, ParentElement, SHORTCUT_VALUE_WIDTH, ShortcutEditor,
    StatefulInteractiveElement, Styled,
};
use crate::shortcuts::DEFS;
use crate::theme::Palette;
use crate::{i18n, shortcuts};
use gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, MouseButton, MouseDownEvent, SharedString, Window,
    div, prelude::*, px, rgb,
};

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
        // Clear unconditionally. Closing the dialog through the system close
        // button restores the bindings without resetting this flag, so trusting
        // it would skip the pause on the next edit and let a global shortcut
        // fire while the user is recording a new one.
        cx.clear_key_bindings();
        self.bindings_suspended = true;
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
                if !value.is_empty()
                    && other.iter().any(|other| {
                        !other.is_empty()
                            && crate::shortcut_format::shortcuts_match(value, other, os)
                    })
                {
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
    pub(super) fn clear_all_shortcuts(&mut self, cx: &mut Context<Self>) {
        for def in DEFS {
            self.draft_shortcuts.insert(def.key.to_string(), Vec::new());
        }
        cx.notify();
    }
    /// Whether any draft shortcut still has a binding to clear.
    pub(super) fn can_clear_shortcuts(&self) -> bool {
        self.draft_shortcuts
            .values()
            .any(|values| !values.is_empty())
    }
    pub(super) fn render_shortcuts_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let os = cx.platform_info().os;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(32.))
            .w_full()
            .px(px(14.))
            .border_b_1()
            .border_color(rgb(palette.card_border))
            .text_size(px(12.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(rgb(palette.secondary_text))
            .child(div().flex_1().child(i18n::t("Action")))
            .child(div().w(px(SHORTCUT_VALUE_WIDTH)).child(i18n::t("Shortcut")));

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

        let group_bg = gpui_kit::rgba(if palette.dark { 0xFFFFFF0D } else { 0x00000006 });
        let stripe_bg = gpui_kit::rgba(if palette.dark { 0xFFFFFF08 } else { 0x00000004 });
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
                        .flex_none()
                        .items_center()
                        .h(px(30.))
                        .w_full()
                        .px(px(14.))
                        .bg(group_bg)
                        .text_size(px(12.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.secondary_text))
                        .child(i18n::t(group_label(group))),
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
            let modified = values != shortcuts::defaults_for(def.key);
            let reset_key = def.key;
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
            // The key-value cell is a tab stop; Enter/Space on it start the
            // same recording flow as a click.
            let focus = controls::keyed_focus(
                window,
                cx,
                ElementId::from(format!("options-shortcut-focus-{index}")),
            );
            let focused = controls::focus_visible(&focus, window);
            let focus_for_mouse = focus.clone();
            let row_bg = if selected {
                rgb(palette.selection)
            } else if stripe.is_multiple_of(2) {
                rgb(palette.card_bg)
            } else {
                stripe_bg
            };
            let row = div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(34.))
                .w_full()
                .bg(row_bg)
                .text_size(px(13.))
                .text_color(rgb(if selected {
                    palette.on_accent
                } else {
                    palette.text
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .child(shortcuts::display_name(&def)),
                        )
                        .when(modified, |this| {
                            this.child(controls::reset_button(
                                cx,
                                window,
                                ElementId::from(format!("options-reset-shortcut-{reset_key}")),
                                palette,
                                move |this| {
                                    this.draft_shortcuts.insert(
                                        reset_key.to_string(),
                                        shortcuts::defaults_for(reset_key),
                                    );
                                },
                            ))
                        }),
                )
                .child(
                    controls::track_tab_span(&focus, div())
                        .id(("shortcut-value", index as u64))
                        .w(px(SHORTCUT_VALUE_WIDTH))
                        .h_full()
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(4.))
                        .border_2()
                        .border_color(gpui_kit::rgba(controls::ring_color(focused, palette)))
                        .cursor_pointer()
                        .track_focus(&focus.tab_stop(true))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_this, _: &MouseDownEvent, window, cx| {
                                super::controls::mark_pointer_nav();
                                window.focus(&focus_for_mouse, cx);
                            }),
                        )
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
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.card_border))
                    .bg(rgb(palette.card_bg))
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .id("shortcut-table-scroll")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.page_scroll[3])
                            .child(rows),
                    ),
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
        .px(px(9.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.card_border))
        .bg(rgb(palette.control_bg))
        .items_center()
        .justify_center()
        .text_size(px(11.5))
        .text_color(rgb(palette.text))
        .child(label.to_string())
        .into_any_element()
}

fn empty_chip(palette: Palette) -> AnyElement {
    div()
        .flex()
        .w(px(64.))
        .h(px(22.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.card_border))
        .bg(rgb(palette.control_bg))
        .into_any_element()
}
