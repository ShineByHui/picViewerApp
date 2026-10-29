//! qView's Settings dialog, reproduced category by category.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use gpui_kit::{
    AnyElement, ClickEvent, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    ScrollHandle, SharedString, Window, div, prelude::*, px, rgb,
};

use crate::{
    app_state::{self, AppState},
    i18n,
    settings::{
        self, AFTER_DELETE_MODES, COLOR_SPACE_MODES, CROP_MODES, LANGUAGES, PRELOADING_MODES,
        SCROLL_ZOOM_MODES, SLIDESHOW_DIRECTIONS, SORT_MODES, Settings, TITLEBAR_MODES,
        WINDOW_RESIZE_MODES,
    },
    shortcuts::{self, DEFS},
    theme::{Palette, icons},
    ui::{
        menu::{self, DropdownClose, DropdownSelect},
        widgets,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectId {
    WindowResize,
    ScrollZoom,
    CropMode,
    ColorSpace,
    Language,
    Sort,
    Preloading,
    SlideshowDirection,
    AfterDelete,
}

struct ShortcutEditor {
    index: usize,
    values: Vec<String>,
    error: Option<SharedString>,
}

struct ColorEditor {
    selected: u32,
}

enum Overlay {
    Shortcut(ShortcutEditor),
    Color(ColorEditor),
    Notice(SharedString),
}

pub struct OptionsDialog {
    focus_handle: FocusHandle,
    capture_focus: FocusHandle,
    active_tab: usize,
    draft: Settings,
    draft_shortcuts: BTreeMap<String, Vec<String>>,
    open_select: Option<SelectId>,
    /// Scroll state of the open combo popup, created when it opens so the
    /// current row can be brought into view for long lists.
    select_scroll: Option<ScrollHandle>,
    overlay: Option<Overlay>,
    selected_shortcut: Option<usize>,
    language_notice_shown: bool,
    bindings_suspended: bool,
    viewport_height: f32,
    first_frame: bool,
}

impl OptionsDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = app_state::state(cx);
        Self {
            focus_handle: cx.focus_handle(),
            capture_focus: cx.focus_handle(),
            active_tab: 1,
            draft: state.settings().clone(),
            draft_shortcuts: state.prefs.shortcuts.clone(),
            open_select: None,
            select_scroll: None,
            overlay: None,
            selected_shortcut: None,
            language_notice_shown: false,
            bindings_suspended: false,
            viewport_height: 530.,
            first_frame: true,
        }
    }

    /// Refresh the draft when a hidden Settings window is reopened, so a
    /// cancelled edit never leaks into the next visit.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let state = app_state::state(cx);
        self.draft = state.settings().clone();
        self.draft_shortcuts = state.prefs.shortcuts.clone();
        self.open_select = None;
        self.select_scroll = None;
        self.overlay = None;
        self.selected_shortcut = None;
        self.language_notice_shown = false;
        self.restore_bindings(cx);
        cx.notify();
    }

    fn is_dirty(&self, cx: &Context<Self>) -> bool {
        let state = app_state::state(cx);
        self.draft != state.prefs.options || self.draft_shortcuts != state.prefs.shortcuts
    }

    fn can_restore_defaults(&self) -> bool {
        self.draft != Settings::default() || self.draft_shortcuts != shortcuts::default_map()
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        {
            let state = cx.global_mut::<AppState>();
            state.prefs.options = self.draft.clone();
            state.prefs.shortcuts = self.draft_shortcuts.clone();
            state.save();
        }
        crate::windows::rebind_keys(cx);
        crate::windows::refresh_menus(cx);
        self.bindings_suspended = false;
        let windows = cx.global::<AppState>().main_windows.clone();
        for view in windows {
            view.update(cx, |main, cx| {
                main.apply_settings_changes(cx);
                cx.notify();
            });
        }
        self.open_select = None;
        self.select_scroll = None;
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_bindings(cx);
        crate::ui::window::hide_window(window);
    }

    fn restore_bindings(&mut self, cx: &mut Context<Self>) {
        if self.bindings_suspended {
            crate::windows::rebind_keys(cx);
            self.bindings_suspended = false;
        }
    }

    fn restore_defaults(&mut self, cx: &mut Context<Self>) {
        self.draft = Settings::default();
        self.draft_shortcuts = shortcuts::default_map();
        self.open_select = None;
        self.select_scroll = None;
        cx.notify();
    }

    fn apply_select(&mut self, id: SelectId, index: usize, cx: &mut Context<Self>) {
        match id {
            SelectId::WindowResize => self.draft.window_resize_mode = index as i32,
            SelectId::ScrollZoom => self.draft.scroll_zoom = index as i32,
            SelectId::CropMode => self.draft.crop_mode = index as i32,
            SelectId::ColorSpace => self.draft.color_space_conversion = index as i32,
            SelectId::Language => {
                let new_language = LANGUAGES
                    .get(index)
                    .map(|(code, _)| code.to_string())
                    .unwrap_or_else(|| "system".to_string());
                if self.draft.language != new_language {
                    self.draft.language = new_language;
                    if !self.language_notice_shown {
                        self.language_notice_shown = true;
                        self.overlay = Some(Overlay::Notice(
                            "You must restart picViewerApp to change the language.".into(),
                        ));
                    }
                }
            }
            SelectId::Sort => self.draft.sort_mode = index as i32,
            SelectId::Preloading => self.draft.preloading_mode = index as i32,
            SelectId::SlideshowDirection => self.draft.slideshow_reversed = index == 1,
            SelectId::AfterDelete => self.draft.after_delete = index as i32,
        }
        self.open_select = None;
        self.select_scroll = None;
        cx.notify();
    }

    fn select_labels(labels: &'static [&'static str]) -> Arc<[&'static str]> {
        Arc::from(labels)
    }

    fn language_labels() -> Arc<[&'static str]> {
        Arc::from(LANGUAGES.iter().map(|(_, name)| *name).collect::<Vec<_>>())
    }

    #[allow(clippy::too_many_arguments)]
    fn combo(
        &mut self,
        cx: &mut Context<Self>,
        palette: Palette,
        id: &'static str,
        select_id: SelectId,
        labels: Arc<[&'static str]>,
        current: usize,
        width: f32,
    ) -> AnyElement {
        let is_open = self.open_select == Some(select_id);
        let select = ui_widgets_select(
            cx,
            id,
            labels.clone(),
            current,
            width,
            palette,
            is_open,
            select_id,
        );
        // Keep the popup inside the dialog: the language list alone is taller
        // than the window, and anything past the window edge is unreachable.
        let max_height = combo_popup_max_height(self.viewport_height);
        let scroll = self.select_scroll.clone();

        let wrapper = div()
            .relative()
            .w(px(width))
            .child(select)
            .when(is_open, |this| {
                let select_cb: DropdownSelect<Self> = Rc::new(move |this, index, _window, cx| {
                    this.apply_select(select_id, index, cx);
                });
                let close_cb: DropdownClose<Self> = Rc::new(move |this, _window, cx| {
                    this.open_select = None;
                    this.select_scroll = None;
                    cx.notify();
                });
                this.child(menu::dropdown(
                    cx,
                    format!("options-dropdown-{id}"),
                    labels,
                    current,
                    width,
                    widgets::ROW_HEIGHT + 3.,
                    max_height,
                    palette,
                    select_cb,
                    close_cb,
                    scroll,
                ))
            });
        wrapper.into_any_element()
    }

    fn open_shortcut_editor(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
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

    fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = None;
        self.restore_bindings(cx);
        cx.notify();
    }

    fn shortcut_conflict(&self, values: &[String], index: usize) -> Option<SharedString> {
        for (other_index, def) in DEFS.iter().enumerate() {
            if other_index == index {
                continue;
            }
            let Some(other) = self.draft_shortcuts.get(def.key) else {
                continue;
            };
            for value in values {
                if !value.is_empty() && other.contains(value) {
                    let shortcut = shortcuts::readable_shortcut(value);
                    let action = shortcuts::readable_name(def.key);
                    return Some(
                        i18n::tf("\"{}\" is already bound to \"{}\"", &[&shortcut, &action]).into(),
                    );
                }
            }
        }
        None
    }

    fn confirm_shortcut(&mut self, cx: &mut Context<Self>) {
        let (index, values) = match &self.overlay {
            Some(Overlay::Shortcut(editor)) => (editor.index, editor.values.clone()),
            _ => return,
        };
        if let Some(conflict) = self.shortcut_conflict(&values, index) {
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

    /// qView's tabbed Settings layout: a horizontal tab bar on top of a single
    /// page frame, instead of a vertical category list.
    fn render_tabs(&self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        let tabs = [
            ("Window", icons::WINDOW),
            ("Image", icons::IMAGE),
            ("Miscellaneous", icons::TUNE),
            ("Shortcuts", icons::KEYBOARD),
        ];
        let mut bar = div()
            .relative()
            .flex()
            .items_end()
            .gap(px(1.))
            .w_full()
            .h(px(TAB_BAR_HEIGHT))
            // Painted first so the selected tab can cover the pane's top edge
            // and connect to the page below it.
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(1.))
                    .bg(rgb(palette.separator)),
            );
        for (index, (label, glyph)) in tabs.iter().enumerate() {
            let selected = self.active_tab == index;
            let mut tab = div()
                .id(("options-tab", index as u64))
                .flex()
                .items_center()
                .gap(px(7.))
                .h(px(if selected {
                    TAB_BAR_HEIGHT
                } else {
                    TAB_BAR_HEIGHT - 3.
                }))
                .px(px(12.))
                .rounded_tl(px(5.))
                .rounded_tr(px(5.))
                .text_size(px(13.))
                .text_color(rgb(if selected {
                    palette.text
                } else {
                    palette.secondary_text
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.active_tab = index;
                    this.open_select = None;
                    this.select_scroll = None;
                    this.overlay = None;
                    cx.notify();
                }));
            if selected {
                tab = tab
                    .bg(rgb(palette.window_bg))
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_color(rgb(palette.separator));
            } else {
                tab = tab
                    .bg(rgb(palette.sidebar_bg))
                    .hover(move |style| style.bg(rgb(palette.button_hover)));
            }
            bar = bar.child(
                tab.child(
                    div()
                        .font_family(crate::theme::MATERIAL_ICONS)
                        .text_size(px(16.))
                        .text_color(rgb(if selected {
                            palette.accent
                        } else {
                            palette.secondary_text
                        }))
                        .child(*glyph),
                )
                .child(i18n::t(label)),
            );
        }
        bar.into_any_element()
    }

    fn render_window_page(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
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
            color_button = color_button
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                    let selected = settings::parse_hex_color(&this.draft.bg_color)
                        .unwrap_or(crate::theme::VIEWER_BG);
                    this.overlay = Some(Overlay::Color(ColorEditor { selected }));
                    cx.notify();
                }));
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
            185.,
        );
        let resize_labels_enabled = self.draft.window_resize_mode != 0;
        let min_percent = self.draft.min_window_resized_percentage;
        let max_percent = self.draft.max_window_resized_percentage;
        let min_spin = widgets::spin_box(
            cx,
            "min-resize",
            min_percent.to_string().into(),
            "% of screen size",
            152.,
            resize_labels_enabled,
            palette,
            |this, _window, cx| {
                this.draft.min_window_resized_percentage =
                    (this.draft.min_window_resized_percentage - 5).max(0);
                cx.notify();
            },
            |this, _window, cx| {
                this.draft.min_window_resized_percentage =
                    (this.draft.min_window_resized_percentage + 5).min(100);
                cx.notify();
            },
        );
        let max_spin = widgets::spin_box(
            cx,
            "max-resize",
            max_percent.to_string().into(),
            "% of screen size",
            152.,
            resize_labels_enabled,
            palette,
            |this, _window, cx| {
                this.draft.max_window_resized_percentage =
                    (this.draft.max_window_resized_percentage - 5).max(0);
                cx.notify();
            },
            |this, _window, cx| {
                this.draft.max_window_resized_percentage =
                    (this.draft.max_window_resized_percentage + 5).min(100);
                cx.notify();
            },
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
            min_spin,
            palette,
            resize_labels_enabled,
        ));
        page = page.child(widgets::form_row_disabled(
            "Maximum size:",
            max_spin,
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

    fn render_image_page(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        let filtering = self.draft.filtering_enabled;
        let scaling = self.draft.scaling_enabled;
        let scaling_two = self.draft.scaling_two_enabled;

        let mut scaling_checks = div().flex().flex_col().gap(px(1.));
        scaling_checks = scaling_checks
            .child(widgets::checkbox(
                cx,
                "options-filtering",
                "Bilinear filtering",
                filtering,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.filtering_enabled = !this.draft.filtering_enabled;
                    cx.notify();
                },
            ))
            .child(widgets::checkbox(
                cx,
                "options-scaling",
                "Image scaling",
                scaling,
                true,
                palette,
                |this, _window, cx| {
                    this.draft.scaling_enabled = !this.draft.scaling_enabled;
                    cx.notify();
                },
            ))
            .child(widgets::checkbox(
                cx,
                "options-scaling-two",
                "Scaling above window size",
                scaling_two,
                scaling,
                palette,
                |this, _window, cx| {
                    this.draft.scaling_two_enabled = !this.draft.scaling_two_enabled;
                    cx.notify();
                },
            ));
        let scaling_row = div()
            .flex()
            .items_start()
            .w_full()
            .py(px(2.))
            .child(widgets::form_label("Scaling:", palette, true))
            .child(div().flex_1().child(scaling_checks));

        let scale_factor = self.draft.scale_factor;
        let scale_spin = widgets::spin_box(
            cx,
            "options-scale-factor",
            scale_factor.to_string().into(),
            "%",
            72.,
            true,
            palette,
            |this, _window, cx| {
                this.draft.scale_factor = (this.draft.scale_factor - 5).max(1);
                cx.notify();
            },
            |this, _window, cx| {
                this.draft.scale_factor = (this.draft.scale_factor + 5).min(200);
                cx.notify();
            },
        );

        let scroll_zoom = self.draft.scroll_zoom as usize;
        let scroll_combo = self.combo(
            cx,
            palette,
            "scroll-zoom",
            SelectId::ScrollZoom,
            Self::select_labels(SCROLL_ZOOM_MODES),
            scroll_zoom,
            185.,
        );

        let crop_mode = self.draft.crop_mode as usize;
        let crop_combo = self.combo(
            cx,
            palette,
            "crop-mode",
            SelectId::CropMode,
            Self::select_labels(CROP_MODES),
            crop_mode,
            200.,
        );

        let color_space = self.draft.color_space_conversion as usize;
        let color_combo = self.combo(
            cx,
            palette,
            "color-space",
            SelectId::ColorSpace,
            Self::select_labels(COLOR_SPACE_MODES),
            color_space,
            200.,
        );

        let mut page = div().flex().flex_col().gap(px(4.));
        page = page.child(scaling_row);
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("Zoom amount:", scale_spin, palette));
        page = page.child(widgets::form_row(
            "Scrolling behavior:",
            scroll_combo,
            palette,
        ));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-cursor-zoom",
            "Zoom towards cursor",
            self.draft.cursor_zoom,
            true,
            palette,
            |this, _window, cx| {
                this.draft.cursor_zoom = !this.draft.cursor_zoom;
                cx.notify();
            },
        )));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-fractional-zoom",
            "Fractional zooming",
            self.draft.fractional_zoom,
            self.draft.scroll_zoom != 2,
            palette,
            |this, _window, cx| {
                this.draft.fractional_zoom = !this.draft.fractional_zoom;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row("On window resize:", crop_combo, palette));
        page = page.child(widgets::form_row_control(widgets::checkbox(
            cx,
            "options-past-actual-size",
            "Image resizes past actual size",
            self.draft.past_actual_size_enabled,
            true,
            palette,
            |this, _window, cx| {
                this.draft.past_actual_size_enabled = !this.draft.past_actual_size_enabled;
                cx.notify();
            },
        )));
        page = page.child(widgets::v_space(6.));
        page = page.child(widgets::form_row(
            "Color space conversion:",
            color_combo,
            palette,
        ));
        page.into_any_element()
    }

    fn render_misc_page(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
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

        let slideshow_timer = self.draft.slideshow_timer;
        let timer_spin = widgets::spin_box(
            cx,
            "options-slideshow-timer",
            format!("{slideshow_timer:.1}").into(),
            "sec",
            82.,
            true,
            palette,
            |this, _window, cx| {
                this.draft.slideshow_timer = (this.draft.slideshow_timer - 0.1).max(0.1);
                cx.notify();
            },
            |this, _window, cx| {
                this.draft.slideshow_timer = (this.draft.slideshow_timer + 0.1).min(999.9);
                cx.notify();
            },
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
            "options-update-notifications",
            "Update notifications on startup",
            self.draft.update_notifications,
            true,
            palette,
            |this, _window, cx| {
                this.draft.update_notifications = !this.draft.update_notifications;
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

    fn render_shortcuts_page(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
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
                .map(|values| shortcuts::readable_shortcuts(values))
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

    fn render_content(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        match self.active_tab {
            3 => self.render_shortcuts_page(cx, palette),
            tab => {
                // QFormLayout with `FieldsStayAtSizeHint` keeps the label and
                // field columns at their preferred width and centres the whole
                // form in the page, so each page gets its own block width.
                let (page, block_width) = match tab {
                    0 => (
                        self.render_window_page(cx, palette),
                        widgets::FORM_LABEL_WIDTH + 185.,
                    ),
                    1 => (
                        self.render_image_page(cx, palette),
                        widgets::FORM_LABEL_WIDTH + 200.,
                    ),
                    _ => (
                        self.render_misc_page(cx, palette),
                        widgets::FORM_LABEL_WIDTH + 262.,
                    ),
                };
                div()
                    .id(("options-page-scroll", tab as u64))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .w_full()
                            .p(px(14.))
                            .child(div().w(px(block_width)).child(page)),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_bottom_bar(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        let dirty = self.is_dirty(cx);
        let can_default = self.can_restore_defaults();

        div()
            .flex()
            .items_center()
            .h(px(46.))
            .w_full()
            .px(px(14.))
            .gap(px(8.))
            .border_t_1()
            .border_color(rgb(palette.separator))
            .bg(rgb(palette.window_bg))
            .child(widgets::button(
                cx,
                "options-restore",
                "Restore Defaults",
                false,
                can_default,
                palette,
                |this, _window, cx| this.restore_defaults(cx),
            ))
            .child(div().flex_1())
            .child(widgets::button(
                cx,
                "options-apply",
                "Apply",
                false,
                dirty,
                palette,
                |this, _window, cx| {
                    this.apply(cx);
                    cx.notify();
                },
            ))
            .child(widgets::button(
                cx,
                "options-cancel",
                "Cancel",
                false,
                true,
                palette,
                |this, window, cx| this.close(window, cx),
            ))
            .child(widgets::button(
                cx,
                "options-ok",
                "OK",
                true,
                true,
                palette,
                |this, window, cx| {
                    this.apply(cx);
                    this.close(window, cx);
                },
            ))
            .into_any_element()
    }

    fn render_overlay(&mut self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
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

#[allow(clippy::too_many_arguments)]
fn ui_widgets_select(
    cx: &mut Context<OptionsDialog>,
    id: &'static str,
    labels: Arc<[&'static str]>,
    current: usize,
    width: f32,
    palette: Palette,
    is_open: bool,
    select_id: SelectId,
) -> AnyElement {
    let value = labels.get(current).copied().unwrap_or("").to_string();
    widgets::select_box(
        cx,
        format!("options-select-{id}"),
        value.into(),
        width,
        true,
        palette,
        move |this, _window, cx| {
            if is_open {
                this.open_select = None;
                this.select_scroll = None;
            } else {
                this.open_select = Some(select_id);
                // Long lists open scrolled to the active row, so the current
                // choice is visible instead of the first entry.
                let scroll = ScrollHandle::new();
                scroll.scroll_to_item(current);
                this.select_scroll = Some(scroll);
            }
            cx.notify();
        },
    )
}

fn is_double_click(event: &ClickEvent) -> bool {
    match event {
        ClickEvent::Mouse(event) => event.down.click_count == 2,
        _ => false,
    }
}

/// Height of the Settings tab strip, in points. Selected tabs span the full
/// height so they merge with the page frame below.
const TAB_BAR_HEIGHT: f32 = 32.;

/// Width of the "Action" column in the shortcuts table, mirroring qView's
/// `horizontalHeaderDefaultSectionSize`.
const SHORTCUT_NAME_WIDTH: f32 = 150.;

/// Height cap for an open combo-box popup, in points.
///
/// The popup is anchored below its control, so it has to leave room for the
/// rest of the dialog. Lists taller than the cap scroll instead of growing
/// past the window edge, where the remaining rows would be unreachable.
fn combo_popup_max_height(viewport_height: f32) -> f32 {
    (viewport_height - 150.).clamp(160., 420.)
}

impl gpui_kit::Render for OptionsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
            window.on_window_should_close(cx, |window, cx| {
                crate::ui::window::hide_window(window);
                crate::windows::rebind_keys(cx);
                false
            });
        }
        let palette = Palette::for_window(window);
        self.viewport_height = window.viewport_size().height.as_f32();
        let tabs = self.render_tabs(cx, palette);
        let content = self.render_content(cx, palette);
        let bottom = self.render_bottom_bar(cx, palette);
        let has_overlay = self.overlay.is_some();
        let overlay = if has_overlay {
            Some(self.render_overlay(cx, palette))
        } else {
            None
        };

        div()
            .id("options-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.window_bg))
            .text_color(rgb(palette.text))
            .track_focus(&self.focus_handle)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .mx(px(12.))
                    .mt(px(10.))
                    .mb(px(12.))
                    .child(tabs)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.))
                            .w_full()
                            .overflow_hidden()
                            .border_l_1()
                            .border_r_1()
                            .border_b_1()
                            .border_color(rgb(palette.separator))
                            .bg(rgb(palette.window_bg))
                            .child(content),
                    ),
            )
            .child(bottom)
            .children(overlay)
    }
}

impl OptionsDialog {
    /// Used by the local UI snapshot harness.
    #[doc(hidden)]
    pub fn preview_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.active_tab = tab;
        cx.notify();
    }

    /// Used by the local UI snapshot harness.
    #[doc(hidden)]
    pub fn preview_shortcut_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab = 3;
        self.open_shortcut_editor(0, window, cx);
    }

    /// Used by the local UI snapshot harness.
    #[doc(hidden)]
    pub fn preview_color_editor(&mut self, cx: &mut Context<Self>) {
        self.active_tab = 0;
        self.overlay = Some(Overlay::Color(ColorEditor { selected: 0x212121 }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::menu::DROPDOWN_ROW_HEIGHT;

    /// The language list is by far the longest combo in the dialog; if the cap
    /// ever stops short of it, the popup must scroll rather than clip.
    #[test]
    fn long_combo_lists_are_taller_than_the_popup_cap() {
        let language_list = LANGUAGES.len() as f32 * DROPDOWN_ROW_HEIGHT + 6.;
        // 530 pt is the Settings window height.
        let cap = combo_popup_max_height(530.);
        assert!(
            language_list > cap,
            "the language list ({language_list}) should scroll inside a {cap} pt popup"
        );
        assert!(
            cap < 530. - 100.,
            "the popup ({cap}) must leave room for the control above it"
        );
    }

    #[test]
    fn popup_cap_stays_within_sane_bounds() {
        assert!(combo_popup_max_height(100.) >= 160.);
        assert!(combo_popup_max_height(5000.) <= 420.);
        assert!(combo_popup_max_height(530.) > 300.);
    }
}
