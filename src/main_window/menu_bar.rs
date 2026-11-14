//! The in-window menu bar, mirroring qView's `QMenuBar`.
//!
//! qView owns a real menu bar inside the window and shows it only when the
//! `menubarenabled` setting is on — except on macOS, where the menu belongs to
//! the system bar and is always visible. GPUI only renders application menus
//! natively on macOS, so the Windows and Linux builds draw the same tree here
//! and honour the same setting.

use super::*;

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
#[derive(Clone, Copy)]
pub(super) struct MenuBarState {
    pub(super) index: usize,
    pub(super) open_submenu: Option<usize>,
    /// Keyboard-highlighted row of the active panel (the open submenu when
    /// there is one, the dropdown root otherwise).
    pub(super) highlight: Option<usize>,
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
    /// The open dropdown is rebuilt on every frame, so building all six menus
    /// would format ~40 shortcut hints and enumerate Open With five times for
    /// nothing. Out-of-range indices yield an empty menu.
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

    /// Open the menu at `index`, or close it when it is already open.
    pub fn toggle_menu_bar_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        self.chrome.menu_bar = match self.chrome.menu_bar {
            Some(state) if state.index == index => None,
            _ => Some(MenuBarState {
                index,
                open_submenu: None,
                highlight: None,
            }),
        };
        // Only one popup is ever on screen.
        self.context_menu = None;
        cx.notify();
    }

    /// Native bars follow the pointer between top-level menus while one is
    /// open; hovering a closed bar does nothing.
    pub(super) fn hover_menu_bar_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(state) = &mut self.chrome.menu_bar else {
            return;
        };
        if state.index == index {
            return;
        }
        state.index = index;
        state.open_submenu = None;
        state.highlight = None;
        cx.notify();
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
        self.chrome.menu_bar.map(|state| state.index)
    }

    /// Laid-out bounds of the top-level labels, for tests and automation.
    pub fn menu_bar_item_bounds(&self) -> Vec<Bounds<Pixels>> {
        self.chrome.menu_bar_bounds.borrow().clone()
    }

    pub(super) fn render_menu_bar(&self, cx: &mut Context<Self>, palette: Palette) -> AnyElement {
        let open = self.chrome.menu_bar.map(|state| state.index);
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
                .hover(move |style| {
                    style
                        .bg(rgb(palette.hover))
                        .text_color(rgb(palette.text))
                })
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
                .child(crate::i18n::t(*label));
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
