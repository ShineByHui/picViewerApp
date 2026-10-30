use super::*;

impl super::OptionsDialog {
    pub(super) fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = None;
        self.restore_bindings(cx);
        cx.notify();
    }
    pub(super) fn render_overlay(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let Some(overlay) = &mut self.overlay else {
            return div().into_any_element();
        };

        let close_dim = cx.listener(|this, _: &ClickEvent, _window, cx| {
            this.dismiss_overlay(cx);
        });

        let panel: AnyElement = match overlay {
            Overlay::Shortcut(editor) => {
                let index = editor.index;
                let capture_focus = self.capture_focus.clone();
                let def = DEFS[index];
                let display = if editor.values.is_empty() {
                    String::new()
                } else {
                    shortcuts::readable_shortcuts(&editor.values)
                };
                let error = editor.error.clone();

                let key_field = widgets::key_capture_field(
                    cx,
                    "shortcut-capture",
                    &display,
                    true,
                    palette,
                    &capture_focus,
                    |_, _window, cx| cx.notify(),
                    |this, event: &KeyDownEvent, _window, cx| {
                        if event.keystroke.key == "escape" {
                            this.dismiss_overlay(cx);
                            return;
                        }
                        if shortcuts::is_modifier_only(&event.keystroke) {
                            return;
                        }
                        if let Some(Overlay::Shortcut(editor)) = &mut this.overlay {
                            editor.values = vec![shortcuts::shortcut_string(&event.keystroke)];
                            editor.error = None;
                        }
                        cx.notify();
                    },
                );

                let mut content = div().flex().flex_col().gap(px(10.)).w(px(420.));
                content = content
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text))
                            .child(i18n::t("Modify Shortcuts")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_text))
                            .child(i18n::tf(
                                "{} — press a new key combination",
                                &[&shortcuts::display_name(&def)],
                            )),
                    )
                    .child(key_field);
                if let Some(error) = error {
                    content = content.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xE5484D))
                            .child(error),
                    );
                }
                content = content.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .child(widgets::button(
                            cx,
                            "shortcut-restore",
                            "Restore Defaults",
                            false,
                            true,
                            palette,
                            move |this, _window, cx| {
                                if let Some(Overlay::Shortcut(editor)) = &mut this.overlay {
                                    editor.values = shortcuts::defaults_for(DEFS[index].key);
                                    editor.error = None;
                                }
                                cx.notify();
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(widgets::button(
                                    cx,
                                    "shortcut-cancel",
                                    "Cancel",
                                    false,
                                    true,
                                    palette,
                                    |this, _window, cx| this.dismiss_overlay(cx),
                                ))
                                .child(widgets::button(
                                    cx,
                                    "shortcut-ok",
                                    "OK",
                                    true,
                                    true,
                                    palette,
                                    |this, _window, cx| this.confirm_shortcut(cx),
                                )),
                        ),
                );
                content.into_any_element()
            }
            Overlay::Color(editor) => {
                let palette_colors: [u32; 30] = [
                    0x000000, 0x1D1D1F, 0x212121, 0x2C2C2E, 0x3A3A3C, 0x545457, 0x7F7F7F, 0xA0A0A5,
                    0xD1D1D6, 0xECECEC, 0xF2F2F7, 0xFFFFFF, 0x0A84FF, 0x5E5CE6, 0xBF5AF2, 0xFF2D55,
                    0xFF453A, 0xFF9F0A, 0xFFD60A, 0x30D158, 0x28CD41, 0x64D2FF, 0x0A84FF, 0x32ADE6,
                    0xAC8E68, 0x8E8E93, 0x48484A, 0x2D2D2F, 0x141414, 0x1C1C1E,
                ];
                let mut grid = div().flex().flex_wrap().gap(px(5.)).w(px(30. * 6. + 25.));
                for color in palette_colors {
                    let selected = editor.selected == color;
                    grid = grid.child(
                        div()
                            .id(("color-swatch", color as u64))
                            .size(px(30.))
                            .rounded(px(4.))
                            .border_2()
                            .border_color(rgb(if selected {
                                palette.accent
                            } else {
                                palette.control_border
                            }))
                            .bg(rgb(color))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                                if let Some(Overlay::Color(editor)) = &mut this.overlay {
                                    editor.selected = color;
                                }
                                cx.notify();
                            })),
                    );
                }

                let mut content = div().flex().flex_col().gap(px(12.)).w(px(230.));
                content = content
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text))
                            .child(i18n::t("Select Color")),
                    )
                    .child(grid)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                div()
                                    .size(px(16.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(rgb(palette.control_border))
                                    .bg(rgb(editor.selected)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_text))
                                    .child(settings::format_hex_color(editor.selected)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(widgets::button(
                                cx,
                                "color-cancel",
                                "Cancel",
                                false,
                                true,
                                palette,
                                |this, _window, cx| this.dismiss_overlay(cx),
                            ))
                            .child(widgets::button(
                                cx,
                                "color-ok",
                                "OK",
                                true,
                                true,
                                palette,
                                |this, _window, cx| {
                                    if let Some(Overlay::Color(editor)) = &this.overlay {
                                        this.draft.bg_color =
                                            settings::format_hex_color(editor.selected);
                                    }
                                    this.overlay = None;
                                    cx.notify();
                                },
                            )),
                    );
                content.into_any_element()
            }
            Overlay::Notice(message) => {
                let message = message.clone();
                let mut content = div().flex().flex_col().gap(px(12.)).w(px(360.));
                content = content
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text))
                            .child(i18n::t("Restart Required")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.text))
                            .child(message),
                    )
                    .child(div().flex().justify_end().child(widgets::button(
                        cx,
                        "notice-ok",
                        "OK",
                        true,
                        true,
                        palette,
                        |this, _window, cx| this.dismiss_overlay(cx),
                    )));
                content.into_any_element()
            }
        };

        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::rgba(0x00000055))
            .id("options-overlay")
            .on_click(close_dim)
            .child(
                div()
                    .id("options-overlay-panel")
                    .flex()
                    .flex_col()
                    .p(px(18.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(palette.separator))
                    .bg(rgb(palette.window_bg))
                    .shadow_xl()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
                    )
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.stop_propagation()))
                    .child(panel),
            )
            .into_any_element()
    }
}
