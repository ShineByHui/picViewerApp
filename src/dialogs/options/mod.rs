//! qView's Settings dialog, reproduced category by category.

use std::{collections::BTreeMap, sync::Arc};

use gpui_kit::{
    AnyElement, ClickEvent, Context, FocusHandle, KeyDownEvent, ScrollHandle, SharedString, Window,
    div, prelude::*, px, rgb,
};

use crate::{
    app_state::{self, AppState},
    i18n,
    settings::{LANGUAGES, Settings},
    shortcuts,
    theme::{Palette, icons},
    ui::numeric::NumericEdit,
};

mod controls;
mod image_page;
mod misc_page;
mod numeric;
mod overlay;
mod shortcuts_page;
mod window_page;

use numeric::NumericTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectId {
    WindowResize,
    MinWindowSize,
    MaxWindowSize,
    ScrollZoom,
    CropMode,
    ColorSpace,
    Language,
    Sort,
    Preloading,
    SlideshowDirection,
    AfterDelete,
    TitlebarTransparency,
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
    /// Row highlighted while the combo popup is open (moved with Up/Down).
    select_highlight: Option<usize>,
    /// Set when Enter applies the open popup; the key-up click GPUI
    /// synthesizes on the focused select must not reopen it.
    skip_select_click: bool,
    overlay: Option<Overlay>,
    selected_shortcut: Option<usize>,
    /// Language the window title was last rendered for, so a hot switch can
    /// retitle this window without re-setting the title every frame.
    applied_language: String,
    bindings_suspended: bool,
    viewport_height: f32,
    /// Scroll containers of the four pages, so Tab can bring a focused control
    /// that sits below the fold back into view. One handle per page keeps each
    /// page's scroll position when the tab changes.
    page_scroll: Vec<ScrollHandle>,
    first_frame: bool,
    /// Inline editors for the numeric spin boxes.
    timer_edit: NumericEdit,
    timer_default_edit: NumericEdit,
    zoom_edit: NumericEdit,
}

impl OptionsDialog {
    pub fn new(cx: &mut Context<Self>) -> Self {
        controls::reset_nav_modality();
        let state = app_state::state(cx);
        Self {
            focus_handle: cx.focus_handle(),
            // The capture field is the overlay's entry focus stop, so Tab can
            // move from it to the overlay's own buttons.
            capture_focus: cx.focus_handle().tab_stop(true),
            active_tab: 1,
            draft: state.settings().clone(),
            draft_shortcuts: state.prefs.shortcuts.clone(),
            open_select: None,
            select_scroll: None,
            select_highlight: None,
            skip_select_click: false,
            overlay: None,
            selected_shortcut: None,
            applied_language: crate::i18n::language(),
            bindings_suspended: false,
            viewport_height: 530.,
            page_scroll: (0..4).map(|_| ScrollHandle::new()).collect(),
            first_frame: true,
            timer_edit: NumericEdit::new(cx),
            timer_default_edit: NumericEdit::new(cx),
            zoom_edit: NumericEdit::new(cx),
        }
    }
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let state = app_state::state(cx);
        self.draft = state.settings().clone();
        self.draft_shortcuts = state.prefs.shortcuts.clone();
        self.open_select = None;
        self.select_scroll = None;
        self.select_highlight = None;
        self.skip_select_click = false;
        self.overlay = None;
        self.selected_shortcut = None;
        self.timer_edit.reset();
        self.timer_default_edit.reset();
        self.zoom_edit.reset();
        controls::reset_nav_modality();
        self.restore_bindings(cx);
        cx.notify();
    }
    fn is_dirty(&self, cx: &Context<Self>) -> bool {
        let state = app_state::state(cx);
        self.draft != state.prefs.options || self.draft_shortcuts != state.prefs.shortcuts
    }
    fn can_restore_defaults(&self) -> bool {
        self.draft != self.restored_defaults() || self.draft_shortcuts != shortcuts::default_map()
    }

    /// The state Restore Defaults produces: factory defaults, except the
    /// slideshow timer resets to the user-configured default seconds (which
    /// itself survives the reset).
    fn restored_defaults(&self) -> Settings {
        Settings {
            slideshow_timer_default: self.draft.slideshow_timer_default,
            slideshow_timer: self.draft.slideshow_timer_default,
            ..Settings::default()
        }
    }
    fn apply(&mut self, cx: &mut Context<Self>) {
        self.numeric_commit(NumericTarget::Timer);
        self.numeric_commit(NumericTarget::TimerDefault);
        self.numeric_commit(NumericTarget::Zoom);
        let previous = cx.global::<AppState>().settings().clone();
        let language_changed = previous.language != self.draft.language;
        let force_dark_changed = previous.force_dark_mode != self.draft.force_dark_mode;
        {
            let state = cx.global_mut::<AppState>();
            state.prefs.options = self.draft.clone();
            state.prefs.shortcuts = self.draft_shortcuts.clone();
            state.save();
        }
        crate::theme::set_force_dark_mode(self.draft.force_dark_mode);
        if !self.draft.save_recents || !self.draft.system_recents {
            crate::platform::current().clear_recent_documents();
        }
        if language_changed {
            // Every label is looked up during render, so swapping the table
            // before menus are rebuilt is enough to change language live.
            crate::i18n::init(&self.draft.language);
        }
        crate::windows::rebind_keys(cx);
        crate::windows::refresh_menus(cx);
        self.bindings_suspended = false;
        let windows = cx.global::<AppState>().windows.main_windows.clone();
        for view in windows {
            view.update(cx, |main, cx| {
                main.apply_settings_changes(cx);
                cx.notify();
            });
        }
        if language_changed || force_dark_changed {
            cx.refresh_windows();
        }
        self.open_select = None;
        self.select_scroll = None;
        self.select_highlight = None;
        self.skip_select_click = false;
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
        self.draft = self.restored_defaults();
        self.draft_shortcuts = shortcuts::default_map();
        self.open_select = None;
        self.select_scroll = None;
        self.select_highlight = None;
        self.skip_select_click = false;
        self.timer_edit.cancel();
        self.timer_default_edit.cancel();
        self.zoom_edit.cancel();
        cx.notify();
    }
    fn apply_select(&mut self, id: SelectId, index: usize, cx: &mut Context<Self>) {
        match id {
            SelectId::WindowResize => self.draft.window_resize_mode = index as i32,
            SelectId::MinWindowSize => {
                if let Some(value) = percent_values(
                    self.draft.min_window_resized_percentage,
                    0,
                    self.draft.max_window_resized_percentage,
                )
                .get(index)
                {
                    self.draft.min_window_resized_percentage = *value;
                }
            }
            SelectId::MaxWindowSize => {
                if let Some(value) = percent_values(
                    self.draft.max_window_resized_percentage,
                    self.draft.min_window_resized_percentage,
                    100,
                )
                .get(index)
                {
                    self.draft.max_window_resized_percentage = *value;
                }
            }
            SelectId::ScrollZoom => self.draft.scroll_zoom = index as i32,
            SelectId::CropMode => self.draft.crop_mode = index as i32,
            SelectId::ColorSpace => self.draft.color_space_conversion = index as i32,
            SelectId::Language => {
                // The new language is applied when the user presses Apply/OK;
                // `OptionsDialog::apply` swaps the i18n table without a restart.
                self.draft.language = LANGUAGES
                    .get(index)
                    .map(|(code, _)| code.to_string())
                    .unwrap_or_else(|| "system".to_string());
            }
            SelectId::Sort => self.draft.sort_mode = index as i32,
            SelectId::Preloading => self.draft.preloading_mode = index as i32,
            SelectId::SlideshowDirection => self.draft.slideshow_reversed = index == 1,
            SelectId::AfterDelete => self.draft.after_delete = index as i32,
            SelectId::TitlebarTransparency => {
                if let Some(value) =
                    percent_values(self.draft.titlebar_transparency, 0, 100).get(index)
                {
                    self.draft.titlebar_transparency = *value;
                }
            }
        }
        self.open_select = None;
        self.select_scroll = None;
        self.select_highlight = None;
        self.skip_select_click = false;
        cx.notify();
    }
    fn select_labels(labels: &'static [&'static str]) -> Arc<[SharedString]> {
        Arc::from(
            labels
                .iter()
                .map(|label| SharedString::from(*label))
                .collect::<Vec<_>>(),
        )
    }
    fn language_labels() -> Arc<[SharedString]> {
        Arc::from(
            LANGUAGES
                .iter()
                .map(|(_, name)| SharedString::from(*name))
                .collect::<Vec<_>>(),
        )
    }
    /// Window-size percentages in 5% steps, limited to the other bound, plus
    /// the current value when it is off the grid (older settings could contain
    /// any 0–100 value).
    pub(super) fn percent_labels(
        current: i32,
        lower: i32,
        upper: i32,
    ) -> (Arc<[SharedString]>, usize) {
        let values = percent_values(current, lower, upper);
        let index = values
            .iter()
            .position(|value| *value == current.clamp(0, 100))
            .unwrap_or(0);
        let labels = values
            .iter()
            .map(|value| SharedString::from(format!("{value}%")))
            .collect::<Vec<_>>();
        (Arc::from(labels), index)
    }
    fn render_tabs(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let tabs = [
            ("Window", icons::WINDOW),
            ("Image", icons::IMAGE),
            ("Miscellaneous", icons::TUNE),
            ("Shortcuts", icons::KEYBOARD),
        ];
        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(12.))
            .bg(rgb(palette.sidebar_bg));
        for (index, (label, glyph)) in tabs.iter().enumerate() {
            let selected = self.active_tab == index;
            let focus = controls::keyed_focus(
                window,
                cx,
                gpui_kit::ElementId::from(("options-tab-focus", index as u64)),
            );
            let focused = controls::focus_visible(&focus, window);
            let focus_for_mouse = focus.clone();
            let mut tab = div()
                .id(("options-tab", index as u64))
                .role(gpui_kit::Role::Button)
                .aria_label(i18n::t(label))
                .aria_selected(selected)
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(28.))
                .px(px(12.))
                .rounded(px(7.))
                .border_2()
                .border_color(gpui_kit::rgba(if focused {
                    controls::opaque(palette.control_border_focus)
                } else if selected {
                    controls::opaque(palette.card_border)
                } else {
                    0
                }))
                .text_size(px(12.5))
                .text_color(rgb(if selected {
                    palette.text
                } else {
                    palette.secondary_text
                }))
                .cursor_pointer()
                .track_focus(&focus.tab_stop(true))
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(move |_this, _: &gpui_kit::MouseDownEvent, window, cx| {
                        controls::mark_pointer_nav();
                        window.focus(&focus_for_mouse, cx);
                    }),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.active_tab = index;
                    this.open_select = None;
                    this.select_scroll = None;
                    this.select_highlight = None;
                    this.skip_select_click = false;
                    this.overlay = None;
                    this.timer_edit.cancel();
                    this.timer_default_edit.cancel();
                    this.zoom_edit.cancel();
                    cx.notify();
                }));
            if selected {
                tab = tab
                    .bg(rgb(palette.card_bg))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD);
            } else {
                tab = tab
                    .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.text)));
            }
            bar = bar.child(
                tab.child(
                    div()
                        .font_family(crate::theme::MATERIAL_ICONS)
                        .text_size(px(15.))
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
        div()
            .flex()
            .justify_center()
            .w_full()
            .pt(px(12.))
            .pb(px(10.))
            .child(bar)
            .into_any_element()
    }
    fn render_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        if self.active_tab == 3 {
            return div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex()
                .justify_center()
                .px(px(20.))
                .pt(px(6.))
                .pb(px(18.))
                .child(
                    div()
                        .w(px(controls::CONTENT_WIDTH))
                        .max_w_full()
                        .h_full()
                        .min_h(px(0.))
                        .child(self.render_shortcuts_page(window, cx, palette)),
                )
                .into_any_element();
        }
        let tab = self.active_tab;
        let page = match tab {
            0 => self.render_window_page(window, cx, palette),
            1 => self.render_image_page(window, cx, palette),
            _ => self.render_misc_page(window, cx, palette),
        };
        let scroll = div()
            .id(("options-page-scroll", tab as u64))
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll[tab])
            .w_full()
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w_full()
                    .px(px(20.))
                    .pt(px(4.))
                    // Keep at least the fade height of bottom padding so the
                    // fade only ever covers padding once scrolled to the end
                    // (or when the page fits).
                    .pb(px(PAGE_FADE_HEIGHT + 2.))
                    .child(
                        div()
                            .w(px(controls::CONTENT_WIDTH))
                            .max_w_full()
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(page),
                    ),
            );
        // Soft bottom edge: a short window-background gradient over the last
        // rows tells the user the page continues instead of clipping a card
        // at a hard line. It carries no id/listeners, so wheel and pointer
        // events pass through to the scroll container below.
        let clear = gpui_kit::rgba(palette.window_bg << 8);
        let solid = gpui_kit::rgba((palette.window_bg << 8) | 0xFF);
        let fade = gpui_kit::linear_gradient(
            180.,
            gpui_kit::linear_color_stop(clear, 0.),
            gpui_kit::linear_color_stop(solid, 1.),
        );
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .child(scroll)
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .h(px(PAGE_FADE_HEIGHT))
                    .bg(fade),
            )
            .into_any_element()
    }
    fn render_bottom_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let dirty = self.is_dirty(cx);
        let can_default = self.can_restore_defaults();

        div()
            .flex()
            .items_center()
            .h(px(56.))
            .w_full()
            .px(px(20.))
            .gap(px(8.))
            .border_t_1()
            .border_color(rgb(palette.card_border))
            .bg(rgb(palette.window_bg))
            .child(controls::button(
                cx,
                window,
                "options-restore",
                "Restore Defaults",
                controls::ButtonKind::Ghost,
                can_default,
                palette,
                |this, _window, cx| this.restore_defaults(cx),
            ))
            .when(self.active_tab == 3, |bar| {
                // Picview-style "clear all shortcut bindings"; only shown on
                // the Shortcuts tab since it touches nothing else.
                bar.child(controls::button(
                    cx,
                    window,
                    "options-clear-shortcuts",
                    "Clear All",
                    controls::ButtonKind::Ghost,
                    self.can_clear_shortcuts(),
                    palette,
                    |this, _window, cx| this.clear_all_shortcuts(cx),
                ))
            })
            .child(div().flex_1())
            .child(controls::button(
                cx,
                window,
                "options-apply",
                "Apply",
                controls::ButtonKind::Secondary,
                dirty,
                palette,
                |this, _window, cx| {
                    this.apply(cx);
                    cx.notify();
                },
            ))
            .child(controls::button(
                cx,
                window,
                "options-cancel",
                "Cancel",
                controls::ButtonKind::Secondary,
                true,
                palette,
                |this, window, cx| this.close(window, cx),
            ))
            .child(controls::button(
                cx,
                window,
                "options-ok",
                "OK",
                controls::ButtonKind::Primary,
                true,
                palette,
                |this, window, cx| {
                    this.apply(cx);
                    this.close(window, cx);
                },
            ))
            .into_any_element()
    }
}

/// Percent choices for the window-size dropdowns. Values stay within the other
/// bound, in 5% steps; endpoints and the current value are always included so
/// an off-grid or legacy setting still has a matching row.
fn percent_values(current: i32, lower: i32, upper: i32) -> Vec<i32> {
    let lower = lower.clamp(0, 100);
    let upper = upper.clamp(0, 100);
    let (low, high) = if lower <= upper {
        (lower, upper)
    } else {
        (upper, lower)
    };
    let mut values: Vec<i32> = (0..=100)
        .step_by(5)
        .filter(|value| *value >= low && *value <= high)
        .collect();
    for value in [low, high, current.clamp(0, 100)] {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    values.sort_unstable();
    values
}

/// Height of the bottom scroll fade on the settings pages, in points.
const PAGE_FADE_HEIGHT: f32 = 16.;

/// Width of the "Shortcut" (key value) column in the shortcuts table; the
/// action column takes the remaining space, like Picview's grouped table.
const SHORTCUT_VALUE_WIDTH: f32 = 150.;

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
        // Retitle after a live language switch (the title is set once when the
        // window is created, unlike the labels which are translated per frame).
        crate::ui::window::sync_dialog_title(window, &mut self.applied_language, "Settings");
        let palette = Palette::for_window(window);
        // Dropdowns are capped against the content area, not the whole window.
        self.viewport_height =
            window.viewport_size().height.as_f32() - crate::ui::title_bar::inset(window);
        let tabs = self.render_tabs(window, cx, palette);
        // Only the page scrolls; the pills, the bottom bar and overlays must
        // not be pulled into view by Tab.
        controls::begin_tab_spans();
        let content = self.render_content(window, cx, palette);
        controls::end_tab_spans();
        let bottom = self.render_bottom_bar(window, cx, palette);
        let has_overlay = self.overlay.is_some();
        let overlay = if has_overlay {
            Some(self.render_overlay(window, cx, palette))
        } else {
            None
        };

        crate::ui::title_bar::wrap_with_close(
            window,
            div()
                .id("options-window")
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_mouse_down(
                    gpui_kit::MouseButton::Left,
                    cx.listener(|_this, _: &gpui_kit::MouseDownEvent, _window, _cx| {
                        // A press anywhere in the dialog hands navigation back
                        // to the pointer, including on empty space where no
                        // control listens.
                        controls::mark_pointer_nav();
                    }),
                )
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    // Any key means the keyboard is driving the dialog.
                    controls::mark_keyboard_nav();
                    // GPUI ships no Tab binding, and `rebind_keys` rebuilds the
                    // keymap from the user's shortcut table alone, so nothing
                    // moved focus on Tab: every control stayed on whichever
                    // stop the mouse had last clicked. Drive the traversal here.
                    // Recording a shortcut swallows every key, Tab included.
                    let modifiers = &event.keystroke.modifiers;
                    if event.keystroke.key != "tab"
                        || modifiers.control
                        || modifiers.alt
                        || modifiers.platform
                        || (this.overlay.is_some() && this.capture_focus.is_focused(window))
                    {
                        return;
                    }
                    this.move_focus(!modifiers.shift, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(tabs)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .overflow_hidden()
                        .child(content),
                )
                .child(bottom)
                .children(overlay)
                .into_any_element(),
            crate::i18n::t("Settings"),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
            |window, cx| {
                // Same cleanup as the native close path above.
                crate::ui::window::hide_window(window);
                crate::windows::rebind_keys(cx);
            },
        )
    }
}

impl OptionsDialog {
    /// Used by the local UI snapshot harness.
    #[doc(hidden)]
    pub fn preview_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.active_tab = tab;
        cx.notify();
    }

    /// Used by the UI test harness to exercise Apply without clicking it.
    #[doc(hidden)]
    pub fn apply_for_test(&mut self, cx: &mut Context<Self>) {
        self.apply(cx);
    }

    /// Test-only: whether a combo popup is currently open.
    #[doc(hidden)]
    pub fn select_popup_open_for_test(&self) -> bool {
        self.open_select.is_some()
    }

    /// Used by the UI test harness to toggle Force dark mode without clicking.
    #[doc(hidden)]
    pub fn preview_set_force_dark_mode(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.draft.force_dark_mode = dark;
        cx.notify();
    }

    /// Used by the UI test harness to pick a minimum window-size percentage.
    #[doc(hidden)]
    pub fn preview_choose_min_size(&mut self, percent: i32, cx: &mut Context<Self>) {
        let values = percent_values(
            self.draft.min_window_resized_percentage,
            0,
            self.draft.max_window_resized_percentage,
        );
        if let Some(index) = values.iter().position(|value| *value == percent) {
            self.apply_select(SelectId::MinWindowSize, index, cx);
        }
    }

    /// Used by the UI test harness to pick a maximum window-size percentage.
    #[doc(hidden)]
    pub fn preview_choose_max_size(&mut self, percent: i32, cx: &mut Context<Self>) {
        let values = percent_values(
            self.draft.max_window_resized_percentage,
            self.draft.min_window_resized_percentage,
            100,
        );
        if let Some(index) = values.iter().position(|value| *value == percent) {
            self.apply_select(SelectId::MaxWindowSize, index, cx);
        }
    }

    /// Used by the local UI snapshot harness to exercise modified markers.
    #[doc(hidden)]
    pub fn preview_mark_modified(&mut self, cx: &mut Context<Self>) {
        self.draft = Settings::default();
        self.draft_shortcuts = shortcuts::default_map();
        self.draft.titlebar_mode = 2;
        self.draft.titlebar_transparency = 40;
        self.draft.window_resize_mode = 2;
        self.draft.min_window_resized_percentage = 30;
        self.draft.quick_bar_enabled = false;
        self.draft.filtering_enabled = false;
        self.draft.scale_factor = 33;
        self.draft.scroll_zoom = 2;
        self.draft.sort_descending = true;
        self.draft.slideshow_timer = 2.5;
        self.draft.ask_delete = false;
        self.draft.skip_hidden = false;
        self.draft_shortcuts.insert("open".to_string(), Vec::new());
        cx.notify();
    }

    /// One Tab / Shift+Tab step: move focus and bring the new stop into view.
    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // An open popup belongs to the control losing focus, and a half-typed
        // spin box value has to land before focus leaves.
        self.open_select = None;
        self.select_scroll = None;
        self.select_highlight = None;
        for target in [
            NumericTarget::Timer,
            NumericTarget::TimerDefault,
            NumericTarget::Zoom,
        ] {
            self.numeric_commit(target);
        }
        controls::mark_keyboard_nav();
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        // The next stop may sit below the fold of the page.
        if let Some(focused) = window.focused(cx) {
            controls::reveal_focused(&self.page_scroll[self.active_tab], &focused);
        }
    }

    /// Used by the UI test harness to read whether the focused control would
    /// paint its focus ring right now.
    #[doc(hidden)]
    pub fn preview_focus_ring_visible(
        &self,
        window: &gpui_kit::Window,
        cx: &gpui_kit::App,
    ) -> bool {
        window
            .focused(cx)
            .is_some_and(|focused| controls::focus_visible(&focused, window))
    }

    /// Used by the UI test harness to read how far the page has scrolled.
    #[doc(hidden)]
    pub fn preview_page_scroll_offset(&self) -> f32 {
        self.page_scroll[self.active_tab].offset().y.as_f32()
    }

    /// Used by the UI test harness to read how far the page can scroll.
    #[doc(hidden)]
    pub fn preview_page_scroll_max(&self) -> f32 {
        self.page_scroll[self.active_tab].max_offset().y.as_f32()
    }

    /// Used by the local UI snapshot harness to open a combo popup.
    #[doc(hidden)]
    pub fn preview_open_select(&mut self, name: &str, cx: &mut Context<Self>) {
        self.open_select = match name {
            "window-resize" => Some(SelectId::WindowResize),
            "min-window-size" => Some(SelectId::MinWindowSize),
            "max-window-size" => Some(SelectId::MaxWindowSize),
            "scroll-zoom" => Some(SelectId::ScrollZoom),
            "crop-mode" => Some(SelectId::CropMode),
            "color-space" => Some(SelectId::ColorSpace),
            "language" => Some(SelectId::Language),
            "sort" => Some(SelectId::Sort),
            "preloading" => Some(SelectId::Preloading),
            "slideshow-direction" => Some(SelectId::SlideshowDirection),
            "after-delete" => Some(SelectId::AfterDelete),
            "titlebar-transparency" => Some(SelectId::TitlebarTransparency),
            _ => None,
        };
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
        // 640 pt is the Settings window height.
        let cap = combo_popup_max_height(640.);
        assert!(
            language_list > cap,
            "the language list ({language_list}) should scroll inside a {cap} pt popup"
        );
        assert!(
            cap < 640. - 100.,
            "the popup ({cap}) must leave room for the control above it"
        );
    }

    #[test]
    fn popup_cap_stays_within_sane_bounds() {
        assert!(combo_popup_max_height(100.) >= 160.);
        assert!(combo_popup_max_height(5000.) <= 420.);
        assert!(combo_popup_max_height(530.) > 300.);
    }

    #[test]
    fn window_percentages_keep_off_grid_values() {
        let values = percent_values(33, 0, 100);
        assert_eq!(values.iter().filter(|value| **value == 33).count(), 1);
        assert!(values.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(values.first(), Some(&0));
        assert_eq!(values.last(), Some(&100));
        assert_eq!(
            percent_values(20, 0, 100),
            (0..=100).step_by(5).collect::<Vec<_>>()
        );
    }

    #[test]
    fn window_percentages_respect_the_other_bound() {
        assert_eq!(
            percent_values(50, 30, 70),
            (30..=70).step_by(5).collect::<Vec<_>>()
        );
        // A legacy min above max still has a row to display.
        let legacy = percent_values(20, 30, 70);
        assert!(legacy.contains(&20));
        assert!(legacy.contains(&30));
        assert!(legacy.contains(&70));
    }
}
