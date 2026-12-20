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
    AnyElement, ClickEvent, Context, ElementId, FontWeight, IntoElement, ParentElement,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
    rgb,
};
use std::rc::Rc;
use std::sync::Arc;

/// Width of the centred content column inside the dialog.
pub(super) const CONTENT_WIDTH: f32 = 600.;
/// Height of one card row.
pub(super) const ROW_HEIGHT: f32 = 38.;
/// Shared height of the editable controls (combo boxes, spin boxes).
pub(super) const CONTROL_HEIGHT: f32 = 26.;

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
        .gap(px(7.))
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

fn row_shell(label: AnyElement, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_h(px(ROW_HEIGHT))
        .px(px(14.))
        .py(px(5.))
        .gap(px(12.))
        .child(label)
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

/// A card row: translated label on the left, `control` on the right.
pub(super) fn row(
    label: impl Into<SharedString>,
    control: AnyElement,
    palette: Palette,
) -> AnyElement {
    let label: SharedString = label.into();
    row_shell(row_label(label, true, palette), control)
}

/// [`row`] with the label dimmed because `control` is disabled.
pub(super) fn row_disabled(
    label: impl Into<SharedString>,
    control: AnyElement,
    palette: Palette,
) -> AnyElement {
    let label: SharedString = label.into();
    row_shell(row_label(label, false, palette), control)
}

/// An iOS-style switch, for use inside a row with an external label.
#[allow(clippy::too_many_arguments)]
pub(super) fn switch<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    label: SharedString,
    checked: bool,
    enabled: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut T) + 'static,
) -> AnyElement {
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
    let mut element = div()
        .id(id)
        .role(gpui_kit::Role::CheckBox)
        .aria_label(label)
        .aria_selected(checked)
        .flex()
        .items_center()
        .child(track);
    if enabled {
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, _window, cx| {
                on_toggle(this);
                cx.notify();
            },
        ));
    } else {
        element = element.opacity(0.5);
    }
    element.into_any_element()
}

/// A boolean option row: label on the left, switch on the right.
#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_row<T: 'static>(
    cx: &mut Context<T>,
    id: &'static str,
    label: impl Into<SharedString>,
    checked: bool,
    enabled: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut T) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let translated = i18n::t(&label);
    let control = switch(
        cx,
        id,
        translated.clone(),
        checked,
        enabled,
        palette,
        on_toggle,
    );
    row_shell(row_label(translated, enabled, palette), control)
}

/// A segmented control for mutating a choice in place.
pub(super) fn segmented<T: 'static>(
    cx: &mut Context<T>,
    base_id: &'static str,
    labels: &[&'static str],
    selected: usize,
    enabled: bool,
    palette: Palette,
    on_select: impl Fn(&mut T, usize) + 'static,
) -> AnyElement {
    let on_select = Rc::new(on_select);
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
            .role(gpui_kit::Role::Button)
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
            segment = segment.cursor_pointer().on_click(cx.listener(
                move |this, _: &ClickEvent, _window, cx| {
                    callback(this, index);
                    cx.notify();
                },
            ));
        }
        track = track.child(segment);
    }
    if enabled {
        track.into_any_element()
    } else {
        track.opacity(0.55).into_any_element()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    /// Borderless button for low-emphasis actions on the bottom bar.
    Ghost,
}

/// A rounded dialog button matching the Settings surface.
#[allow(clippy::too_many_arguments)]
pub(super) fn button<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let text_color = if !enabled {
        palette.disabled_text
    } else if kind == ButtonKind::Primary {
        palette.on_accent
    } else {
        palette.text
    };
    // `rgba` carries an alpha byte, so opaque palette colors gain a trailing
    // FF; Ghost stays fully transparent so it sits on whichever surface hosts
    // it (the bottom bar or an overlay panel).
    let opaque = |color: u32| (color << 8) | 0xFF;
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
    let mut element = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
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
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                on_click(this, window, cx);
            },
        ));
        element = if kind == ButtonKind::Primary {
            element.hover(move |style| style.opacity(0.9))
        } else {
            element.hover(move |style| style.bg(gpui_kit::rgba(hover)))
        };
    } else {
        element = element.opacity(0.45);
    }
    element.into_any_element()
}

impl super::OptionsDialog {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn combo(
        &mut self,
        cx: &mut Context<Self>,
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
        let mut select = div()
            .id(format!("options-select-{id}"))
            .role(gpui_kit::Role::ComboBox)
            .aria_label(value.clone())
            .flex()
            .items_center()
            .h(px(CONTROL_HEIGHT))
            .w(px(width))
            .pl(px(9.))
            .pr(px(5.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(if is_open {
                palette.control_border_focus
            } else {
                palette.control_border
            }))
            .bg(rgb(palette.control_bg))
            .text_size(px(12.5))
            .text_color(rgb(if enabled {
                palette.text
            } else {
                palette.disabled_text
            }))
            .opacity(if enabled { 1.0 } else { 0.55 })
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
        if enabled {
            select = select.cursor_pointer().on_click(cx.listener(
                move |this, _: &ClickEvent, _window, cx| {
                    if is_open {
                        this.open_select = None;
                        this.select_scroll = None;
                    } else {
                        this.open_select = Some(select_id);
                        // Long lists open scrolled to the active row, so the
                        // current choice is visible instead of the first entry.
                        let scroll = ScrollHandle::new();
                        scroll.scroll_to_item(current);
                        this.select_scroll = Some(scroll);
                    }
                    cx.notify();
                },
            ));
        }
        // Keep the popup inside the dialog: the language list alone is taller
        // than the window, and anything past the window edge is unreachable.
        let max_height = combo_popup_max_height(self.viewport_height);
        let scroll = self.select_scroll.clone();
        div()
            .relative()
            .w(px(width))
            .child(select)
            .when(is_open && enabled, |this| {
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
                    CONTROL_HEIGHT + 4.,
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spin_shell(
        &mut self,
        cx: &mut Context<Self>,
        id: &'static str,
        value: AnyElement,
        suffix: &'static str,
        width: f32,
        enabled: bool,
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
        let mut shell = div()
            .id(base_id)
            .flex()
            .items_center()
            .h(px(CONTROL_HEIGHT))
            .w(px(width))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(palette.control_border))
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
