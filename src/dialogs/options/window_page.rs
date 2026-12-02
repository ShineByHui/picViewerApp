use super::{
    ColorEditor, InteractiveElement, IntoElement, Overlay, ParentElement, SelectId,
    StatefulInteractiveElement, Styled,
};
use crate::settings::{TITLEBAR_MODES, WINDOW_RESIZE_MODES};
use crate::theme::Palette;
use crate::ui::widgets;
use crate::{i18n, settings};
use gpui_kit::{AnyElement, ClickEvent, Context, div, px, rgb};

impl super::OptionsDialog {
    pub(super) fn render_window_page(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let hex = self.draft.bg_color.clone();
        let swatch_color = settings::parse_hex_color(&hex).unwrap_or(crate::theme::VIEWER_BG);
        // qView disables the colour button while the checkbox is off, so the
        // row reads as one control instead of two independent ones.
        let bg_enabled = self.draft.bg_color_enabled;
        let mut color_button = div()
            .id("options-bg-color")
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(22.))
            .px(px(8.))
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(palette.control_border))
            .bg(rgb(palette.control_bg))
            .text_size(px(12.))
            .text_color(rgb(if bg_enabled {
                palette.text
            } else {
                palette.disabled_text
            }))
            .opacity(if bg_enabled { 1.0 } else { 0.6 })
            .child(
                div()
                    .size(px(13.))
                    .rounded(px(2.))
                    .border_1()
                    .border_color(rgb(palette.control_border))
                    .bg(rgb(swatch_color)),
            )
            .child(hex);
        if bg_enabled {
            color_button = color_button.cursor_pointer().on_click(cx.listener(
                |this, _: &ClickEvent, _window, cx| {
                    let selected = settings::parse_hex_color(&this.draft.bg_color)
                        .unwrap_or(crate::theme::VIEWER_BG);
                    this.overlay = Some(Overlay::Color(ColorEditor { selected }));
                    cx.notify();
                },
            ));
        }

        let bg_checkbox = widgets::checkbox(
            cx,
            "options-bg-enabled",
            "Background color:",
            bg_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.bg_color_enabled = !this.draft.bg_color_enabled;
                cx.notify();
            },
        );

        let bg_row = div()
            .flex()
            .items_center()
            .w_full()
            // QFormLayout right-aligns the label widget, so the checkbox ends
            // at the same edge as the other labels in the column.
            .child(
                div()
                    .w(px(widgets::FORM_LABEL_WIDTH))
                    .pr(px(8.))
                    .flex()
                    .justify_end()
                    .child(bg_checkbox),
            )
            .child(color_button);

        let titlebar_mode = self.draft.titlebar_mode;
        let mut titlebar_radios = div().flex().flex_col().gap(px(1.));
        for (index, label) in TITLEBAR_MODES.iter().enumerate() {
            titlebar_radios = titlebar_radios.child(widgets::radio(
                cx,
                ("titlebar-mode", index as u64),
                *label,
                titlebar_mode == index as i32,
                true,
                palette,
                move |this, _window, cx| {
                    this.draft.titlebar_mode = index as i32;
                    cx.notify();
                },
            ));
        }
        let titlebar_row = div()
            .flex()
            .items_start()
            .w_full()
            .py(px(2.))
            .child(widgets::form_label("Titlebar text:", palette, true))
            .child(div().flex_1().child(titlebar_radios));

        let resize_mode = self.draft.window_resize_mode as usize;
        let resize_combo = self.combo(
            cx,
            palette,
            "window-resize",
            SelectId::WindowResize,
            Self::select_labels(WINDOW_RESIZE_MODES),
            resize_mode,
            true,
            185.,
        );
        let resize_labels_enabled = self.draft.window_resize_mode != 0;
        let (min_labels, min_index) = Self::percent_labels(
            self.draft.min_window_resized_percentage,
            0,
            self.draft.max_window_resized_percentage,
        );
        let min_combo = self.combo(
            cx,
            palette,
            "min-resize",
            SelectId::MinWindowSize,
            min_labels,
            min_index,
            resize_labels_enabled,
            152.,
        );
        let (max_labels, max_index) = Self::percent_labels(
            self.draft.max_window_resized_percentage,
            self.draft.min_window_resized_percentage,
            100,
        );
        let max_combo = self.combo(
            cx,
            palette,
            "max-resize",
            SelectId::MaxWindowSize,
            max_labels,
            max_index,
            resize_labels_enabled,
            152.,
        );

        let platform = crate::platform::current();
        let hide_menubar = !platform.show_menu_bar_setting();
        let show_titlebar_hide = platform.show_hide_titlebar_setting();
        let show_fullscreen_details = true;
        let show_quit_on_last = platform.show_quit_on_last_window_setting();

        let mut page = div().flex().flex_col().gap(px(4.));
        page = page.child(bg_row);
        page = page.child(titlebar_row);
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "Window matches image size:",
            resize_combo,
            palette,
        ));
        page = page.child(widgets::form_row_disabled(
            "Minimum size:",
            min_combo,
            palette,
            resize_labels_enabled,
        ));
        page = page.child(widgets::form_row_disabled(
            "Maximum size:",
            max_combo,
            palette,
            resize_labels_enabled,
        ));
        page = page.child(widgets::v_space(6.));

        if !hide_menubar {
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-menubar",
                "Show menubar",
                self.draft.menu_bar_enabled,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.menu_bar_enabled = !this.draft.menu_bar_enabled;
                    cx.notify();
                },
            )));
        }
        if show_titlebar_hide {
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-hide-titlebar",
                "Hide titlebar",
                self.draft.hide_titlebar,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.hide_titlebar = !this.draft.hide_titlebar;
                    cx.notify();
                },
            )));
            // The tint only exists while the macOS glass bar is drawn; with
            // the titlebar hidden there is nothing to adjust.
            if platform.show_titlebar_transparency_setting() && !self.draft.hide_titlebar {
                let (transparency_labels, transparency_index) =
                    Self::percent_labels(self.draft.titlebar_transparency, 0, 100);
                let transparency_combo = self.combo(
                    cx,
                    palette,
                    "titlebar-transparency",
                    SelectId::TitlebarTransparency,
                    transparency_labels,
                    transparency_index,
                    true,
                    152.,
                );
                page = page.child(widgets::form_row(
                    "Title bar transparency:",
                    transparency_combo,
                    palette,
                ));
            }
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-force-dark",
                "Force dark mode",
                self.draft.force_dark_mode,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.force_dark_mode = !this.draft.force_dark_mode;
                    cx.notify();
                },
            )));
        }
        if show_fullscreen_details {
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-fullscreen-details",
                "Show titlebar text in fullscreen",
                self.draft.fullscreen_details,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.fullscreen_details = !this.draft.fullscreen_details;
                    cx.notify();
                },
            )));
        }
        if show_quit_on_last {
            page = page.child(widgets::form_row_control(widgets::checkbox(
                cx,
                "options-quit-on-last",
                "Quit on last window closed",
                self.draft.quit_on_last_window,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.quit_on_last_window = !this.draft.quit_on_last_window;
                    cx.notify();
                },
            )));
        }
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-quick-bar",
            "Show quick action bar",
            self.draft.quick_bar_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.quick_bar_enabled = !this.draft.quick_bar_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-sidebar",
            "Show thumbnail sidebar",
            self.draft.sidebar_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.sidebar_enabled = !this.draft.sidebar_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-guide-fixed-size",
            "Fixed-size guide page",
            self.draft.guide_fixed_size_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.guide_fixed_size_enabled = !this.draft.guide_fixed_size_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-ctrl-drag",
            i18n::tf(
                "{} + drag to move window",
                &[&self.draft.ctrl_drag_key_name()],
            ),
            self.draft.ctrl_drag_window,
            true,
            palette,
            |this, _window, cx| {
                this.draft.ctrl_drag_window = !this.draft.ctrl_drag_window;
                cx.notify();
            },
        )));
        page.into_any_element()
    }
}
