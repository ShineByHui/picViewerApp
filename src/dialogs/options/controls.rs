//! Modern grouped-settings controls for the Settings dialog.
//!
//! The dialog reads as rounded cards: each row puts its label on the left and
//! the control on the right, booleans are switches and choice sets are
//! segmented controls. Everything here stays local to the Settings dialog so
//! the compact platform controls of the other dialogs are untouched.

use super::{SelectId, combo_popup_max_height};
use crate::i18n;
use crate::theme::{MATERIAL_ICONS, Palette, icons};
use crate::ui::menu::{self, DropdownClose, DropdownSelect};
use gpui_kit::{
    AnyElement, ClickEvent, Context, Div, ElementId, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Pixels, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, point, prelude::*, px, rgb,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Width of the centred content column inside the dialog.
pub(super) const CONTENT_WIDTH: f32 = 600.;
/// Height of one card row.
pub(super) const ROW_HEIGHT: f32 = 36.;
/// Shared height of the editable controls (combo boxes, spin boxes).
pub(super) const CONTROL_HEIGHT: f32 = 26.;
/// Two width tiers for combo boxes, so the control column reads as one
/// rhythm instead of five ad-hoc widths.
pub(super) const SELECT_WIDTH_SHORT: f32 = 180.;
pub(super) const SELECT_WIDTH_LONG: f32 = 240.;

/// Palette colors are opaque `0xRRGGBB`; `rgba` expects a trailing alpha byte.
pub(super) fn opaque(color: u32) -> u32 {
    (color << 8) | 0xFF
}

/// Focus ring color: the accent while focused, fully transparent otherwise,
/// so every focusable control reserves the same 2px ring without shifting
/// layout when focus moves.
pub(super) fn ring_color(focused: bool, palette: Palette) -> u32 {
    if focused {
        opaque(palette.control_border_focus)
    } else {
        0
    }
}

thread_local! {
    /// Whether focus was last moved by the keyboard. GPUI's
    /// `last_input_was_keyboard()` flips to `Mouse` on a mere pointer *move*,
    /// which made the ring vanish under a resting cursor even though focus had
    /// not changed — Tab then appeared to jump somewhere invisible. Only a
    /// real pointer press hands navigation back to the mouse.
    static KEYBOARD_NAV: Cell<bool> = const { Cell::new(false) };
}

/// Focus just moved by keyboard (Tab / Shift+Tab): keep the ring visible
/// until a pointer press takes over.
pub(super) fn mark_keyboard_nav() {
    KEYBOARD_NAV.with(|state| state.set(true));
}

/// A pointer press took over: the ring would read as a stuck outline, so
/// hide it until the keyboard moves focus again.
pub(super) fn mark_pointer_nav() {
    KEYBOARD_NAV.with(|state| state.set(false));
}

/// Forget the modality, e.g. when the dialog is reopened.
pub(super) fn reset_nav_modality() {
    KEYBOARD_NAV.with(|state| state.set(false));
}

/// Whether a control should draw its focus ring: it holds focus and the
/// keyboard is what moved focus there. Mouse clicks focus controls too, but
/// painting the ring there reads as a stuck outline (and doubled with an
/// open combo's accent border), so only Tab/keyboard navigation shows it.
pub(super) fn focus_visible(focus: &FocusHandle, window: &Window) -> bool {
    focus.is_focused(window) && KEYBOARD_NAV.with(Cell::get)
}

/// Per-element focus handle backed by GPUI's keyed element state, so a
/// control keeps the same handle across frames without the dialog storing
/// every row's handle itself.
pub(super) fn keyed_focus<T: 'static>(
    window: &mut Window,
    cx: &mut Context<T>,
    key: ElementId,
) -> FocusHandle {
    window
        .use_keyed_state(key, cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone()
}

/// One tab stop of the scrollable page, with the vertical extent GPUI laid it
/// out at this frame.
struct TabSpan {
    focus: FocusHandle,
    span: Rc<RefCell<Option<(Pixels, Pixels)>>>,
}

thread_local! {
    /// Tab stops drawn inside the scrollable page this frame.
    static TAB_SPANS: RefCell<Vec<TabSpan>> = const { RefCell::new(Vec::new()) };
    /// Whether controls built from now on belong to the scrollable page. The
    /// tab pills, the bottom bar and overlays sit outside it, so Tab must
    /// never try to scroll them into view.
    static TRACK_SPANS: Cell<bool> = const { Cell::new(false) };
}

/// Start collecting the tab stops of a frame's scrollable page.
pub(super) fn begin_tab_spans() {
    TAB_SPANS.with(|spans| spans.borrow_mut().clear());
    TRACK_SPANS.with(|tracking| tracking.set(true));
}

/// Stop collecting: everything built from here on is outside the page.
pub(super) fn end_tab_spans() {
    TRACK_SPANS.with(|tracking| tracking.set(false));
}

/// Record a tab stop's vertical extent, in window coordinates, on every frame.
///
/// Call before `.id()`: `on_children_prepainted` lives on `Div`, not on the
/// stateful element `.id()` returns. The extent is the union of the children,
/// which is the control minus its focus ring padding — close enough to decide
/// whether Tab has to scroll.
pub(super) fn track_tab_span(focus: &FocusHandle, element: Div) -> Div {
    if !TRACK_SPANS.with(Cell::get) {
        return element;
    }
    let span = Rc::new(RefCell::new(None));
    TAB_SPANS.with(|spans| {
        spans.borrow_mut().push(TabSpan {
            focus: focus.clone(),
            span: span.clone(),
        })
    });
    element.on_children_prepainted(move |bounds, _window, _cx| {
        // `Window::layout_bounds` already adds the accumulated element offset,
        // so these are window coordinates. Adding `element_offset()` again
        // would count the page's scroll offset twice and make every control
        // look `|offset|` higher than it is, so a stop below the fold reads as
        // already visible and never scrolls into view.
        let mut extent: Option<(Pixels, Pixels)> = None;
        for bounds in bounds {
            let top = bounds.top();
            let bottom = bounds.bottom();
            extent = Some(match extent {
                Some((t, b)) => (t.min(top), b.max(bottom)),
                None => (top, bottom),
            });
        }
        *span.borrow_mut() = extent;
    })
}

/// Space kept between a revealed control and the top of the page viewport, so
/// the focus ring and the card edge are not flush against it.
const REVEAL_MARGIN_TOP: f32 = 8.;
/// The page draws a fade over its last rows, so keep a bigger gap at the
/// bottom than at the top.
const REVEAL_MARGIN_BOTTOM: f32 = 24.;

/// Scroll `handle` by the smallest amount that brings the focused tab stop
/// fully into view. Returns whether the page had to move.
pub(super) fn reveal_focused(handle: &ScrollHandle, focused: &FocusHandle) -> bool {
    let extent = TAB_SPANS.with(|spans| {
        let spans = spans.borrow();
        let span = spans.iter().find(|span| span.focus == *focused)?;
        *span.span.borrow()
    });
    let Some((top, bottom)) = extent else {
        return false;
    };
    let viewport = handle.bounds();
    // Reveal the top first: a control taller than the viewport can only ever
    // show its start.
    let delta = if top < viewport.top() + px(REVEAL_MARGIN_TOP) {
        top - viewport.top() - px(REVEAL_MARGIN_TOP)
    } else if bottom > viewport.bottom() - px(REVEAL_MARGIN_BOTTOM) {
        bottom - viewport.bottom() + px(REVEAL_MARGIN_BOTTOM)
    } else {
        return false;
    };
    // The offset maps content coordinates to window coordinates, so moving
    // the content up by `delta` subtracts it. GPUI clamps to the scroll range
    // when the next frame is laid out.
    let offset = handle.offset();
    handle.set_offset(point(offset.x, offset.y - delta));
    true
}

/// One titled group of rows inside a rounded card.
pub(super) fn section(
    title: impl Into<SharedString>,
    rows: Vec<AnyElement>,
    palette: Palette,
) -> AnyElement {
    let title: SharedString = title.into();
    let mut card = div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(palette.card_border))
        .bg(rgb(palette.card_bg))
        .overflow_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            // The hairline starts at the label column, not the card edge.
            card = card.child(
                div().pl(px(14.)).child(
                    div()
                        .h(px(1.))
                        .w_full()
                        .bg(rgb(palette.separator))
                        .opacity(0.6),
                ),
            );
        }
        card = card.child(row);
    }
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .w_full()
        .child(
            div()
                .px(px(4.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.secondary_text))
                .child(i18n::t(&title)),
        )
        .child(card)
        .into_any_element()
}

fn row_label(label: SharedString, enabled: bool, palette: Palette) -> AnyElement {
    div()
        .flex_1()
        .min_w(px(0.))
        .text_size(px(13.))
        .text_color(rgb(if enabled {
            palette.text
        } else {
            palette.disabled_text
        }))
        .child(i18n::t(&label))
        .into_any_element()
}

fn row_shell(label: AnyElement, marker: Option<AnyElement>, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_h(px(ROW_HEIGHT))
        .px(px(14.))
        .py(px(3.))
        .gap(px(8.))
        .child(label)
        .children(marker)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(control),
        )
        .into_any_element()
}

/// The small accent restore button shown beside a modified option. It is
/// focusable like every other control (Tab reaches it, Enter/Space resets).
pub(super) fn reset_button<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    key: ElementId,
    palette: Palette,
    on_reset: impl Fn(&mut T) + 'static,
) -> AnyElement {
    let focus = keyed_focus(window, cx, key.clone());
    let focused = focus_visible(&focus, window);
    let tab_focus = focus.clone().tab_stop(true);
    let focus_for_mouse = focus.clone();
    let accent = opaque(palette.accent);
    let tint = |alpha: u32| (accent & 0xFFFF_FF00) | alpha;
    track_tab_span(&focus, div())
        .id(key)
        .role(gpui_kit::Role::Button)
        .aria_label(i18n::t("Restore Defaults"))
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(px(6.))
        .border_2()
        .border_color(gpui_kit::rgba(if focused { accent } else { 0 }))
        .bg(gpui_kit::rgba(tint(0x24)))
        .font_family(MATERIAL_ICONS)
        .text_size(px(13.))
        .text_color(rgb(palette.accent))
        .cursor_pointer()
        .track_focus(&tab_focus)
        .hover(move |style| style.bg(gpui_kit::rgba(tint(0x3D))))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_this, _: &MouseDownEvent, window, cx| {
                mark_pointer_nav();
                window.focus(&focus_for_mouse, cx);
            }),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
            on_reset(this);
            cx.notify();
        }))
        .child(icons::UNDO)
        .into_any_element()
}

/// A card row that shows a restore button while the option is modified.
#[allow(clippy::too_many_arguments)]
pub(super) fn row_reset<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    id: &'static str,
    label: impl Into<SharedString>,
    control: AnyElement,
    enabled: bool,
    modified: bool,
    palette: Palette,
    on_reset: impl Fn(&mut T) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let marker = modified.then(|| {
        reset_button(
            cx,
            window,
            ElementId::from(format!("options-reset-{id}")),
            palette,
            on_reset,
        )
    });
    row_shell(row_label(label, enabled, palette), marker, control)
}

/// An iOS-style switch, for use inside a row with an external label.
///
/// Focusable: Tab reaches it, the accent ring shows focus, and Enter/Space
/// activate it (GPUI turns those keys into clicks on the focused element).
#[allow(clippy::too_many_arguments)]
pub(super) fn switch<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: SharedString,
    checked: bool,
    enabled: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut T) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let focus = keyed_focus(window, cx, id.clone());
    let focused = focus_visible(&focus, window);
    let tab_focus = focus.clone().tab_stop(enabled);
    let track = div()
        .flex()
        .items_center()
        .h(px(20.))
        .w(px(34.))
        .px(px(2.))
        .rounded(px(10.))
        .bg(rgb(if checked {
            palette.accent
        } else {
            palette.control_border
        }))
        .when(checked, |this| this.justify_end())
        .child(
            div()
                .size(px(16.))
                .rounded(px(8.))
                .bg(rgb(palette.on_accent)),
        );
    let focus_for_mouse = focus.clone();
    let mut element = track_tab_span(&focus, div())
        .id(id)
        .role(gpui_kit::Role::Switch)
        .aria_label(label)
        .aria_selected(checked)
        .flex()
        .items_center()
        .justify_center()
        .p(px(1.))
        .rounded(px(13.))
        .border_2()
        .border_color(gpui_kit::rgba(ring_color(focused, palette)))
        .child(track);
    if enabled {
        element = element
            .track_focus(&tab_focus)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_this, _: &MouseDownEvent, window, cx| {
                    mark_pointer_nav();
                    window.focus(&focus_for_mouse, cx);
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                on_toggle(this);
                cx.notify();
            }));
    } else {
        element = element.opacity(0.5);
    }
    element.into_any_element()
}

/// A boolean option row: label on the left, switch on the right. A modified
/// option also shows the restore button before the switch.
#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_row<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    id: &'static str,
    label: impl Into<SharedString>,
    checked: bool,
    enabled: bool,
    modified: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut T) + 'static,
    on_reset: impl Fn(&mut T) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let translated = i18n::t(&label);
    let control = switch(
        cx,
        window,
        id,
        translated.clone(),
        checked,
        enabled,
        palette,
        on_toggle,
    );
    let marker = modified.then(|| {
        reset_button(
            cx,
            window,
            ElementId::from(format!("options-reset-{id}")),
            palette,
            on_reset,
        )
    });
    row_shell(row_label(translated, enabled, palette), marker, control)
}

/// A segmented control for mutating a choice in place.
///
/// The group is one tab stop; Left/Right (and Up/Down) step the choice while
/// focused, and clicking any segment focuses the group first so keyboard
/// stepping continues from there.
#[allow(clippy::too_many_arguments)]
pub(super) fn segmented<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    base_id: &'static str,
    labels: &[&'static str],
    selected: usize,
    enabled: bool,
    palette: Palette,
    on_select: impl Fn(&mut T, usize) + 'static,
) -> AnyElement {
    let on_select = Rc::new(on_select);
    let focus_key = ElementId::from(format!("options-segmented-focus-{base_id}"));
    let focus = keyed_focus(window, cx, focus_key);
    let focused = focus_visible(&focus, window);
    let tab_focus = focus.clone().tab_stop(enabled);
    let mut track = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(rgb(palette.sidebar_bg));
    for (index, label) in labels.iter().enumerate() {
        let active = index == selected;
        let mut segment = div()
            .id((base_id, index as u64))
            .role(gpui_kit::Role::RadioButton)
            .aria_label(i18n::t(label))
            .aria_selected(active)
            .flex()
            .items_center()
            .justify_center()
            .h(px(22.))
            .px(px(10.))
            .rounded(px(6.))
            .text_size(px(12.5))
            .text_color(rgb(if active {
                palette.text
            } else {
                palette.secondary_text
            }))
            .child(i18n::t(label));
        if active {
            segment = segment
                .bg(rgb(palette.control_bg))
                .border_1()
                .border_color(rgb(palette.card_border))
                .font_weight(FontWeight::SEMIBOLD);
        } else if enabled {
            segment = segment
                .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.text)));
        }
        if enabled {
            let callback = on_select.clone();
            let focus_for_click = focus.clone();
            segment = segment.cursor_pointer().on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    window.focus(&focus_for_click, cx);
                    callback(this, index);
                    cx.notify();
                },
            ));
        }
        track = track.child(segment);
    }
    let focus_for_mouse = focus.clone();
    let on_select_keys = on_select.clone();
    let key_len = labels.len();
    let mut group = track_tab_span(&focus, div())
        .id(format!("options-segmented-{base_id}"))
        .role(gpui_kit::Role::RadioGroup)
        .flex()
        .items_center()
        .p(px(1.))
        .rounded(px(11.))
        .border_2()
        .border_color(gpui_kit::rgba(ring_color(focused, palette)))
        .child(track);
    if enabled {
        group = group
            .track_focus(&tab_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_this, _: &MouseDownEvent, window, cx| {
                    mark_pointer_nav();
                    window.focus(&focus_for_mouse, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                mark_keyboard_nav();
                let delta = match event.keystroke.key.as_str() {
                    "left" | "up" => -1isize,
                    "right" | "down" => 1,
                    _ => return,
                };
                let len = key_len;
                if len == 0 {
                    return;
                }
                let next = (selected as isize + delta).rem_euclid(len as isize) as usize;
                on_select_keys(this, next);
                cx.stop_propagation();
                cx.notify();
            }));
    } else {
        group = group.opacity(0.55);
    }
    group.into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    /// Borderless button for low-emphasis actions on the bottom bar.
    Ghost,
}

/// A rounded dialog button matching the Settings surface.
///
/// Focusable like every other control: an accent ring surrounds the pill, and
/// Enter/Space press it through GPUI's keyboard click synthesis.
#[allow(clippy::too_many_arguments)]
pub(super) fn button<T: 'static>(
    cx: &mut Context<T>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let label: SharedString = label.into();
    let focus = keyed_focus(window, cx, id.clone());
    let focused = focus_visible(&focus, window);
    let tab_focus = focus.clone().tab_stop(enabled);
    let text_color = if !enabled {
        palette.disabled_text
    } else if kind == ButtonKind::Primary {
        palette.on_accent
    } else {
        palette.text
    };
    let (background, border, hover) = match kind {
        ButtonKind::Primary => (
            opaque(palette.accent),
            opaque(palette.accent),
            opaque(palette.accent),
        ),
        ButtonKind::Secondary => (
            opaque(palette.control_bg),
            opaque(palette.card_border),
            opaque(palette.button_hover),
        ),
        ButtonKind::Ghost => (0, 0, opaque(palette.hover)),
    };
    let mut pill = div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(28.))
        .px(px(14.))
        .rounded(px(7.))
        .border_1()
        .border_color(gpui_kit::rgba(border))
        .bg(gpui_kit::rgba(background))
        .text_size(px(13.))
        .font_weight(if kind == ButtonKind::Primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(rgb(text_color))
        .child(i18n::t(&label));
    if enabled {
        pill = if kind == ButtonKind::Primary {
            pill.hover(move |style| style.opacity(0.9))
        } else {
            pill.hover(move |style| style.bg(gpui_kit::rgba(hover)))
        };
    }
    let focus_for_mouse = focus.clone();
    let mut element = track_tab_span(&focus, div())
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .p(px(1.))
        .rounded(px(10.))
        .border_2()
        .border_color(gpui_kit::rgba(ring_color(focused, palette)))
        .child(pill);
    if enabled {
        element = element
            .track_focus(&tab_focus)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_this, _: &MouseDownEvent, window, cx| {
                    mark_pointer_nav();
                    window.focus(&focus_for_mouse, cx);
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_click(this, window, cx);
            }));
    } else {
        element = element.opacity(0.45);
    }
    element.into_any_element()
}

impl super::OptionsDialog {
    /// Combo box with its popup.
    ///
    /// Keyboard: the closed control is a tab stop; Enter/Space open the
    /// popup, Up/Down move the highlighted row (scrolling it into view),
    /// Enter/Space apply it and Esc closes without changing the value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn combo(
        &mut self,
        cx: &mut Context<Self>,
        window: &mut Window,
        palette: Palette,
        id: &'static str,
        select_id: SelectId,
        labels: Arc<[SharedString]>,
        current: usize,
        enabled: bool,
        width: f32,
    ) -> AnyElement {
        let is_open = self.open_select == Some(select_id);
        let value = labels.get(current).cloned().unwrap_or_default();
        let focus_key = ElementId::from(format!("options-select-focus-{id}"));
        let focus = keyed_focus(window, cx, focus_key);
        let focused = focus_visible(&focus, window);
        let tab_focus = focus.clone().tab_stop(enabled);
        let inner = div()
            .flex()
            .items_center()
            .h(px(CONTROL_HEIGHT))
            .w(px(width))
            .pl(px(9.))
            .pr(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(palette.control_border))
            .bg(rgb(palette.control_bg))
            .text_size(px(12.5))
            .text_color(rgb(if enabled {
                palette.text
            } else {
                palette.disabled_text
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(i18n::t(&value)),
            )
            .child(
                div()
                    .font_family(MATERIAL_ICONS)
                    .text_size(px(16.))
                    .text_color(rgb(palette.secondary_text))
                    .child(icons::ARROW_DROP_DOWN),
            );
        let mut root = track_tab_span(&focus, div())
            .id(format!("options-select-{id}"))
            .role(gpui_kit::Role::ComboBox)
            .aria_label(value.clone())
            .flex()
            .items_center()
            .p(px(1.))
            .rounded(px(10.))
            .border_2()
            .border_color(gpui_kit::rgba(ring_color(focused, palette)))
            .opacity(if enabled { 1.0 } else { 0.55 })
            .child(inner);
        if enabled {
            let focus_for_mouse = focus.clone();
            let labels_for_keys = labels.clone();
            root = root
                .track_focus(&tab_focus)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        // A fresh pointer press must never be swallowed by a
                        // stale keyboard-activation guard.
                        this.skip_select_click = false;
                        mark_pointer_nav();
                        window.focus(&focus_for_mouse, cx);
                    }),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    // An Enter/Space press inside the open popup applies the
                    // highlight; the key-up click synthesis must not reopen it.
                    if this.skip_select_click {
                        this.skip_select_click = false;
                        return;
                    }
                    if is_open {
                        this.open_select = None;
                        this.select_scroll = None;
                        this.select_highlight = None;
                    } else {
                        this.open_select = Some(select_id);
                        this.select_highlight = Some(current);
                        // Long lists open scrolled to the active row, so the
                        // current choice is visible instead of the first entry.
                        let scroll = ScrollHandle::new();
                        scroll.scroll_to_item(current);
                        this.select_scroll = Some(scroll);
                    }
                    cx.notify();
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    if this.open_select != Some(select_id) {
                        return;
                    }
                    mark_keyboard_nav();
                    match event.keystroke.key.as_str() {
                        "up" | "down" => {
                            let len = labels_for_keys.len();
                            if len == 0 {
                                return;
                            }
                            let from = this.select_highlight.unwrap_or(current);
                            let next = if event.keystroke.key == "down" {
                                (from + 1) % len
                            } else {
                                (from + len - 1) % len
                            };
                            this.select_highlight = Some(next);
                            if let Some(scroll) = &this.select_scroll {
                                scroll.scroll_to_item(next);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "enter" | "space" => {
                            if let Some(index) = this.select_highlight.take() {
                                this.apply_select(select_id, index, cx);
                                // apply_select clears the flag; arm it after so
                                // the key-up synthesized click is swallowed.
                                this.skip_select_click = true;
                            }
                            cx.stop_propagation();
                        }
                        "escape" => {
                            this.open_select = None;
                            this.select_scroll = None;
                            this.select_highlight = None;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        _ => {}
                    }
                }));
        }
        // Keep the popup inside the dialog: the language list alone is taller
        // than the window, and anything past the window edge is unreachable.
        let max_height = combo_popup_max_height(self.viewport_height);
        let scroll = self.select_scroll.clone();
        let highlight = self.select_highlight;
        div()
            .relative()
            .w(px(width + 6.))
            .child(root)
            .when(is_open && enabled, |this| {
                let select_cb: DropdownSelect<Self> = Rc::new(move |this, index, _window, cx| {
                    // The popup panel stops mouse-down propagation, so a row
                    // click has to mark the modality itself.
                    mark_pointer_nav();
                    this.apply_select(select_id, index, cx);
                });
                let close_cb: DropdownClose<Self> = Rc::new(move |this, _window, cx| {
                    this.open_select = None;
                    this.select_scroll = None;
                    this.select_highlight = None;
                    cx.notify();
                });
                this.child(menu::dropdown(
                    cx,
                    format!("options-dropdown-{id}"),
                    labels,
                    current,
                    highlight,
                    width,
                    CONTROL_HEIGHT + 7.,
                    max_height,
                    palette,
                    select_cb,
                    close_cb,
                    scroll,
                ))
            })
            .into_any_element()
    }

    /// A modern spin box shell around the caller-rendered value field.
    /// `focused` reflects the embedded text field's focus, so the border turns
    /// into an accent ring while the value is being typed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spin_shell(
        &mut self,
        cx: &mut Context<Self>,
        id: &'static str,
        value: AnyElement,
        focus: &FocusHandle,
        suffix: &'static str,
        width: f32,
        enabled: bool,
        focused: bool,
        palette: Palette,
        on_decrement: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        on_increment: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let text_color = if enabled {
            palette.text
        } else {
            palette.disabled_text
        };
        let stepper = |id: ElementId, glyph: &'static str, disabled: bool| {
            let mut button = div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .h(px(11.))
                .w(px(17.))
                .font_family(MATERIAL_ICONS)
                .text_size(px(11.))
                .text_color(rgb(text_color))
                .child(glyph);
            if !disabled {
                button = button
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(palette.button_hover)));
            }
            button
        };
        let base_id: ElementId = ElementId::from(id);
        let disabled = !enabled;
        let mut up = stepper(
            ElementId::from((base_id.clone(), "spin-up")),
            icons::ARROW_DROP_UP,
            disabled,
        );
        let mut down = stepper(
            ElementId::from((base_id.clone(), "spin-down")),
            icons::ARROW_DROP_DOWN,
            disabled,
        );
        if enabled {
            up = up.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_increment(this, window, cx);
            }));
            down = down.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_decrement(this, window, cx);
            }));
        }
        let mut shell = track_tab_span(focus, div())
            .id(base_id)
            .flex()
            .items_center()
            .h(px(CONTROL_HEIGHT))
            .w(px(width))
            .rounded(px(6.))
            .when(focused && enabled, |this| {
                this.border_2()
                    .border_color(rgb(palette.control_border_focus))
            })
            .when(!(focused && enabled), |this| {
                this.border_1().border_color(rgb(palette.control_border))
            })
            .bg(rgb(palette.control_bg))
            .opacity(if enabled { 1.0 } else { 0.55 })
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w(px(0.))
                    .px(px(8.))
                    .child(value),
            );
        if !suffix.is_empty() {
            shell = shell.child(
                div()
                    .pr(px(2.))
                    .text_size(px(11.5))
                    .text_color(rgb(palette.secondary_text))
                    .child(i18n::t(suffix)),
            );
        }
        shell
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(17.))
                    .h(px(24.))
                    .justify_center()
                    .child(up)
                    .child(down),
            )
            .into_any_element()
    }
}
