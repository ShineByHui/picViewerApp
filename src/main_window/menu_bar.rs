//! The in-window menu bar, mirroring qView's `QMenuBar`.
//!
//! qView owns a real menu bar inside the window and shows it only when the
//! `menubarenabled` setting is on — except on macOS, where the menu belongs to
//! the system bar and is always visible. GPUI only renders application menus
//! natively on macOS, so the Windows and Linux builds draw the same tree here
//! and honour the same setting.

use super::{
    InteractiveElement, IntoElement, MainWindow, ParentElement, StatefulInteractiveElement, Styled,
};
use crate::app_state;
use crate::app_state::CommandState;
use crate::theme::Palette;
use crate::ui::menu::MenuEntry;
use gpui_kit::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, Pixels, Point, div, px, rgb,
};
use std::rc::Rc;

/// Height of the menu bar strip, including its bottom border.
pub const MENU_BAR_HEIGHT: f32 = 26.;

/// Horizontal padding of a top-level label.
const LABEL_PADDING: f32 = 10.;

/// Top-level menu labels, in qView's order.
///
/// Drawing the bar only needs the labels. Building all six menus (shortcut
/// hints, Open Recent icons, Open With enumeration) just to read their names
/// was pure per-frame work, so the labels live here and the entries are built
/// on demand by `menu_entries_at`.
pub(super) const MENU_LABELS: [&str; 6] = ["File", "Edit", "View", "Go", "Tools", "Help"];

/// Which menu the bar currently has open. `open_submenu` is the index of the
/// nested submenu (Open Recent, Open With, ...) shown inside it.
#[derive(Clone)]
pub(super) struct MenuBarState {
    pub(super) index: usize,
    pub(super) open_submenu: Option<usize>,
    /// Keyboard-highlighted row of the active panel (the open submenu when
    /// there is one, the dropdown root otherwise).
    pub(super) highlight: Option<usize>,
    /// Built when this menu opened and reused while it stays open; rebuilding
    /// every frame formatted shortcut hints and enumerated Open With apps.
    pub(super) entries: Rc<Vec<MenuEntry>>,
    pub(super) built_for: CommandState,
    pub(super) language: String,
}

impl MenuBarState {
    fn stale(&self, commands: &CommandState, language: &str) -> bool {
        &self.built_for != commands || self.language != language
    }
}

/// Whether `menu_bar_enabled` asks for the in-window menu bar.
///
/// macOS always gets the real application menu from AppKit, so the in-window
/// bar is never drawn there (qView hides the matching checkbox for the same
/// reason).
pub(super) fn visible(menu_bar_enabled: bool) -> bool {
    !cfg!(target_os = "macos") && menu_bar_enabled
}

/// Vertical space the menu bar takes away from the image area.
pub(super) fn inset(menu_bar_enabled: bool) -> f32 {
    if visible(menu_bar_enabled) {
        MENU_BAR_HEIGHT
    } else {
        0.
    }
}

impl MainWindow {
    /// Entries for one top-level menu, without building the other five.
    ///
    /// Building all six menus would format ~40 shortcut hints and enumerate
    /// Open With five times for nothing. Out-of-range indices yield an empty
    /// menu.
    pub(super) fn menu_entries_at(&self, index: usize, cx: &Context<Self>) -> Vec<MenuEntry> {
        match index {
            0 => self.file_menu_entries(cx),
            1 => self.edit_menu_entries(cx),
            2 => self.view_menu_entries(cx),
            3 => self.go_menu_entries(cx),
            4 => self.tools_menu_entries(cx),
            5 => self.help_menu_entries(),
            _ => Vec::new(),
        }
    }

    /// Build and translate one menu's entries for a fresh dropdown.
    fn built_menu_entries(&self, index: usize, cx: &Context<Self>) -> Rc<Vec<MenuEntry>> {
        let mut entries = self.menu_entries_at(index, cx);
        crate::ui::menu::translate_entries(&mut entries);
        Rc::new(entries)
    }

    /// Open the menu at `index`, building its entries once.
    pub(super) fn open_menu_bar_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        let entries = self.built_menu_entries(index, cx);
        let language = app_state::state(cx).settings().language.clone();
        self.chrome.menu_bar = Some(MenuBarState {
            index,
            open_submenu: None,
            highlight: None,
            entries,
            built_for: self.commands.clone(),
            language,
        });
        // Only one popup is ever on screen.
        self.context_menu = None;
        cx.notify();
    }

    /// Rebuild the open dropdown's entries when the command state or the
    /// language changed. Hovering and slideshow ticks otherwise reuse them.
    pub(super) fn refresh_menu_bar_entries(&mut self, cx: &mut Context<Self>) {
        let language = app_state::state(cx).settings().language.clone();
        let Some(index) = self.chrome.menu_bar.as_ref().map(|state| state.index) else {
            return;
        };
        let stale = self
            .chrome
            .menu_bar
            .as_ref()
            .is_some_and(|state| state.stale(&self.commands, &language));
        if !stale {
            return;
        }
        let entries = self.built_menu_entries(index, cx);
        if let Some(state) = &mut self.chrome.menu_bar {
            state.entries = entries;
            state.built_for = self.commands.clone();
            state.language = language;
        }
    }

    /// Open the menu at `index`, or close it when it is already open.
    pub fn toggle_menu_bar_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if self
            .chrome
            .menu_bar
            .as_ref()
            .is_some_and(|state| state.index == index)
        {
            self.chrome.menu_bar = None;
            self.context_menu = None;
            cx.notify();
            return;
        }
        self.open_menu_bar_menu(index, cx);
    }

    /// Native bars follow the pointer between top-level menus while one is
    /// open; hovering a closed bar does nothing.
    pub(super) fn hover_menu_bar_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(state) = &self.chrome.menu_bar else {
            return;
        };
        if state.index == index {
            return;
        }
        self.open_menu_bar_menu(index, cx);
    }

    pub(super) fn close_menu_bar_menu(&mut self, cx: &mut Context<Self>) {
        if self.chrome.menu_bar.take().is_some() {
            cx.notify();
        }
    }

    /// Where the dropdown for `index` should appear: left edge of its label,
    /// directly under the bar. `top_inset` is the client-side title bar above
    /// the bar, if one is drawn.
    pub(super) fn menu_bar_anchor(&self, index: usize, top_inset: f32) -> Point<Pixels> {
        let x = self
            .chrome
            .menu_bar_bounds
            .borrow()
            .get(index)
            .map(|bounds| bounds.origin.x)
            .unwrap_or(px(0.));
        gpui_kit::point(x, px(top_inset + MENU_BAR_HEIGHT))
    }

    /// Index of the open menu bar menu, for tests and automation.
    pub fn open_menu_bar_index(&self) -> Option<usize> {
        self.chrome.menu_bar.as_ref().map(|state| state.index)
    }

    /// Laid-out bounds of the top-level labels, for tests and automation.
    pub fn menu_bar_item_bounds(&self) -> Vec<Bounds<Pixels>> {
        self.chrome.menu_bar_bounds.borrow().clone()
    }

    pub(super) fn render_menu_bar(&self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        let open = self.chrome.menu_bar.as_ref().map(|state| state.index);
        let bounds_sink = self.chrome.menu_bar_bounds.clone();

        let mut items: Vec<AnyElement> = Vec::with_capacity(MENU_LABELS.len());
        for (index, label) in MENU_LABELS.iter().enumerate() {
            let is_open = open == Some(index);
            let mut item = div()
                .id(("menu-bar-item", index as u64))
                .flex()
                .items_center()
                .h_full()
                .px(px(LABEL_PADDING))
                .text_size(px(13.))
                .text_color(rgb(palette.text))
                .bg(rgb(palette.menu_bg))
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.text)))
                .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                    if *hovered {
                        this.hover_menu_bar_menu(index, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _window, cx| {
                        // Do not let the click reach the viewer, which would
                        // start a pan drag or a full-screen toggle.
                        cx.stop_propagation();
                        this.toggle_menu_bar_menu(index, cx);
                    }),
                )
                .child(crate::i18n::t(label));
            if is_open {
                item = item
                    .bg(rgb(palette.accent))
                    .text_color(rgb(palette.on_accent));
            }
            items.push(item.into_any_element());
        }

        div()
            // The dropdown is anchored to the label that opened it, so keep the
            // laid-out bounds around for the next frame. This listener lives on
            // `Div` itself, before `.id()` turns it stateful.
            .on_children_prepainted(move |children_bounds, _window, _cx| {
                *bounds_sink.borrow_mut() = children_bounds;
            })
            .id("menu-bar")
            .flex()
            .flex_none()
            .items_center()
            .w_full()
            .h(px(MENU_BAR_HEIGHT))
            .bg(rgb(palette.menu_bg))
            .border_b(px(1.))
            .border_color(rgb(palette.menu_separator))
            .children(items)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn cached_state(commands: CommandState, language: &str) -> MenuBarState {
        MenuBarState {
            index: 0,
            open_submenu: None,
            highlight: None,
            entries: Rc::new(Vec::new()),
            built_for: commands,
            language: language.to_string(),
        }
    }

    #[test]
    fn cached_menu_entries_go_stale_only_on_command_or_language_changes() {
        let state = cached_state(CommandState::default(), "zh_Hans");
        assert!(!state.stale(&CommandState::default(), "zh_Hans"));
        assert!(state.stale(&CommandState::default(), "en"));

        let with_image = CommandState {
            has_image: true,
            ..Default::default()
        };
        assert!(state.stale(&with_image, "zh_Hans"));

        // Moving between files with the same extension keeps Open With valid.
        let jpg_a = CommandState {
            active_image_path: Some(PathBuf::from("/tmp/a.jpg")),
            ..Default::default()
        };
        let jpg_b = CommandState {
            active_image_path: Some(PathBuf::from("/tmp/b.jpg")),
            ..Default::default()
        };
        let state = cached_state(jpg_a, "zh_Hans");
        assert!(!state.stale(&jpg_b, "zh_Hans"));

        let png = CommandState {
            active_image_path: Some(PathBuf::from("/tmp/c.png")),
            ..Default::default()
        };
        assert!(state.stale(&png, "zh_Hans"));
    }
}
