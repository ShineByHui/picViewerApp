//! Client-side title bar for Wayland sessions.
//!
//! GPUI asks the compositor for server-side decorations, but GNOME never draws
//! them and GPUI does not implement client-side decorations either, so windows
//! opened on a Wayland session have no title bar and cannot be moved or
//! resized. This module draws that strip (title, window controls, drag area)
//! and the invisible edge handles used to resize the window. X11, Windows and
//! macOS keep their native decorations.

use gpui_kit::{
    AnyElement, App, CursorStyle, Decorations, MouseButton, MouseDownEvent, ResizeEdge,
    SharedString, Window, WindowDecorations, div, prelude::*, px, rgb,
};

use crate::theme::{Palette, icons};

/// Height of the title bar strip.
pub const HEIGHT: f32 = 36.;

/// Width of the invisible resize handles along the window edges.
const RESIZE_EDGE: f32 = 5.;

/// Firefox-style window control: a 24px circle with a 16px line icon, 13px
/// between circles and 10px from the window edge.
const CONTROL_SIZE: f32 = 24.;
const CONTROL_ICON: f32 = 16.;
const CONTROL_GAP: f32 = 13.;
const CONTROL_END_INSET: f32 = 10.;
/// The circles are tinted with the text color: 10% at rest, 15% on hover.
const CONTROL_TINT: u32 = 0x1A;
const CONTROL_HOVER_TINT: u32 = 0x26;

/// Which window-control buttons a title bar shows.
#[derive(Clone, Copy)]
pub struct Controls {
    pub minimize: bool,
    pub maximize: bool,
}

/// The main window can be minimized, maximized and closed.
pub const MAIN_CONTROLS: Controls = Controls {
    minimize: true,
    maximize: true,
};

/// Dialogs are neither minimizable nor resizable, so they only get a close
/// button, matching what a desktop environment would draw for them.
pub const DIALOG_CONTROLS: Controls = Controls {
    minimize: false,
    maximize: false,
};

/// Whether windows need a self-drawn title bar.
pub fn enabled() -> bool {
    needs_title_bar(
        cfg!(target_os = "linux"),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
    )
}

fn needs_title_bar(linux: bool, wayland_display: Option<&std::ffi::OsStr>) -> bool {
    linux && wayland_display.is_some_and(|value| !value.is_empty())
}

/// Decorations to request when the window is created. Asking for client-side
/// decorations keeps compositors that would otherwise draw their own (KDE)
/// from adding a second title bar above ours.
pub fn decorations() -> Option<WindowDecorations> {
    enabled().then_some(WindowDecorations::Client)
}

/// Whether this particular window should draw the bar: only when the platform
/// reports client-side decorations, and never while full screen.
pub fn visible(window: &Window) -> bool {
    enabled()
        && !window.is_fullscreen()
        && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Vertical space the title bar takes away from the window content, or zero
/// while it is hidden.
pub fn inset(window: &Window) -> f32 {
    if visible(window) { HEIGHT } else { 0. }
}

/// Default close action for the title bar's close button.
pub fn close_window(window: &mut Window, _cx: &mut App) {
    crate::ui::window::hide_window(window);
}

/// Build the title bar strip. The active window tints the bar; inactive
/// windows keep `background`, i.e. the colour the bar had before it gained
/// focus, like Adwaita's backdrop header bars.
pub fn render(
    window: &Window,
    title: impl Into<SharedString>,
    palette: Palette,
    background: u32,
    controls: Controls,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let title: SharedString = title.into();
    let background = if window.is_window_active() {
        palette.header_bg
    } else {
        background
    };

    let drag_area = div()
        .flex()
        .items_center()
        .flex_1()
        .h_full()
        .min_w(px(0.))
        .pl(px(12.))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
            // Keep the click away from the viewer, whose double-click
            // toggles full screen.
            cx.stop_propagation();
            if event.click_count == 2 {
                // Non-resizable dialogs ignore the maximize gesture.
                if controls.maximize {
                    window.zoom_window();
                }
            } else {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            window.show_window_menu(event.position);
        })
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(rgb(palette.text))
                .whitespace_nowrap()
                .child(title),
        );

    let mut control_row = div()
        .flex()
        .flex_none()
        .items_center()
        .h_full()
        .gap(px(CONTROL_GAP))
        .pr(px(CONTROL_END_INSET));
    if controls.minimize {
        control_row = control_row.child(control_button(
            "title-bar-minimize",
            "Minimize",
            icons::MINIMIZE,
            palette,
            |window, _cx| window.minimize_window(),
        ));
    }
    if controls.maximize {
        let (label, glyph) = if window.is_maximized() {
            ("Restore", icons::RESTORE)
        } else {
            ("Maximize", icons::MAXIMIZE)
        };
        control_row = control_row.child(control_button(
            "title-bar-zoom",
            label,
            glyph,
            palette,
            |window, _cx| window.zoom_window(),
        ));
    }
    control_row = control_row.child(control_button(
        "title-bar-close",
        "Close",
        icons::CLOSE,
        palette,
        on_close,
    ));

    div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(HEIGHT))
        .bg(rgb(background))
        // A hairline on top of the colour step; the colour difference carries
        // most of the separation, like GNOME's header bar above content.
        .border_b(px(1.))
        .border_color(rgb(palette.separator))
        .child(drag_area)
        .child(control_row)
        .into_any_element()
}

fn control_button(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    palette: Palette,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let idle = gpui_kit::rgba((palette.text << 8) | CONTROL_TINT);
    let hover = gpui_kit::rgba((palette.text << 8) | CONTROL_HOVER_TINT);
    let label: SharedString = crate::i18n::t(label).into();
    let tooltip_label = label.clone();
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| {
            cx.new(|_| ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(CONTROL_SIZE))
        .rounded(px(CONTROL_SIZE / 2.))
        .bg(idle)
        .hover(move |style| style.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            move |_event: &MouseDownEvent, window, cx| {
                // Keep the click away from the drag area underneath.
                cx.stop_propagation();
                on_press(window, cx);
            },
        )
        .child(crate::ui::widgets::icon(glyph, CONTROL_ICON, palette.text))
        .into_any_element()
}

/// Tooltip body for the window controls.
struct ControlTooltip {
    text: SharedString,
}

impl gpui_kit::Render for ControlTooltip {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(rgb(0x2C2C2E))
            .text_size(px(11.))
            .text_color(rgb(0xF2F2F7))
            .whitespace_nowrap()
            .child(self.text.clone())
    }
}

/// Invisible handles along the window edges and corners. Without them a
/// borderless Wayland window cannot be resized at all.
pub fn resize_handles(window: &Window) -> Vec<AnyElement> {
    if !visible(window) {
        return Vec::new();
    }
    vec![
        edge_handle("title-bar-resize-top", ResizeEdge::Top, CursorStyle::ResizeUpDown)
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .h(px(RESIZE_EDGE)),
        edge_handle(
            "title-bar-resize-bottom",
            ResizeEdge::Bottom,
            CursorStyle::ResizeUpDown,
        )
        .bottom(px(0.))
        .left(px(0.))
        .right(px(0.))
        .h(px(RESIZE_EDGE)),
        edge_handle(
            "title-bar-resize-left",
            ResizeEdge::Left,
            CursorStyle::ResizeLeftRight,
        )
        .left(px(0.))
        .top(px(0.))
        .bottom(px(0.))
        .w(px(RESIZE_EDGE)),
        edge_handle(
            "title-bar-resize-right",
            ResizeEdge::Right,
            CursorStyle::ResizeLeftRight,
        )
        .right(px(0.))
        .top(px(0.))
        .bottom(px(0.))
        .w(px(RESIZE_EDGE)),
        edge_handle(
            "title-bar-resize-top-left",
            ResizeEdge::TopLeft,
            CursorStyle::ResizeUpLeftDownRight,
        )
        .top(px(0.))
        .left(px(0.))
        .size(px(RESIZE_EDGE * 2.)),
        edge_handle(
            "title-bar-resize-top-right",
            ResizeEdge::TopRight,
            CursorStyle::ResizeUpRightDownLeft,
        )
        .top(px(0.))
        .right(px(0.))
        .size(px(RESIZE_EDGE * 2.)),
        edge_handle(
            "title-bar-resize-bottom-left",
            ResizeEdge::BottomLeft,
            CursorStyle::ResizeUpRightDownLeft,
        )
        .bottom(px(0.))
        .left(px(0.))
        .size(px(RESIZE_EDGE * 2.)),
        edge_handle(
            "title-bar-resize-bottom-right",
            ResizeEdge::BottomRight,
            CursorStyle::ResizeUpLeftDownRight,
        )
        .bottom(px(0.))
        .right(px(0.))
        .size(px(RESIZE_EDGE * 2.)),
    ]
    .into_iter()
    .map(IntoElement::into_any_element)
    .collect()
}

fn edge_handle(
    id: &'static str,
    edge: ResizeEdge,
    cursor: CursorStyle,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div().id(id).absolute().cursor(cursor).on_mouse_down(
        MouseButton::Left,
        move |_event: &MouseDownEvent, window, cx| {
            // Do not let the press reach the viewer and start a pan.
            cx.stop_propagation();
            window.start_window_resize(edge);
        },
    )
}

/// Wrap a dialog's content below a title bar. Returns the content unchanged on
/// platforms that draw their own decorations.
pub fn wrap(
    window: &Window,
    content: AnyElement,
    title: impl Into<SharedString>,
    palette: Palette,
    background: u32,
    controls: Controls,
) -> AnyElement {
    wrap_with_close(
        window,
        content,
        title,
        palette,
        background,
        controls,
        close_window,
    )
}

/// Like [`wrap`], but lets the dialog run its own cleanup when the close
/// button is pressed (Settings has to restore key bindings).
pub fn wrap_with_close(
    window: &Window,
    content: AnyElement,
    title: impl Into<SharedString>,
    palette: Palette,
    background: u32,
    controls: Controls,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    if !visible(window) {
        return content;
    }
    div()
        .flex()
        .flex_col()
        .size_full()
        .child(render(
            window, title, palette, background, controls, on_close,
        ))
        .child(div().flex_1().min_h(px(0.)).child(content))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_bar_only_for_linux_wayland_sessions() {
        let wayland = std::ffi::OsStr::new("wayland-0");
        assert!(needs_title_bar(true, Some(wayland)));
        assert!(!needs_title_bar(false, Some(wayland)));
        assert!(!needs_title_bar(true, Some(std::ffi::OsStr::new(""))));
        assert!(!needs_title_bar(true, None));
    }
}
