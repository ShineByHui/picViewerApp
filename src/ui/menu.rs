//! Floating context menus and combo-box popups.
//!
//! GPUI does not expose native app context menus, so qView's right-click menu
//! is drawn as a macOS-looking floating panel. The native menu bar is built
//! separately in `menu.rs` using `cx.set_menus`.

use std::{rc::Rc, sync::Arc};

use gpui_kit::{
    Action, Anchor, AnyElement, Context, ElementId, MouseButton, MouseDownEvent, Pixels, Point,
    RenderImage, Role, ScrollHandle, SharedString, Window, anchored, deferred, div, img, point,
    prelude::*, px, rgb,
};

use crate::theme::{MATERIAL_ICONS, Palette, icons};

pub const MENU_WIDTH: f32 = 282.;
pub const MENU_ROW_HEIGHT: f32 = 24.;
/// Row height of a combo-box popup, also used to size the popup's height cap.
pub const DROPDOWN_ROW_HEIGHT: f32 = 22.;
const MENU_PADDING: f32 = 4.;
const SEPARATOR_HEIGHT: f32 = 9.;

pub struct MenuEntry {
    pub label: SharedString,
    pub icon: Option<&'static str>,
    /// Real image icon (used for Open With application icons). Takes priority
    /// over the Material glyph in `icon`.
    pub icon_image: Option<Arc<RenderImage>>,
    pub shortcut: Option<SharedString>,
    pub enabled: bool,
    /// Checkable entries draw a check mark instead of their icon while on.
    pub checked: bool,
    pub separator: bool,
    pub submenu: Option<Vec<MenuEntry>>,
    pub action: Option<Box<dyn Action>>,
}

/// Translate a context menu tree in place.
pub fn translate_entries(entries: &mut [MenuEntry]) {
    for entry in entries {
        entry.label = crate::i18n::t(&entry.label);
        if let Some(submenu) = &mut entry.submenu {
            translate_entries(submenu);
        }
    }
}

impl MenuEntry {
    pub fn action(label: impl Into<SharedString>, action: impl Action) -> Self {
        Self {
            label: label.into(),
            icon: None,
            icon_image: None,
            shortcut: None,
            enabled: true,
            checked: false,
            separator: false,
            submenu: None,
            action: Some(Box::new(action)),
        }
    }

    pub fn submenu(label: impl Into<SharedString>, entries: Vec<MenuEntry>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            icon_image: None,
            shortcut: None,
            enabled: true,
            checked: false,
            separator: false,
            submenu: Some(entries),
            action: None,
        }
    }

    pub fn separator() -> Self {
        Self {
            label: SharedString::default(),
            icon: None,
            icon_image: None,
            shortcut: None,
            enabled: true,
            checked: false,
            separator: true,
            submenu: None,
            action: None,
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn icon_image(mut self, image: Arc<RenderImage>) -> Self {
        self.icon_image = Some(image);
        self
    }

    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        let shortcut = shortcut.into();
        if !shortcut.is_empty() {
            self.shortcut = Some(shortcut);
        }
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
}

/// First row keyboard navigation can land on: enabled and not a separator.
pub fn first_highlight(entries: &[MenuEntry]) -> Option<usize> {
    entries
        .iter()
        .position(|entry| !entry.separator && entry.enabled)
}

/// Move the highlight one row, skipping separators/disabled rows and wrapping.
/// `current` may point at a row that became a separator or disabled when the
/// entries were rebuilt (or past the end); it is then treated as no highlight.
pub fn step_highlight(
    entries: &[MenuEntry],
    current: Option<usize>,
    forward: bool,
) -> Option<usize> {
    let len = entries.len();
    if len == 0 {
        return None;
    }
    let navigable = |index: usize| !entries[index].separator && entries[index].enabled;
    let start = current.filter(|&index| index < len && navigable(index));
    let delta = if forward { 1 } else { len - 1 };
    let mut index = start.unwrap_or(if forward { len - 1 } else { 0 });
    for _ in 0..len {
        index = (index + delta) % len;
        if navigable(index) {
            return Some(index);
        }
    }
    None
}

pub type MenuClose<T> = Rc<dyn Fn(&mut T, &mut Window, &mut Context<T>)>;
pub type MenuHover<T> = Rc<dyn Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>)>;
pub type MenuSelect<T> = Rc<dyn Fn(&mut T, Box<dyn Action>, &mut Window, &mut Context<T>)>;

/// A click catcher below the menu panel, covering everything from `top` down.
///
/// `top` is the window edge for a right-click menu. A menu opened from the
/// in-window menu bar passes the bar's height instead, so the bar itself stays
/// clickable and its items can switch the open menu.
pub fn backdrop<T: 'static>(
    cx: &mut Context<T>,
    close: MenuClose<T>,
    top: Pixels,
    priority: usize,
) -> AnyElement {
    let close_right = close.clone();
    deferred(
        div()
            .id("context-menu-backdrop")
            .absolute()
            .top(top)
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    close(this, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    close_right(this, window, cx);
                }),
            ),
    )
    .priority(priority)
    .into_any_element()
}

/// `highlight` is the highlighted row of the active panel: the open submenu
/// when there is one, the root panel otherwise.
/// Entries are borrowed rather than consumed so an open menu can keep its
/// built entries across frames (rebuilding them enumerated Open With
/// applications and formatted every shortcut hint on each frame).
#[allow(clippy::too_many_arguments)]
pub fn context_menu<T: 'static>(
    cx: &mut Context<T>,
    entries: &[MenuEntry],
    position: Point<Pixels>,
    open_submenu: Option<usize>,
    highlight: Option<usize>,
    viewport_width: Pixels,
    palette: Palette,
    on_hover: MenuHover<T>,
    on_select: MenuSelect<T>,
    on_close: MenuClose<T>,
) -> AnyElement {
    let (highlight, submenu_highlight) = match open_submenu {
        Some(_) => (None, highlight),
        None => (highlight, None),
    };
    let panel = menu_panel(
        cx,
        entries,
        open_submenu,
        highlight,
        submenu_highlight,
        position,
        viewport_width,
        0,
        palette,
        on_hover,
        on_select,
        on_close,
    );
    deferred(
        anchored()
            .position(position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(6.))
            .child(panel),
    )
    .priority(100)
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn menu_panel<T: 'static>(
    cx: &mut Context<T>,
    entries: &[MenuEntry],
    open_submenu: Option<usize>,
    highlight: Option<usize>,
    submenu_highlight: Option<usize>,
    origin: Point<Pixels>,
    viewport_width: Pixels,
    level: usize,
    palette: Palette,
    on_hover: MenuHover<T>,
    on_select: MenuSelect<T>,
    on_close: MenuClose<T>,
) -> AnyElement {
    let submenus: Vec<Option<&[MenuEntry]>> = entries
        .iter()
        .map(|entry| entry.submenu.as_deref())
        .collect();
    let mut row_tops: Vec<f32> = Vec::with_capacity(entries.len());
    let mut y = MENU_PADDING;
    for entry in entries {
        row_tops.push(y);
        if entry.separator {
            y += SEPARATOR_HEIGHT;
        } else {
            y += MENU_ROW_HEIGHT;
        }
    }

    let mut rows: Vec<AnyElement> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if entry.separator {
            rows.push(
                div()
                    .h(px(1.))
                    .mx(px(9.))
                    .my(px(4.))
                    .bg(rgb(palette.menu_separator))
                    .into_any_element(),
            );
            continue;
        }

        let has_submenu = submenus[index].is_some();
        let is_open = open_submenu == Some(index) && has_submenu;
        let is_highlighted = highlight == Some(index);
        let enabled = entry.enabled;

        let icon_slot: AnyElement = if entry.checked {
            div()
                .w(px(17.))
                .flex_none()
                .font_family(MATERIAL_ICONS)
                .text_size(px(15.))
                .child(icons::CHECK)
                .into_any_element()
        } else if let Some(image) = entry.icon_image.clone() {
            div()
                .w(px(17.))
                .h(px(17.))
                .flex_none()
                .flex()
                .items_center()
                .child(img(image).w(px(16.)).h(px(16.)))
                .into_any_element()
        } else if let Some(icon) = entry.icon {
            div()
                .w(px(17.))
                .flex_none()
                .font_family(MATERIAL_ICONS)
                .text_size(px(15.))
                .child(icon)
                .into_any_element()
        } else {
            div().w(px(17.)).flex_none().into_any_element()
        };

        let shortcut: AnyElement = match &entry.shortcut {
            Some(shortcut) => div()
                .flex_none()
                .pl(px(14.))
                .text_size(px(13.))
                .child(shortcut.clone())
                .into_any_element(),
            None => div().into_any_element(),
        };

        let trailing: AnyElement = if has_submenu {
            div()
                .flex_none()
                .pl(px(10.))
                .font_family(MATERIAL_ICONS)
                .text_size(px(16.))
                .child(icons::CHEVRON_RIGHT)
                .into_any_element()
        } else {
            div().w(px(0.)).flex_none().into_any_element()
        };

        let hover_for_row = on_hover.clone();
        let select_for_row = on_select.clone();
        let close_for_row = on_close.clone();

        let mut row = div()
            .id(("context-menu-row", index as u64 + level as u64 * 1000))
            .role(Role::MenuItem)
            .aria_label(entry.label.clone())
            .when(is_highlighted, |this| this.aria_active_descendant())
            .when_some(entry.shortcut.clone(), |this, shortcut| {
                this.aria_keyshortcuts(shortcut)
            })
            .flex()
            .items_center()
            .h(px(MENU_ROW_HEIGHT))
            .mx(px(4.))
            .px(px(7.))
            .rounded(px(4.))
            .text_size(px(13.))
            .text_color(rgb(if enabled {
                palette.text
            } else {
                palette.disabled_text
            }))
            .bg(if is_open {
                rgb(palette.accent)
            } else if is_highlighted {
                rgb(palette.hover)
            } else {
                rgb(palette.menu_bg)
            })
            .text_color(if is_open {
                rgb(palette.on_accent)
            } else if enabled {
                rgb(palette.text)
            } else {
                rgb(palette.disabled_text)
            })
            .when(is_open, |this| this.bg(rgb(palette.accent)))
            .child(icon_slot)
            .child(div().flex_1().overflow_hidden().child(entry.label.clone()))
            .child(shortcut)
            .child(trailing);

        if enabled {
            let select = select_for_row.clone();
            let close = close_for_row.clone();
            let hover = hover_for_row.clone();
            let hover_on = hover.clone();
            let submenu_exists = has_submenu;
            let row_index = index;

            let click_action = entry.action.as_ref().map(|action| action.boxed_clone());
            let row_level = level;

            row = row
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.text)))
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if !*hovered {
                        return;
                    }
                    // Rows inside a submenu must not touch the parent menu's
                    // `open_submenu`; otherwise merely moving the pointer onto
                    // the submenu would immediately close it again.
                    if let Some(next) = hover_submenu_state(row_level, submenu_exists, row_index) {
                        hover_on(this, next, window, cx);
                    }
                }))
                .on_click(
                    cx.listener(move |this, _: &gpui_kit::ClickEvent, window, cx| {
                        if has_submenu {
                            let next = if open_submenu == Some(index) {
                                None
                            } else {
                                Some(index)
                            };
                            hover(this, next, window, cx);
                        } else if let Some(action) = click_action.as_ref() {
                            select(this, action.boxed_clone(), window, cx);
                            close(this, window, cx);
                        }
                    }),
                );
            let _ = select;
            let _ = close;
        }

        rows.push(row.into_any_element());
    }

    let panel = div()
        .id(("context-menu-panel", level as u64))
        .role(Role::Menu)
        .flex()
        .flex_col()
        .w(px(MENU_WIDTH))
        .py(px(MENU_PADDING))
        .rounded(px(9.))
        .border_1()
        .border_color(rgb(palette.menu_border))
        .bg(rgb(palette.menu_bg))
        .shadow_lg()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                |_: &mut T, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<T>| {
                    cx.stop_propagation();
                },
            ),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(
                |_: &mut T, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<T>| {
                    cx.stop_propagation();
                },
            ),
        )
        .children(rows);

    let panel_element = panel.into_any_element();

    if let Some(index) = open_submenu
        && let Some(submenu) = submenus.get(index).copied().flatten()
        && !submenu.is_empty()
    {
        // Native menus open a submenu to the right, and flip it to the
        // left of the parent when the window is too narrow.
        let fits_right = origin.x + px(MENU_WIDTH * 2.) <= viewport_width;
        let submenu_x = if fits_right {
            origin.x + px(MENU_WIDTH - 2.)
        } else {
            origin.x - px(MENU_WIDTH - 2.)
        };
        let submenu_position = point(
            submenu_x,
            origin.y + px(row_tops.get(index).copied().unwrap_or(0.)),
        );
        let submenu_element = menu_panel(
            cx,
            submenu,
            None,
            submenu_highlight,
            None,
            submenu_position,
            viewport_width,
            level + 1,
            palette,
            on_hover,
            on_select,
            on_close,
        );
        let submenu_layer = deferred(
            anchored()
                .position(submenu_position)
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(6.))
                .child(submenu_element),
        )
        .priority(110 + level)
        .into_any_element();
        return div()
            .flex()
            .flex_col()
            .children([panel_element, submenu_layer])
            .into_any_element();
    }

    panel_element
}

/// The submenu state a hovered row asks for.
///
/// `None` means "leave the state alone": rows drawn inside an already-open
/// submenu must not reset the parent menu, or the submenu would disappear the
/// moment the pointer reaches it. Root rows return `Some(None)` to close any
/// open submenu when hovering a plain item.
fn hover_submenu_state(level: usize, has_submenu: bool, row: usize) -> Option<Option<usize>> {
    if level > 0 {
        None
    } else {
        Some(has_submenu.then_some(row))
    }
}

pub type DropdownSelect<T> = Rc<dyn Fn(&mut T, usize, &mut Window, &mut Context<T>)>;
pub type DropdownClose<T> = Rc<dyn Fn(&mut T, &mut Window, &mut Context<T>)>;

/// A combo-box popup anchored below its closed control. Use inside a
/// `relative()` wrapper together with the control.
///
/// Long lists (the language picker has 31 entries) would otherwise grow past
/// the window and be clipped, so the panel stops growing at `max_height` and
/// scrolls instead. Passing a `scroll` handle additionally lets the caller jump
/// to a row before the popup is shown. `highlight` is the keyboard-highlighted
/// row while the popup is open (falling back to `selected`), so Up/Down can
/// move the highlighted row without committing the choice.
#[allow(clippy::too_many_arguments)]
pub fn dropdown<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    labels: Arc<[SharedString]>,
    selected: usize,
    highlight: Option<usize>,
    width: f32,
    offset_y: f32,
    max_height: f32,
    palette: Palette,
    on_select: DropdownSelect<T>,
    on_close: DropdownClose<T>,
    scroll: Option<ScrollHandle>,
) -> AnyElement {
    let mut rows: Vec<AnyElement> = Vec::with_capacity(labels.len());
    for (index, label) in labels.iter().enumerate() {
        let select = on_select.clone();
        let close = on_close.clone();
        let is_selected = highlight.unwrap_or(selected) == index;
        rows.push(
            div()
                .id(("dropdown-row", index as u64))
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(DROPDOWN_ROW_HEIGHT))
                .mx(px(3.))
                .px(px(7.))
                .rounded(px(4.))
                .text_size(px(13.))
                .text_color(rgb(if is_selected {
                    palette.on_accent
                } else {
                    palette.text
                }))
                .bg(if is_selected {
                    rgb(palette.accent)
                } else {
                    rgb(palette.menu_bg)
                })
                .cursor_pointer()
                .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.text)))
                .on_click(
                    cx.listener(move |this, _: &gpui_kit::ClickEvent, window, cx| {
                        select(this, index, window, cx);
                        close(this, window, cx);
                    }),
                )
                .child(crate::i18n::t(label))
                .into_any_element(),
        );
    }
    let close_for_out = on_close.clone();
    let scroll_handle = scroll.clone();
    let panel = div()
        .id(id)
        .flex()
        .flex_col()
        .w(px(width))
        .max_h(px(max_height))
        .overflow_y_scroll()
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.menu_border))
        .bg(rgb(palette.menu_bg))
        .shadow_md()
        .on_mouse_down_out(cx.listener(move |this, _: &MouseDownEvent, window, cx| {
            close_for_out(this, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                |_: &mut T, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<T>| {
                    cx.stop_propagation();
                },
            ),
        )
        .when_some(scroll_handle, |this, handle| this.track_scroll(&handle))
        .children(rows);

    // `anchored()` with no `position`/`attach` resolves its origin from the
    // layout bounds of its own (absolutely positioned) node, i.e. taffy's
    // static position — which sits *after* the in-flow siblings of the popup
    // inside the caller's `relative()` wrapper. Since the closed control is
    // such a sibling, `offset_y` used to be measured from the control's bottom
    // edge and the popup opened a full control height too low. Pinning the
    // popup to a zero-size absolutely positioned box gives `anchored()` a
    // deterministic origin at the wrapper's top-left again, while keeping the
    // window snapping that long lists (the language picker) rely on.
    deferred(
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .w(px(0.))
            .h(px(0.))
            .child(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .offset(point(px(0.), px(offset_y)))
                    .snap_to_window_with_margin(px(6.))
                    .child(panel),
            ),
    )
    .priority(200)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_a_submenu_row_does_not_close_it() {
        assert_eq!(hover_submenu_state(0, true, 3), Some(Some(3)));
        assert_eq!(hover_submenu_state(0, false, 3), Some(None));
        assert_eq!(hover_submenu_state(1, false, 0), None);
        assert_eq!(hover_submenu_state(1, true, 0), None);
    }

    fn entries() -> Vec<MenuEntry> {
        vec![
            MenuEntry::action("Open...", crate::actions::Noop),
            MenuEntry::separator(),
            MenuEntry::action("Copy", crate::actions::Noop).enabled(false),
            MenuEntry::action("Paste", crate::actions::Noop),
            MenuEntry::action("Zoom In", crate::actions::Noop),
        ]
    }

    #[test]
    fn highlight_skips_separators_and_disabled_rows() {
        let entries = entries();
        assert_eq!(first_highlight(&entries), Some(0));
        assert_eq!(step_highlight(&entries, Some(0), true), Some(3));
        assert_eq!(step_highlight(&entries, Some(3), false), Some(0));
    }

    #[test]
    fn highlight_wraps_both_directions() {
        let entries = entries();
        assert_eq!(step_highlight(&entries, Some(4), true), Some(0));
        assert_eq!(step_highlight(&entries, Some(0), false), Some(4));
    }

    #[test]
    fn highlight_from_none_starts_at_the_edges() {
        let entries = entries();
        assert_eq!(step_highlight(&entries, None, true), Some(0));
        assert_eq!(step_highlight(&entries, None, false), Some(4));
    }

    #[test]
    fn stale_highlight_restarts_from_the_edges() {
        let entries = entries();
        // Separator, disabled row, and out-of-bounds all count as no highlight.
        assert_eq!(step_highlight(&entries, Some(1), true), Some(0));
        assert_eq!(step_highlight(&entries, Some(2), false), Some(4));
        assert_eq!(step_highlight(&entries, Some(99), true), Some(0));
    }

    #[test]
    fn highlight_without_navigable_rows_is_none() {
        let entries = vec![
            MenuEntry::separator(),
            MenuEntry::action("Copy", crate::actions::Noop).enabled(false),
        ];
        assert_eq!(first_highlight(&entries), None);
        assert_eq!(step_highlight(&entries, None, true), None);
        assert_eq!(step_highlight(&entries, Some(0), false), None);
        assert_eq!(step_highlight(&[], None, true), None);
    }

    #[test]
    fn single_navigable_row_stays_highlighted() {
        let entries = vec![
            MenuEntry::separator(),
            MenuEntry::action("Open...", crate::actions::Noop),
        ];
        assert_eq!(step_highlight(&entries, Some(1), true), Some(1));
        assert_eq!(step_highlight(&entries, Some(1), false), Some(1));
    }
}
