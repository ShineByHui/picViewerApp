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

mod controls;
mod image_page;
mod misc_page;
mod overlay;
mod shortcuts_page;
mod window_page;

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
    /// Language the window title was last rendered for, so a hot switch can
    /// retitle this window without re-setting the title every frame.
    applied_language: String,
    bindings_suspended: bool,
    viewport_height: f32,
    first_frame: bool,
    /// Inline editor for the slideshow timer spin box: `None` in `timer_caret`
    /// means the field is not being edited and renders the draft value.
    timer_focus: FocusHandle,
    timer_text: String,
    timer_caret: Option<usize>,
    timer_select_all: bool,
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
            applied_language: crate::i18n::language(),
            bindings_suspended: false,
            viewport_height: 530.,
            first_frame: true,
            timer_focus: cx.focus_handle(),
            timer_text: String::new(),
            timer_caret: None,
            timer_select_all: false,
        }
    }
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let state = app_state::state(cx);
        self.draft = state.settings().clone();
        self.draft_shortcuts = state.prefs.shortcuts.clone();
        self.open_select = None;
        self.select_scroll = None;
        self.overlay = None;
        self.selected_shortcut = None;
        self.timer_caret = None;
        self.timer_select_all = false;
        self.timer_text.clear();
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
        self.commit_timer_value();
        self.timer_text = format!("{:.1}", self.draft.slideshow_timer);
        self.timer_caret = None;
        self.timer_select_all = false;
        let language_changed = cx.global::<AppState>().settings().language != self.draft.language;
        {
            let state = cx.global_mut::<AppState>();
            state.prefs.options = self.draft.clone();
            state.prefs.shortcuts = self.draft_shortcuts.clone();
            state.save();
        }
        if language_changed {
            // Every label is looked up during render, so swapping the table
            // before menus are rebuilt is enough to change language live.
            crate::i18n::init(&self.draft.language);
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
        if language_changed {
            cx.refresh_windows();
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
        self.timer_caret = None;
        self.timer_select_all = false;
        cx.notify();
    }
    fn apply_select(&mut self, id: SelectId, index: usize, cx: &mut Context<Self>) {
        match id {
            SelectId::WindowResize => self.draft.window_resize_mode = index as i32,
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
                    this.timer_caret = None;
                    this.timer_select_all = false;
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
        // Retitle after a live language switch (the title is set once when the
        // window is created, unlike the labels which are translated per frame).
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("Settings"));
        }
        let palette = Palette::for_window(window);
        self.viewport_height = window.viewport_size().height.as_f32();
        let tabs = self.render_tabs(cx, palette);
        let content = self.render_content(cx, palette);
        let bottom = self.render_bottom_bar(cx, palette);
        let has_overlay = self.overlay.is_some();
        let overlay = if has_overlay {
            Some(self.render_overlay(window, cx, palette))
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
