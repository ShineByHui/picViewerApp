use super::controls;
use super::{ColorEditor, Overlay, SelectId};
use crate::settings::{Settings, TITLEBAR_MODES, WINDOW_RESIZE_MODES, parse_hex_color};
use crate::theme::Palette;
use crate::{i18n, settings};
use gpui_kit::{AnyElement, ClickEvent, Context, Window, div, prelude::*, px, rgb};

impl super::OptionsDialog {
    pub(super) fn render_window_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let platform = crate::platform::current();
        let hide_menubar = !platform.show_menu_bar_setting();
        let show_titlebar_hide = platform.show_hide_titlebar_setting();
        let show_transparency = platform.show_titlebar_transparency_setting();
        let show_quit_on_last = platform.show_quit_on_last_window_setting();
        let default = Settings::default();

        // Background colour: the chip keeps the hex readout and opens the
        // colour picker; the switch beside it enables the colour.
        let hex = self.draft.bg_color.clone();
        let swatch_color = parse_hex_color(&hex).unwrap_or(crate::theme::VIEWER_BG);
        let bg_enabled = self.draft.bg_color_enabled;
        let mut color_chip = div()
            .id("options-bg-color")
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(26.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(palette.control_border))
            .bg(rgb(palette.control_bg))
            .text_size(px(12.))
            .text_color(rgb(if bg_enabled {
                palette.text
            } else {
                palette.disabled_text
            }))
            .opacity(if bg_enabled { 1.0 } else { 0.5 })
            .child(
                div()
                    .size(px(14.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(palette.card_border))
                    .bg(rgb(swatch_color)),
            )
            .child(hex);
        if bg_enabled {
            color_chip = color_chip.cursor_pointer().on_click(cx.listener(
                |this, _: &ClickEvent, _window, cx| {
                    let selected = settings::parse_hex_color(&this.draft.bg_color)
                        .unwrap_or(crate::theme::VIEWER_BG);
                    this.overlay = Some(Overlay::Color(ColorEditor { selected }));
                    cx.notify();
                },
            ));
        }
        let bg_switch = controls::switch(
            cx,
            window,
            "options-bg-enabled",
            i18n::t("Background color:"),
            bg_enabled,
            true,
            palette,
            |this| {
                this.draft.bg_color_enabled = !this.draft.bg_color_enabled;
            },
        );
        let bg_control = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(color_chip)
            .child(bg_switch)
            .into_any_element();
        let bg_modified = self.draft.bg_color_enabled != default.bg_color_enabled
            || self.draft.bg_color != default.bg_color;

        let titlebar_mode = self
            .draft
            .titlebar_mode
            .clamp(0, TITLEBAR_MODES.len() as i32 - 1) as usize;
        let titlebar_control = controls::segmented(
            cx,
            window,
            "titlebar-mode",
            TITLEBAR_MODES,
            titlebar_mode,
            true,
            palette,
            |this, index| {
                this.draft.titlebar_mode = index as i32;
            },
        );

        let mut appearance = Vec::new();
        appearance.push(controls::row_reset(
            cx,
            window,
            "window-bg",
            "Background color:",
            bg_control,
            true,
            bg_modified,
            palette,
            |this| {
                let default = Settings::default();
                this.draft.bg_color_enabled = default.bg_color_enabled;
                this.draft.bg_color = default.bg_color;
            },
        ));
        appearance.push(controls::row_reset(
            cx,
            window,
            "window-titlebar",
            "Titlebar text:",
            titlebar_control,
            true,
            self.draft.titlebar_mode != default.titlebar_mode,
            palette,
            |this| this.draft.titlebar_mode = Settings::default().titlebar_mode,
        ));
        if show_titlebar_hide {
            appearance.push(controls::toggle_row(
                cx,
                window,
                "options-hide-titlebar",
                "Hide titlebar",
                self.draft.hide_titlebar,
                true,
                self.draft.hide_titlebar != default.hide_titlebar,
                palette,
                |this| {
                    this.draft.hide_titlebar = !this.draft.hide_titlebar;
                },
                |this| this.draft.hide_titlebar = Settings::default().hide_titlebar,
            ));
            // The tint only exists while the macOS glass bar is drawn; with
            // the titlebar hidden there is nothing to adjust.
            if show_transparency && !self.draft.hide_titlebar {
                let (transparency_labels, transparency_index) =
                    Self::percent_labels(self.draft.titlebar_transparency, 0, 100);
                let transparency_combo = self.combo(
                    cx,
                    window,
                    palette,
                    "titlebar-transparency",
                    SelectId::TitlebarTransparency,
                    transparency_labels,
                    transparency_index,
                    true,
                    controls::SELECT_WIDTH_SHORT,
                );
                appearance.push(controls::row_reset(
                    cx,
                    window,
                    "window-transparency",
                    "Title bar transparency:",
                    transparency_combo,
                    true,
                    self.draft.titlebar_transparency != default.titlebar_transparency,
                    palette,
                    |this| {
                        this.draft.titlebar_transparency = Settings::default().titlebar_transparency
                    },
                ));
            }
        }
        appearance.push(controls::toggle_row(
            cx,
            window,
            "options-force-dark",
            "Force dark mode",
            self.draft.force_dark_mode,
            true,
            self.draft.force_dark_mode != default.force_dark_mode,
            palette,
            |this| {
                this.draft.force_dark_mode = !this.draft.force_dark_mode;
            },
            |this| this.draft.force_dark_mode = Settings::default().force_dark_mode,
        ));
        appearance.push(controls::toggle_row(
            cx,
            window,
            "options-fullscreen-details",
            "Show titlebar text in fullscreen",
            self.draft.fullscreen_details,
            true,
            self.draft.fullscreen_details != default.fullscreen_details,
            palette,
            |this| {
                this.draft.fullscreen_details = !this.draft.fullscreen_details;
            },
            |this| this.draft.fullscreen_details = Settings::default().fullscreen_details,
        ));

        let resize_mode = self.draft.window_resize_mode as usize;
        let resize_combo = self.combo(
            cx,
            window,
            palette,
            "window-resize",
            SelectId::WindowResize,
            Self::select_labels(WINDOW_RESIZE_MODES),
            resize_mode,
            true,
            controls::SELECT_WIDTH_LONG,
        );
        let resize_labels_enabled = self.draft.window_resize_mode != 0;
        let (min_labels, min_index) = Self::percent_labels(
            self.draft.min_window_resized_percentage,
            0,
            self.draft.max_window_resized_percentage,
        );
        let min_combo = self.combo(
            cx,
            window,
            palette,
            "min-resize",
            SelectId::MinWindowSize,
            min_labels,
            min_index,
            resize_labels_enabled,
            controls::SELECT_WIDTH_SHORT,
        );
        let (max_labels, max_index) = Self::percent_labels(
            self.draft.max_window_resized_percentage,
            self.draft.min_window_resized_percentage,
            100,
        );
        let max_combo = self.combo(
            cx,
            window,
            palette,
            "max-resize",
            SelectId::MaxWindowSize,
            max_labels,
            max_index,
            resize_labels_enabled,
            controls::SELECT_WIDTH_SHORT,
        );

        let mut window_rows = Vec::new();
        window_rows.push(controls::row_reset(
            cx,
            window,
            "window-resize",
            "Window matches image size:",
            resize_combo,
            true,
            self.draft.window_resize_mode != default.window_resize_mode,
            palette,
            |this| this.draft.window_resize_mode = Settings::default().window_resize_mode,
        ));
        window_rows.push(controls::row_reset(
            cx,
            window,
            "window-min-size",
            "Minimum size:",
            min_combo,
            resize_labels_enabled,
            self.draft.min_window_resized_percentage != default.min_window_resized_percentage,
            palette,
            |this| {
                this.draft.min_window_resized_percentage =
                    Settings::default().min_window_resized_percentage
            },
        ));
        window_rows.push(controls::row_reset(
            cx,
            window,
            "window-max-size",
            "Maximum size:",
            max_combo,
            resize_labels_enabled,
            self.draft.max_window_resized_percentage != default.max_window_resized_percentage,
            palette,
            |this| {
                this.draft.max_window_resized_percentage =
                    Settings::default().max_window_resized_percentage
            },
        ));
        if show_quit_on_last {
            window_rows.push(controls::toggle_row(
                cx,
                window,
                "options-quit-on-last",
                "Quit on last window closed",
                self.draft.quit_on_last_window,
                true,
                self.draft.quit_on_last_window != default.quit_on_last_window,
                palette,
                |this| {
                    this.draft.quit_on_last_window = !this.draft.quit_on_last_window;
                },
                |this| this.draft.quit_on_last_window = Settings::default().quit_on_last_window,
            ));
        }

        let mut interface = Vec::new();
        if !hide_menubar {
            interface.push(controls::toggle_row(
                cx,
                window,
                "options-menubar",
                "Show menubar",
                self.draft.menu_bar_enabled,
                true,
                self.draft.menu_bar_enabled != default.menu_bar_enabled,
                palette,
                |this| {
                    this.draft.menu_bar_enabled = !this.draft.menu_bar_enabled;
                },
                |this| this.draft.menu_bar_enabled = Settings::default().menu_bar_enabled,
            ));
        }
        interface.push(controls::toggle_row(
            cx,
            window,
            "options-quick-bar",
            "Show quick action bar",
            self.draft.quick_bar_enabled,
            true,
            self.draft.quick_bar_enabled != default.quick_bar_enabled,
            palette,
            |this| {
                this.draft.quick_bar_enabled = !this.draft.quick_bar_enabled;
            },
            |this| this.draft.quick_bar_enabled = Settings::default().quick_bar_enabled,
        ));
        interface.push(controls::toggle_row(
            cx,
            window,
            "options-sidebar",
            "Show thumbnail sidebar",
            self.draft.sidebar_enabled,
            true,
            self.draft.sidebar_enabled != default.sidebar_enabled,
            palette,
            |this| {
                this.draft.sidebar_enabled = !this.draft.sidebar_enabled;
            },
            |this| this.draft.sidebar_enabled = Settings::default().sidebar_enabled,
        ));
        interface.push(controls::toggle_row(
            cx,
            window,
            "options-guide-fixed-size",
            "Fixed-size guide page",
            self.draft.guide_fixed_size_enabled,
            true,
            self.draft.guide_fixed_size_enabled != default.guide_fixed_size_enabled,
            palette,
            |this| {
                this.draft.guide_fixed_size_enabled = !this.draft.guide_fixed_size_enabled;
            },
            |this| {
                this.draft.guide_fixed_size_enabled = Settings::default().guide_fixed_size_enabled
            },
        ));
        let drag_label = i18n::tf(
            "{} + drag to move window",
            &[&self.draft.ctrl_drag_key_name()],
        );
        interface.push(controls::toggle_row(
            cx,
            window,
            "options-ctrl-drag",
            drag_label,
            self.draft.ctrl_drag_window,
            true,
            self.draft.ctrl_drag_window != default.ctrl_drag_window,
            palette,
            |this| {
                this.draft.ctrl_drag_window = !this.draft.ctrl_drag_window;
            },
            |this| this.draft.ctrl_drag_window = Settings::default().ctrl_drag_window,
        ));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .child(controls::section("Appearance", appearance, palette))
            .child(controls::section("Window", window_rows, palette))
            .child(controls::section("Interface", interface, palette))
            .into_any_element()
    }
}
