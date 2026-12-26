//! Small native-looking controls built from GPUI primitives.
//!
//! qView uses Qt's native widgets. These helpers reproduce the macOS form
//! controls (check boxes, radio buttons, combo boxes, spin boxes and push
//! buttons) that the Settings dialog needs without pulling in a component kit
//! whose visual language differs from qView.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, FocusHandle, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, SharedString, TextRun, Window, div, prelude::*, px, rgb,
};

use crate::{
    i18n,
    theme::{MATERIAL_ICONS, Palette, icons},
};

pub const FORM_LABEL_WIDTH: f32 = 168.;
pub const ROW_HEIGHT: f32 = 22.;

/// Opacity of every control in its disabled state, so a greyed-out check box
/// reads the same as a greyed-out button or spin box.
const DISABLED_OPACITY: f32 = 0.55;

/// Largest byte offset in `text` that is at or before `pos` and still sits on a
/// character boundary.
///
/// Carets are byte offsets, and a click offset or a caller's value can point
/// inside a multi-byte character. Slicing the text there would panic, so every
/// offset that crosses into this module is snapped to a boundary first.
pub(super) fn floor_boundary(text: &str, pos: usize) -> usize {
    let mut pos = pos.min(text.len());
    while !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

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
        .role(gpui_kit::Role::Button)
        .aria_label(label.clone())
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
        element = element.opacity(DISABLED_OPACITY);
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
        .role(gpui_kit::Role::CheckBox)
        .aria_label(label.clone())
        .aria_selected(checked)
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
    } else {
        // The label alone going grey left the accent-colored box looking
        // clickable; dim the whole control like a disabled button.
        element = element.opacity(DISABLED_OPACITY);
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
    let label: SharedString = label.into();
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
        .role(gpui_kit::Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(selected)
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
        .child(i18n::t(&label));

    if enabled {
        element = element.cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                on_select(this, window, cx);
            },
        ));
    } else {
        element = element.opacity(DISABLED_OPACITY);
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
    let text_color = if enabled {
        palette.text
    } else {
        palette.disabled_text
    };
    spin_box_shell(
        cx,
        id,
        div()
            .text_size(px(12.))
            .text_color(rgb(text_color))
            .child(value)
            .into_any_element(),
        suffix,
        width,
        enabled,
        palette,
        on_decrement,
        on_increment,
    )
}

/// [`spin_box`] with a caller-rendered value area, so it can hold a text field.
#[allow(clippy::too_many_arguments)]
pub fn spin_box_shell<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: AnyElement,
    suffix: impl Into<SharedString>,
    width: f32,
    enabled: bool,
    palette: Palette,
    on_decrement: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_increment: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let suffix: SharedString = suffix.into();
    // The arrows need ids of their own. Deriving them from the box's id keeps
    // them unique: the settings page renders several spin boxes in one frame,
    // and a fixed `spin-up` would make them share hover/active state.
    let base_id: ElementId = id.into();
    let text_color = if enabled {
        palette.text
    } else {
        palette.disabled_text
    };
    let stepper = |id: ElementId, glyph: &'static str| {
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

    let mut up = stepper(
        ElementId::from((base_id.clone(), "spin-up")),
        icons::ARROW_DROP_UP,
    );
    let mut down = stepper(
        ElementId::from((base_id.clone(), "spin-down")),
        icons::ARROW_DROP_DOWN,
    );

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
        .id(base_id)
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .w(px(width))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(palette.control_border))
        .bg(rgb(palette.control_bg))
        .opacity(if enabled { 1.0 } else { DISABLED_OPACITY })
        .child(div().flex_1().h_full().px(px(5.)).child(value))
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

/// A borderless text field that fills its parent, for use inside [`spin_box_shell`].
///
/// The owning dialog keeps the buffer and caret, exactly like [`text_field`].
/// With `select_all` the whole value is highlighted and the next edit replaces
/// it, matching a native number field that selects its text on focus.
#[allow(clippy::too_many_arguments)]
pub fn editable_value<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: &str,
    caret: Option<usize>,
    select_all: bool,
    focus_handle: &FocusHandle,
    palette: Palette,
    on_click: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + 'static,
    on_key_down: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let focus_handle = focus_handle.clone();
    let value = value.to_string();
    let caret = caret.map(|pos| floor_boundary(&value, pos));
    let text_origin: Rc<RefCell<Option<Pixels>>> = Rc::new(RefCell::new(None));
    let origin_for_prepaint = text_origin.clone();
    let origin_for_click = text_origin.clone();
    let value_for_click = value.clone();
    let focus_for_click = focus_handle.clone();

    let mut field = div()
        .id(id)
        .flex()
        .items_center()
        .h_full()
        .w_full()
        .text_size(px(12.))
        .text_color(rgb(palette.text))
        .overflow_hidden()
        .track_focus(&focus_handle)
        .cursor_text()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                window.focus(&focus_for_click, cx);
                let index = origin_for_click.borrow().map(|field_x| {
                    let local_x = event.position.x - field_x;
                    caret_index_for_click(window, &value_for_click, local_x, px(12.))
                });
                on_click(this, index, window, cx);
            }),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            on_key_down(this, event, window, cx);
        }));

    match caret {
        Some(_) if select_all => {
            field = field.child(
                div()
                    .rounded(px(2.))
                    .bg(rgb(palette.selection))
                    .text_color(rgb(palette.on_accent))
                    .child(value.clone()),
            );
        }
        Some(pos) => {
            let (head, tail) = value.split_at(pos);
            if !head.is_empty() {
                field = field.child(div().child(head.to_string()));
            }
            field = field.child(div().w(px(1.5)).h(px(14.)).bg(rgb(palette.caret)));
            if !tail.is_empty() {
                field = field.child(div().child(tail.to_string()));
            }
        }
        None => field = field.child(div().child(value.clone())),
    }

    div()
        .h_full()
        .w_full()
        .on_children_prepainted(move |bounds, _window, _cx| {
            if let Some(field_bounds) = bounds.first() {
                *origin_for_prepaint.borrow_mut() = Some(field_bounds.origin.x);
            }
        })
        .child(field)
        .into_any_element()
}

/// A spin box whose value area is a text field: [`editable_value`] inside
/// [`spin_box_shell`].
#[allow(clippy::too_many_arguments)]
pub fn editable_spin<T: 'static>(
    cx: &mut Context<T>,
    spin_id: &'static str,
    value_id: &'static str,
    value: &str,
    caret: Option<usize>,
    select_all: bool,
    focus_handle: &FocusHandle,
    suffix: &'static str,
    width: f32,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + 'static,
    on_key_down: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
    on_decrement: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    on_increment: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let value = editable_value(
        cx,
        value_id,
        value,
        caret,
        select_all,
        focus_handle,
        palette,
        on_click,
        on_key_down,
    );
    spin_box_shell(
        cx,
        spin_id,
        value,
        suffix,
        width,
        enabled,
        palette,
        on_decrement,
        on_increment,
    )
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
        .role(gpui_kit::Role::ComboBox)
        .aria_label(value.clone())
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
        .opacity(if enabled { 1.0 } else { DISABLED_OPACITY })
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

/// Border (1 px) plus horizontal padding (6 px) of the field, i.e. how far the
/// text starts from the field's left edge.
const TEXT_INSET: f32 = 7.0;

/// A plain text field whose editing state lives in the owning dialog.
///
/// `caret` is the byte offset the caret is drawn at, or `None` when the field
/// does not have keyboard focus. The owning dialog owns the value, the caret
/// and every edit; this widget only renders them. `on_click` receives the byte
/// offset closest to the click, so a click inside the text can move the caret.
#[allow(clippy::too_many_arguments)]
pub fn text_field<T: 'static>(
    cx: &mut Context<T>,
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    caret: Option<usize>,
    palette: Palette,
    focus_handle: &FocusHandle,
    on_click: impl Fn(&mut T, Option<usize>, &mut Window, &mut Context<T>) + 'static,
    on_key_down: impl Fn(&mut T, &KeyDownEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let focus_handle = focus_handle.clone();
    let empty = value.is_empty();
    let text_color = palette.text;
    // Clamp a stale offset (the value may have shrunk) to a character boundary;
    // splitting mid-codepoint would panic.
    let caret = caret.map(|pos| floor_boundary(value, pos));
    let focused = caret.is_some();
    // Window-space x of the text's left edge, captured every prepaint so a click
    // can be converted into a position inside the string.
    let text_origin: Rc<RefCell<Option<Pixels>>> = Rc::new(RefCell::new(None));
    let origin_for_prepaint = text_origin.clone();
    let origin_for_click = text_origin.clone();
    let value_for_click = value.to_string();
    let focus_for_click = focus_handle.clone();
    let mut field = div()
        .id(id)
        .role(gpui_kit::Role::TextInput)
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
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                window.focus(&focus_for_click, cx);
                let index = origin_for_click.borrow().map(|field_x| {
                    // The text starts inside the field's 1 px border and 6 px padding.
                    let local_x = event.position.x - field_x - px(TEXT_INSET);
                    caret_index_for_click(window, &value_for_click, local_x, px(13.))
                });
                on_click(this, index, window, cx);
            }),
        )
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
    // The prepaint listener has to sit on a plain `Div`: once an element is
    // `Stateful` (after `.id()` / `.track_focus()`) the callback no longer runs,
    // and the bounds are what turns a click position into a byte offset.
    div()
        .w_full()
        .on_children_prepainted(move |bounds, _window, _cx| {
            if let Some(field_bounds) = bounds.first() {
                *origin_for_prepaint.borrow_mut() = Some(field_bounds.origin.x);
            }
        })
        .child(field)
        .into_any_element()
}

/// Byte offset in `text` closest to a click `x` pixels into the line.
///
/// Shaping through the system text stack is the only accurate way to map a
/// position to an index: advances depend on the font, and CJK or emoji glyphs
/// are much wider than ASCII.
fn caret_index_for_click(window: &Window, text: &str, x: Pixels, text_size: Pixels) -> usize {
    if text.is_empty() {
        return 0;
    }
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = window
        .text_system()
        .layout_line(text, text_size, &[run], None);
    // The shaped line reports an index per glyph. Snap it rather than trust
    // it: every caller slices the text at the offset this returns.
    floor_boundary(text, layout.closest_index_for_x(x))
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
        .role(gpui_kit::Role::TextInput)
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
            i18n::t("Type a shortcut").to_string()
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

#[cfg(test)]
mod tests {
    use super::floor_boundary;

    #[test]
    fn offsets_snap_down_to_a_character_boundary() {
        // "你" is three bytes, "a" is one.
        let text = "你a";
        assert_eq!(floor_boundary(text, 0), 0);
        assert_eq!(floor_boundary(text, 1), 0);
        assert_eq!(floor_boundary(text, 2), 0);
        assert_eq!(floor_boundary(text, 3), 3);
        assert_eq!(floor_boundary(text, 4), 4);
    }

    #[test]
    fn offsets_past_the_end_land_on_the_end() {
        assert_eq!(floor_boundary("", 7), 0);
        assert_eq!(floor_boundary("12", 99), 2);
        assert_eq!(floor_boundary("你", 99), 3);
    }
}
