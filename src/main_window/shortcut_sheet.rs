//! Read-only shortcut reference overlay (`?`).
//!
//! Shows the current effective key bindings grouped like Settings →
//! Shortcuts. Nothing here writes configuration; custom bindings are read
//! from `AppState::prefs.shortcuts`.

use gpui_kit::{
    AnyElement, Context, Keystroke, MouseButton, MouseDownEvent, ScrollEvent, ScrollHandle,
    StatefulInteractiveElement, Window, div, point, px, rgb,
};

use super::{InteractiveElement, IntoElement, MainWindow, ParentElement, RenderSettings, Styled};
use crate::app_state;
use crate::shortcuts;
use crate::theme::Palette;

fn group_label(group: &str) -> &'static str {
    match group {
        "files" => "Shortcut Group Files",
        "view" => "Shortcut Group View",
        "animation" => "Shortcut Group Animation",
        _ => "Shortcut Group Window",
    }
}

#[derive(Default)]
pub(super) struct ShortcutSheet {
    pub(super) open: bool,
    pub(super) scroll: ScrollHandle,
}

impl MainWindow {
    pub(crate) fn handle_shortcut_sheet_key(
        &mut self,
        keystroke: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = keystroke.key.as_str();
        let no_command = !keystroke.modifiers.platform
            && !keystroke.modifiers.control
            && !keystroke.modifiers.alt;
        // Some backends report Shift+/ as key "/" with the shift flag while
        // others report the shifted character directly.
        let plain_question =
            no_command && (key == "?" || (key == "/" && keystroke.modifiers.shift));
        if self.shortcut_sheet.open {
            if key == "escape" || plain_question {
                self.shortcut_sheet.open = false;
                cx.notify();
                return true;
            }
            // Swallow other plain keys so viewer shortcuts do not run behind
            // the reference sheet; arrows, PageUp/PageDown and Home/End scroll
            // the list when it overflows. Keep system chords (Cmd+Q etc.) alive.
            if no_command {
                match key {
                    "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                        self.scroll_shortcut_sheet(key);
                        cx.notify();
                    }
                    _ => {}
                }
                return true;
            }
            return false;
        }
        if !plain_question || self.context_menu.is_some() || self.chrome.menu_bar.is_some() {
            return false;
        }
        self.shortcut_sheet.scroll.set_offset(point(px(0.), px(0.)));
        self.shortcut_sheet.open = true;
        cx.notify();
        true
    }

    /// Move the shortcut sheet's scroll offset by one key step, clamped to the
    /// scrollable range (offsets are non-positive, matching GPUI scroll state).
    fn scroll_shortcut_sheet(&self, key: &str) {
        let handle = &self.shortcut_sheet.scroll;
        let offset = handle.offset();
        let max = handle.max_offset().y.as_f32().max(0.0);
        let viewport = handle.bounds().size.height.as_f32();
        let page_step = if viewport > 0.0 {
            (viewport * 0.85).max(40.0)
        } else {
            240.0
        };
        const LINE_STEP: f32 = 48.0;
        let current = offset.y.as_f32();
        let target = match key {
            "up" => current + LINE_STEP,
            "down" => current - LINE_STEP,
            "pageup" => current + page_step,
            "pagedown" => current - page_step,
            "home" => 0.0,
            "end" => -max,
            _ => return,
        };
        handle.set_offset(point(offset.x, px(target.clamp(-max, 0.0))));
    }

    pub(super) fn render_shortcut_sheet(
        &self,
        _settings: &RenderSettings,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.shortcut_sheet.open {
            return None;
        }
        let os = cx.platform_info().os;
        let configured = app_state::state(cx).prefs.shortcuts.clone();
        let render_group = |group: &'static str| -> AnyElement {
            let mut column = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .gap(px(1.))
                .child(
                    div()
                        .mt(px(6.))
                        .mb(px(2.))
                        .px(px(2.))
                        .text_size(px(11.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.secondary_text))
                        .child(crate::i18n::t(group_label(group))),
                );
            for def in shortcuts::DEFS
                .iter()
                .filter(|def| shortcuts::group(def.key) == group)
            {
                let values = configured
                    .get(def.key)
                    .cloned()
                    .unwrap_or_else(|| shortcuts::defaults_for(def.key));
                let shortcut = crate::shortcut_format::readable_shortcuts(&values, os);
                let empty = shortcut.is_empty();
                let shortcut_label = if empty { "—".to_string() } else { shortcut };
                column = column.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(19.))
                        .px(px(2.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_color(rgb(palette.text))
                                .child(shortcuts::display_name(def)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .ml(px(10.))
                                .text_size(px(11.))
                                .text_color(rgb(if empty {
                                    palette.disabled_text
                                } else {
                                    palette.secondary_text
                                }))
                                .child(shortcut_label),
                        ),
                );
            }
            column.into_any_element()
        };
        // Keep the two columns balanced: files+window on the left (19 rows),
        // view+animation on the right (19 rows).
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .child(render_group("files"))
            .child(render_group("window"));
        let right = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .child(render_group("view"))
            .child(render_group("animation"));
        let viewport = window.viewport_size();
        let max_height = (viewport.height.as_f32() - 60.).max(160.);
        let panel = div()
            .w(px(660.))
            .max_w(px((viewport.width.as_f32() - 32.).max(240.)))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(palette.separator))
            .bg(rgb(palette.content_bg))
            .overflow_hidden()
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(px(34.))
                    .px(px(14.))
                    .border_b_1()
                    .border_color(rgb(palette.separator))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text))
                            .child(crate::i18n::t("Shortcuts")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(palette.secondary_text))
                            .child("? / Esc"),
                    ),
            )
            .child(
                div()
                    .id("shortcut-sheet-body")
                    .flex()
                    .items_start()
                    .gap(px(20.))
                    .px(px(14.))
                    .py(px(8.))
                    .max_h(px((max_height - 40.).max(80.)))
                    .overflow_y_scroll()
                    .track_scroll(&self.shortcut_sheet.scroll)
                    .child(left)
                    .child(right),
            );
        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui_kit::rgba(0x00000066))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                        this.shortcut_sheet.open = false;
                        cx.notify();
                        cx.stop_propagation();
                    }),
                )
                .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                            }),
                        )
                        .child(panel),
                )
                .into_any_element(),
        )
    }
}
