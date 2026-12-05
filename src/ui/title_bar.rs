//! Self-drawn title bars.
//!
//! Linux: both sessions use this strip, so the interface is the same whether
//! the app runs natively on Wayland or as an X11 client.
//!
//! - Wayland compositors draw no decorations and GPUI does not implement
//!   client-side decorations, so windows would otherwise have no title bar and
//!   could not be moved or resized.
//! - X11 clients could take the window manager's title bar, but then the
//!   slideshow and always-on-top buttons would disappear — and X11 is the one
//!   session where always-on-top actually works (EWMH `_NET_WM_STATE_ABOVE`).
//!   The window therefore asks for client-side decorations there too. GPUI
//!   sets `_MOTIF_WM_HINTS` and falls back to server-side decorations when the
//!   session has no compositor, in which case this bar simply stays hidden.
//!
//! The strip carries the title, the action buttons, the window controls and
//! the drag area, plus the invisible edge handles used to resize the window.
//! Windows keeps its native decorations.
//!
//! macOS: the main window draws its own bar as well, so it can carry action
//! buttons (slideshow, always on top) at the trailing end like Picview. GPUI
//! hides native titlebar accessory views, so the buttons cannot be AppKit
//! views; instead the window is created with a transparent full-size-content
//! titlebar (`main_titlebar_options`) and app-owned dragging
//! (`main_owns_drag`), keeping only the native traffic lights. Dialogs keep
//! their native title bars.

use gpui_kit::{
    AnyElement, App, CursorStyle, Decorations, MouseButton, MouseDownEvent, ResizeEdge,
    SharedString, TitlebarOptions, Window, WindowDecorations, div, point, prelude::*, px, rgb,
};

use crate::platform::TitlebarDoubleClick;
use crate::theme::{Palette, icons, lucide};

/// Height of the self-drawn title bar strip on Linux.
pub const HEIGHT: f32 = 36.;
/// macOS title bar height, matching the native traffic-light container.
const MAC_HEIGHT: f32 = 28.;
/// Left inset that clears the native traffic lights on macOS.
const MAC_TRAFFIC_LIGHT_INSET: f32 = 76.;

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

/// Trailing action buttons of the main window bar.
const ACTION_SIZE: f32 = 26.;
const ACTION_ICON: f32 = 16.;
const ACTION_GAP: f32 = 4.;
const ACTION_ACTIVE_TINT: u32 = 0x2E;
const ACTION_ACTIVE_HOVER_TINT: u32 = 0x40;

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

/// State of the main window bar's action buttons.
#[derive(Clone, Copy)]
pub struct MainActions {
    pub slideshow_active: bool,
    pub slideshow_enabled: bool,
    pub pin_active: bool,
}

/// Whether this platform draws its own title bar.
///
/// Linux: both Wayland and X11 sessions. The X11 session used to keep the
/// window manager's title bar, which also removed the slideshow/always-on-top
/// buttons — a net loss, since X11 is where always-on-top works.
/// macOS and Windows: native title bars, so nothing is drawn here.
pub fn enabled() -> bool {
    needs_title_bar(cfg!(target_os = "linux"))
}

fn needs_title_bar(linux: bool) -> bool {
    linux
}

/// Whether the main window draws its own bar: macOS always (the native
/// titlebar is transparent), Linux whenever the session accepted client-side
/// decorations. Hidden while full screen or when the user hides the titlebar.
pub fn main_visible(window: &Window, hide_titlebar: bool) -> bool {
    !hide_titlebar && !window.is_fullscreen() && (cfg!(target_os = "macos") || visible(window))
}

/// Vertical space the main window bar takes away from the content.
pub fn main_inset(window: &Window, hide_titlebar: bool) -> f32 {
    if main_visible(window, hide_titlebar) {
        if cfg!(target_os = "macos") {
            MAC_HEIGHT
        } else {
            HEIGHT
        }
    } else {
        0.
    }
}

/// Titlebar options for the main window. On macOS the native titlebar turns
/// transparent and the content extends beneath it so the self-drawn bar can
/// carry the action buttons; other platforms keep the native titlebar.
pub fn main_titlebar_options() -> TitlebarOptions {
    let macos = cfg!(target_os = "macos");
    TitlebarOptions {
        title: Some(crate::theme::APP_DISPLAY_NAME.into()),
        appears_transparent: macos,
        traffic_light_position: macos.then_some(point(px(12.), px(8.))),
    }
}

/// Whether the main window moves itself via `start_window_move` instead of
/// letting AppKit drag from the native titlebar (macOS only).
pub fn main_owns_drag() -> bool {
    cfg!(target_os = "macos")
}

/// Whether the bar floats over the full-bleed image with a semi-transparent
/// tint (macOS only): the image colours show through the bar while the canvas
/// keeps its opaque background.
pub fn glass_enabled(window: &Window, hide_titlebar: bool) -> bool {
    cfg!(target_os = "macos") && main_visible(window, hide_titlebar)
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

/// Build a dialog title bar strip. The active window tints the bar; inactive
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
    let background = if window.is_window_active() {
        palette.header_bg
    } else {
        background
    };

    let control_row = div()
        .flex()
        .flex_none()
        .items_center()
        .h_full()
        .gap(px(CONTROL_GAP))
        .pr(px(CONTROL_END_INSET));
    let control_row = window_controls(control_row, window, palette, controls, on_close);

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
        .child(drag_area(
            title.into(),
            palette,
            12.,
            controls.maximize,
            |_, _, _| {},
        ))
        .child(control_row)
        .into_any_element()
}

/// Build the main window bar: title, the slideshow/pin action buttons at the
/// trailing end, and (everywhere but macOS) the window controls. macOS keeps
/// the native traffic lights at the leading end instead.
#[allow(clippy::too_many_arguments)]
pub fn render_main(
    window: &Window,
    title: impl Into<SharedString>,
    palette: Palette,
    background: u32,
    glass_alpha: u32,
    actions: MainActions,
    on_slideshow: impl Fn(&mut Window, &mut App) + 'static,
    on_pin: impl Fn(&mut Window, &mut App) + 'static,
    on_title_menu: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let macos = cfg!(target_os = "macos");
    let height = if macos { MAC_HEIGHT } else { HEIGHT };
    let tint = if window.is_window_active() {
        palette.header_bg
    } else {
        background
    };
    // The glass tint stays semi-transparent so the image shows through;
    // elsewhere the bar is a plain opaque surface.
    let bar_bg = if macos {
        // "Reduce transparency" / "Increase contrast" wins over the glass tint:
        // the bar becomes an opaque surface of the same colour.
        let alpha = if crate::platform::current().prefers_opaque_surfaces() {
            255
        } else {
            glass_alpha
        };
        gpui_kit::rgba((tint << 8) | alpha)
    } else {
        rgb(tint)
    };

    let (slideshow_label, slideshow_glyph) = if actions.slideshow_active {
        ("Stop Slideshow", lucide::SQUARE)
    } else {
        ("Start Slideshow", lucide::PLAY)
    };
    let action_row = div()
        .flex()
        .flex_none()
        .items_center()
        .h_full()
        .gap(px(ACTION_GAP))
        .pr(px(if macos { ACTION_SIZE / 2. } else { ACTION_GAP }))
        .child(action_button(
            "title-bar-slideshow",
            slideshow_label,
            slideshow_glyph,
            actions.slideshow_enabled,
            actions.slideshow_active,
            palette,
            on_slideshow,
        ))
        .child(action_button(
            "title-bar-pin",
            "Always on Top",
            lucide::PIN,
            true,
            actions.pin_active,
            palette,
            on_pin,
        ));

    let mut bar = div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(height))
        .bg(bar_bg)
        .border_b(px(1.))
        .border_color(rgb(palette.separator))
        .child(drag_area(
            title.into(),
            palette,
            if macos { MAC_TRAFFIC_LIGHT_INSET } else { 12. },
            true,
            on_title_menu,
        ))
        .child(action_row);
    if !macos {
        let control_row = div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .gap(px(CONTROL_GAP))
            .pr(px(CONTROL_END_INSET));
        bar = bar.child(window_controls(
            control_row,
            window,
            palette,
            MAIN_CONTROLS,
            on_close,
        ));
    }
    bar.into_any_element()
}

/// The drag-to-move strip carrying the title. Double-click zooms when the
/// window is resizable; secondary-click runs `on_title_menu` (path actions on
/// the macOS main window), right-click opens the window menu.
fn drag_area(
    title: SharedString,
    palette: Palette,
    left_pad: f32,
    allow_zoom: bool,
    on_title_menu: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .flex_1()
        .h_full()
        .min_w(px(0.))
        .pl(px(left_pad))
        .overflow_hidden()
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window, cx| {
                // Keep the click away from the viewer, whose double-click
                // toggles full screen.
                cx.stop_propagation();
                if event.click_count == 2 {
                    // Non-resizable dialogs ignore the title-bar gesture.
                    if allow_zoom {
                        match crate::platform::current().titlebar_double_click() {
                            TitlebarDoubleClick::Nothing => {}
                            TitlebarDoubleClick::Minimize => window.minimize_window(),
                            TitlebarDoubleClick::Zoom => window.zoom_window(),
                        }
                    }
                } else if event.modifiers.secondary(cx) {
                    // Native macOS apps show the represented document here;
                    // the self-drawn bar has no proxy icon to click.
                    on_title_menu(event, window, cx);
                } else {
                    window.start_window_move();
                }
            },
        )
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
        )
}

/// Minimize/maximize/close circles for bars that own their window controls.
fn window_controls(
    mut row: gpui_kit::Div,
    window: &Window,
    palette: Palette,
    controls: Controls,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::Div {
    if controls.minimize {
        row = row.child(control_button(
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
        row = row.child(control_button(
            "title-bar-zoom",
            label,
            glyph,
            palette,
            |window, _cx| window.zoom_window(),
        ));
    }
    row.child(control_button(
        "title-bar-close",
        "Close",
        icons::CLOSE,
        palette,
        on_close,
    ))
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
    let label: SharedString = crate::i18n::t(label);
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

/// A rounded-square action button. Active state (slideshow running, window
/// pinned) tints the button with the accent colour so it reads at a glance.
/// The icon is an inline Lucide SVG, tinted through GPUI's alpha-mask path.
fn action_button(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    enabled: bool,
    active: bool,
    palette: Palette,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let idle = if active {
        gpui_kit::rgba((palette.accent << 8) | ACTION_ACTIVE_TINT)
    } else {
        gpui_kit::rgba(0x00000000)
    };
    let hover = if active {
        gpui_kit::rgba((palette.accent << 8) | ACTION_ACTIVE_HOVER_TINT)
    } else {
        gpui_kit::rgba((palette.text << 8) | CONTROL_TINT)
    };
    let icon_color = if !enabled {
        palette.disabled_text
    } else if active {
        palette.accent
    } else {
        palette.text
    };
    let label: SharedString = crate::i18n::t(label);
    let tooltip_label = label.clone();
    let mut button = div()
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
        .size(px(ACTION_SIZE))
        .rounded(px(6.))
        .bg(idle);
    if enabled {
        button = button.hover(move |style| style.bg(hover)).on_mouse_down(
            MouseButton::Left,
            move |_event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_press(window, cx);
            },
        );
    }
    button
        .child(
            gpui_kit::svg()
                .data(icon.as_bytes())
                .size(px(ACTION_ICON))
                .text_color(rgb(icon_color)),
        )
        .into_any_element()
}

/// Tooltip body for the window controls and the quick action bar.
pub(crate) struct ControlTooltip {
    pub(crate) text: SharedString,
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
        edge_handle(
            "title-bar-resize-top",
            ResizeEdge::Top,
            CursorStyle::ResizeUpDown,
        )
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
    fn title_bar_is_a_linux_choice() {
        assert!(needs_title_bar(true));
        assert!(!needs_title_bar(false));
    }
}
