//! Small native-looking controls built from GPUI primitives.
//!
//! qView uses Qt's native widgets. These helpers reproduce the macOS form
//! controls (check boxes, radio buttons, combo boxes, spin boxes and push
//! buttons) that the Settings dialog needs without pulling in a component kit
//! whose visual language differs from qView.

use gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, FocusHandle, KeyDownEvent, Pixels, SharedString,
    Window, div, prelude::*, px, rgb,
};

use crate::{
    i18n,
    theme::{MATERIAL_ICONS, Palette, icons},
};

pub const FORM_LABEL_WIDTH: f32 = 168.;
pub const ROW_HEIGHT: f32 = 22.;

pub fn v_space(amount: f32) -> AnyElement {
    div().h(px(amount)).w_full().into_any_element()
}

pub fn separator(palette: Palette) -> AnyElement {
    div()
        .h(px(1.))
        .w_full()
        .bg(rgb(palette.separator))
        .into_any_element()
}

pub fn icon(glyph: &'static str, size: f32, color: u32) -> AnyElement {
    div()
        .font_family(MATERIAL_ICONS)
        .text_size(px(size))
        .text_color(rgb(color))
        .child(glyph)
        .into_any_element()
}

pub fn button<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let text_color = if !enabled {
        palette.disabled_text
    } else if primary {
        palette.on_accent
    } else {
        palette.text
    };
    let background = if primary {
        palette.accent
    } else {
        palette.button_bg
    };
    let hover_background = if primary {
        palette.accent
    } else {
        palette.button_hover
    };

    let mut element = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(22.))
        .px(px(13.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if primary {
            palette.accent
        } else {
            palette.button_border
        }))
        .bg(rgb(background))
        .text_size(px(13.))
        .text_color(rgb(text_color))
        .child(i18n::t(&label));

    if enabled {
        element = element
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(hover_background)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_click(this, window, cx);
            }));
    } else {
        element = element.opacity(0.55);
    }
    element.into_any_element()
}

pub fn checkbox<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    enabled: bool,
    palette: Palette,
    on_toggle: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let mark = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(13.))
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(if checked {
            palette.accent
        } else {
            palette.control_border
        }))
        .bg(rgb(if checked {
            palette.accent
        } else {
            palette.control_bg
        }))
        .when(checked, |this| {
            this.child(
                div()
                    .font_family(MATERIAL_ICONS)
                    .text_size(px(11.))
                    .text_color(rgb(palette.on_accent))
                    .child(icons::CHECK),
            )
        });

    let mut element = div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(ROW_HEIGHT))
        .text_size(px(13.))
        .text_color(rgb(if enabled {
            palette.text
        } else {
            palette.disabled_text
        }))
        .child(mark)
        .child(i18n::t(&label));

    if enabled {
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                on_toggle(this, window, cx);
            },
        ));
    }
    element.into_any_element()
}

pub fn radio<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    palette: Palette,
    on_select: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let dot = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(13.))
        .rounded(px(6.5))
        .border_1()
        .border_color(rgb(if selected {
            palette.accent
        } else {
            palette.control_border
        }))
        .bg(rgb(palette.control_bg))
        .when(selected, |this| {
            this.child(div().size(px(5.)).rounded(px(2.5)).bg(rgb(palette.accent)))
        });

    let mut element = div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(ROW_HEIGHT))
        .text_size(px(13.))
        .text_color(rgb(if enabled {
            palette.text
        } else {
            palette.disabled_text
        }))
        .child(dot)
        .child(i18n::t(&label.into()));

    if enabled {
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                on_select(this, window, cx);
            },
        ));
    }
    element.into_any_element()
}

/// A macOS-style numeric field with tiny stepper arrows.
#[allow(clippy::too_many_arguments)]
pub fn spin_box<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: SharedString,
    suffix: impl Into<SharedString>,
    width: f32,
    enabled: bool,
    palette: Palette,
    on_decrement: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_increment: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let suffix: SharedString = suffix.into();
    let text_color = if enabled {
        palette.text
    } else {
        palette.disabled_text
    };
    let stepper = |id: &'static str, glyph: &'static str| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .h(px(10.))
            .w(px(15.))
            .font_family(MATERIAL_ICONS)
            .text_size(px(10.))
            .text_color(rgb(text_color))
            .child(glyph)
    };

    let mut up = stepper("spin-up", icons::ARROW_DROP_UP);
    let mut down = stepper("spin-down", icons::ARROW_DROP_DOWN);

    if enabled {
        up = up
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(palette.button_hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_increment(this, window, cx);
            }));
        down = down
            .cursor_pointer()
            .hover(move |style| style.bg(rgb(palette.button_hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                on_decrement(this, window, cx);
            }));
    }

    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .w(px(width))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(palette.control_border))
        .bg(rgb(palette.control_bg))
        .opacity(if enabled { 1.0 } else { 0.6 })
        .child(
            div()
                .flex_1()
                .px(px(5.))
                .text_size(px(12.))
                .text_color(rgb(text_color))
                .child(value),
        )
        .when(!suffix.is_empty(), |this| {
            this.child(
                div()
                    .pr(px(2.))
                    .text_size(px(11.))
                    .text_color(rgb(palette.secondary_text))
                    .child(i18n::t(&suffix)),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .w(px(15.))
                .h_full()
                .justify_center()
                .child(up)
                .child(down),
        )
        .into_any_element()
}

/// The closed appearance of a combo box. The caller renders the open menu.
pub fn select_box<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: SharedString,
    width: f32,
    enabled: bool,
    palette: Palette,
    on_open: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let text_color = if enabled {
        palette.text
    } else {
        palette.disabled_text
    };
    let mut element = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .w(px(width))
        .px(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(palette.control_border))
        .bg(rgb(palette.control_bg))
        .text_size(px(13.))
        .text_color(rgb(text_color))
        .opacity(if enabled { 1.0 } else { 0.6 })
        .child(div().flex_1().child(i18n::t(&value)))
        .child(icon(icons::ARROW_DROP_DOWN, 12., palette.secondary_text));

    if enabled {
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                on_open(this, window, cx);
            },
        ));
    }
    element.into_any_element()
}

/// A plain text field whose editing state lives in the owning dialog.
///
/// `caret` is the byte offset the caret is drawn at, or `None` when the field
/// does not have keyboard focus. The owning dialog owns the value, the caret
/// and every edit; this widget only renders them.
#[allow(clippy::too_many_arguments)]
pub fn text_field<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    caret: Option<usize>,
    palette: Palette,
    focus_handle: &FocusHandle,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key_down: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let focus_handle = focus_handle.clone();
    let empty = value.is_empty();
    let text_color = palette.text;
    // Clamp a stale offset (the value may have shrunk) to a character boundary;
    // splitting mid-codepoint would panic.
    let caret = caret.map(|pos| {
        let mut pos = pos.min(value.len());
        while pos > 0 && !value.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    });
    let focused = caret.is_some();
    let mut field = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(24.))
        .w_full()
        .px(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if focused {
            palette.control_border_focus
        } else {
            palette.control_border
        }))
        .bg(rgb(palette.control_bg))
        .text_size(px(13.))
        .text_color(rgb(text_color))
        .overflow_hidden()
        .track_focus(&focus_handle)
        .cursor_text()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            window.focus(&focus_handle, cx);
            on_click(this, window, cx);
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            on_key_down(this, event, window, cx);
        }));

    let caret_rule = |palette: Palette| div().w(px(1.5)).h(px(15.)).bg(rgb(palette.caret));

    if empty {
        field = field.child(
            div()
                .text_color(rgb(palette.disabled_text))
                .child(i18n::t(placeholder)),
        );
        if focused {
            field = field.child(caret_rule(palette));
        }
    } else {
        match caret {
            // Draw the text either side of the caret so it can sit anywhere,
            // not just at the end.
            Some(pos) => {
                let (head, tail) = value.split_at(pos);
                if !head.is_empty() {
                    field = field.child(div().child(head.to_string()));
                }
                field = field.child(caret_rule(palette));
                if !tail.is_empty() {
                    field = field.child(div().child(tail.to_string()));
                }
            }
            None => field = field.child(div().child(value.to_string())),
        }
    }
    field.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn key_capture_field<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: &str,
    focused: bool,
    palette: Palette,
    focus_handle: &FocusHandle,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_key_down: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let focus_handle = focus_handle.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(40.))
        .w_full()
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if focused {
            palette.control_border_focus
        } else {
            palette.control_border
        }))
        .bg(rgb(palette.control_bg))
        .text_size(px(20.))
        .text_color(if value.is_empty() {
            rgb(palette.disabled_text)
        } else {
            rgb(palette.text)
        })
        .track_focus(&focus_handle)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            window.focus(&focus_handle, cx);
            on_click(this, window, cx);
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            on_key_down(this, event, window, cx);
        }))
        .child(if value.is_empty() {
            "Type a shortcut".to_string()
        } else {
            value.to_string()
        })
        .into_any_element()
}

/// Right-aligned form label, matching QFormLayout.
pub fn form_label(label: impl Into<SharedString>, palette: Palette, enabled: bool) -> AnyElement {
    div()
        .flex()
        .justify_end()
        .items_center()
        .h(px(ROW_HEIGHT))
        .w(px(FORM_LABEL_WIDTH))
        .pr(px(8.))
        .text_size(px(13.))
        .text_color(rgb(if enabled {
            palette.text
        } else {
            palette.disabled_text
        }))
        .child(i18n::t(&label.into()))
        .into_any_element()
}

pub fn form_row(
    label: impl Into<SharedString>,
    control: AnyElement,
    palette: Palette,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_h(px(ROW_HEIGHT))
        .child(form_label(label, palette, true))
        .child(div().flex_1().child(control))
        .into_any_element()
}

pub fn form_row_disabled(
    label: impl Into<SharedString>,
    control: AnyElement,
    palette: Palette,
    enabled: bool,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_h(px(ROW_HEIGHT))
        .child(form_label(label, palette, enabled))
        .child(div().flex_1().child(control))
        .into_any_element()
}

/// Full-width control row (used for checkboxes under a group label).
pub fn form_row_control(control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_h(px(ROW_HEIGHT))
        .child(div().w(px(FORM_LABEL_WIDTH)))
        .child(div().flex_1().child(control))
        .into_any_element()
}

pub fn color_swatch(color: u32, palette: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .size(px(14.))
                .rounded(px(3.))
                .border_1()
                .border_color(rgb(palette.control_border))
                .bg(rgb(color)),
        )
        .into_any_element()
}

pub fn page_title(text: impl Into<SharedString>, palette: Palette) -> AnyElement {
    div()
        .text_size(px(13.))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(rgb(palette.text))
        .child(i18n::t(&text.into()))
        .into_any_element()
}

pub fn divider_with_space(palette: Palette, space: f32) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .w_full()
        .child(v_space(space))
        .child(separator(palette))
        .child(v_space(space))
        .into_any_element()
}

pub fn min_width_spacer(width: Pixels) -> AnyElement {
    div().w(width).into_any_element()
}
