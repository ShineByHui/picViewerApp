//! Shared interactive-control core.
//!
//! Two visual languages coexist: the compact platform-style controls of the
//! smaller dialogs (`ui::widgets`) and the rounded card controls of the
//! Settings dialog (`dialogs::options::controls`). The push button lives here
//! once: [`ButtonStyle`] selects the metrics and palette tokens while the
//! disabled handling, click wiring and accessibility attributes are shared.
//!
//! Keyboard focus (Tab stop + focus-ring modality) belongs to the card style;
//! compact buttons keep their existing mouse-driven markup without an extra
//! focus-ring wrapper, so their layout is unchanged.

use gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, MouseButton, MouseDownEvent, SharedString, Window,
    div, prelude::*, px, rgb,
};

use crate::theme::{MATERIAL_ICONS, Palette};

use super::focus::{
    focus_visible, keyed_focus, mark_pointer_nav, opaque, ring_color, track_tab_span,
};

/// Button emphasis inside the Settings card dialog.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    /// Borderless button for low-emphasis actions on the bottom bar.
    Ghost,
}

/// Which visual language a button uses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonStyle {
    /// Compact platform-style push button (other dialogs, guide and error
    /// pages).
    Compact { primary: bool },
    /// Rounded Settings dialog pill.
    Card(ButtonKind),
}

/// Dismissal opacity for compact controls, matching the check box and spin box.
const COMPACT_DISABLED_OPACITY: f32 = 0.55;
/// Dismissal opacity for Settings card buttons.
const CARD_DISABLED_OPACITY: f32 = 0.45;

pub fn icon(glyph: &'static str, size: f32, color: u32) -> AnyElement {
    div()
        .font_family(MATERIAL_ICONS)
        .text_size(px(size))
        .text_color(rgb(color))
        .child(glyph)
        .into_any_element()
}

/// A push button in either visual language.
///
/// `Card` buttons are focusable like every other Settings control: an accent
/// ring surrounds the pill, Tab reaches them and Enter/Space press them
/// through GPUI's keyboard click synthesis; they need `window` for the keyed
/// focus handle. `Compact` buttons keep the existing mouse-driven behavior and
/// ignore `window`.
#[allow(clippy::too_many_arguments)]
pub fn button<T: 'static>(
    cx: &mut Context<T>,
    window: Option<&mut Window>,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: ButtonStyle,
    enabled: bool,
    palette: Palette,
    on_click: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let id: ElementId = id.into();
    let label: SharedString = label.into();
    match style {
        ButtonStyle::Compact { primary } => {
            // Compact buttons stay mouse-driven and need no window state.
            let _ = window;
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
                .child(crate::i18n::t(&label));

            if enabled {
                element = element
                    .cursor_pointer()
                    .hover(move |style| style.bg(rgb(hover_background)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        on_click(this, window, cx);
                    }));
            } else {
                element = element.opacity(COMPACT_DISABLED_OPACITY);
            }
            element.into_any_element()
        }
        ButtonStyle::Card(kind) => {
            let window = window.expect("card buttons need the window for keyed focus");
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
                    gpui_kit::FontWeight::SEMIBOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(rgb(text_color))
                .child(crate::i18n::t(&label));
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
                element = element.opacity(CARD_DISABLED_OPACITY);
            }
            element.into_any_element()
        }
    }
}
