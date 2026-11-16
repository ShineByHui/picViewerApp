//! Picview-style floating quick action bar along the bottom of the viewer:
//! zoom buttons around a live percent, the folder position between step
//! buttons, then transform / delete / sidebar / info shortcuts and a "more"
//! menu. Picview's crop and contact sheet buttons are omitted — this app has
//! no such features; its filmstrip button is the sidebar toggle.

use super::*;
use crate::theme::lucide;

const BAR_HEIGHT: f32 = 40.;
const BAR_MARGIN: f32 = 12.;
const BUTTON_SIZE: f32 = 30.;
const ICON_SIZE: f32 = 16.;
/// Charcoal float, close to Picview's bar over the image.
const BAR_BG: u32 = 0x1C1C1EE6;
const HOVER_TINT: u32 = 0x24;
const SEPARATOR: u32 = 0xFFFFFF33;
const LABEL_COLOR: u32 = 0xFFFFFF;
const DISABLED_COLOR: u32 = 0x8A8A8F;
/// Picview lights the sidebar toggle cyan-blue while the strip is visible.
const SIDEBAR_ACTIVE: u32 = 0x29B3E7;

impl MainWindow {
    /// The bottom quick action bar, or None without an image / when disabled.
    pub(super) fn render_tool_bar(
        &self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !settings.quick_bar_enabled || !self.commands.has_image {
            return None;
        }
        let percent = self
            .viewport
            .view
            .zoom_percent(window.scale_factor())
            .round() as i32;
        let (position, count) = self
            .session
            .folder
            .as_ref()
            .map(|folder| (folder.index() + 1, folder.len()))
            .unwrap_or((1, 1));
        let folder = self.commands.has_folder;
        let file = self.commands.has_file;

        let bar = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .h(px(BAR_HEIGHT))
            .rounded(px(10.))
            .bg(gpui_kit::rgba(BAR_BG))
            .child(tool_button(
                "tool-zoom-out",
                "Zoom Out",
                lucide::ZOOM_OUT,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(ZoomOut), cx);
                },
            ))
            .child(tool_label(format!("{percent}%"), 44.))
            .child(tool_button(
                "tool-zoom-in",
                "Zoom In",
                lucide::ZOOM_IN,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(ZoomIn), cx);
                },
            ))
            .child(tool_button(
                "tool-fit",
                "Reset Zoom",
                lucide::FIT,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(ResetZoom), cx);
                },
            ))
            .child(div().w(px(6.)))
            .child(tool_button(
                "tool-previous",
                "Previous File",
                lucide::PREV,
                folder,
                |window, cx| {
                    window.dispatch_action(Box::new(PreviousFile), cx);
                },
            ))
            .child(tool_label(format!("{position}/{count}"), 44.))
            .child(tool_button(
                "tool-next",
                "Next File",
                lucide::NEXT,
                folder,
                |window, cx| {
                    window.dispatch_action(Box::new(NextFile), cx);
                },
            ))
            .child(div().w(px(6.)))
            .child(tool_button(
                "tool-rotate",
                "Rotate Right",
                lucide::ROTATE,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(RotateRight), cx);
                },
            ))
            .child(tool_button(
                "tool-mirror",
                "Mirror",
                lucide::MIRROR,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(Mirror), cx);
                },
            ))
            .child(tool_button(
                "tool-delete",
                "Move to Trash",
                lucide::TRASH,
                file,
                |window, cx| {
                    window.dispatch_action(Box::new(MoveToTrash), cx);
                },
            ))
            .child(tool_button(
                "tool-crop",
                "Crop",
                lucide::CROP,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(Crop), cx);
                },
            ))
            .child(
                div()
                    .w(px(1.))
                    .h(px(18.))
                    .mx(px(6.))
                    .bg(gpui_kit::rgba(SEPARATOR)),
            )
            .child(sidebar_toggle_button(settings.sidebar_enabled))
            .child(info_toggle_button(self.inspector.open))
            .child(
                div()
                    .id("tool-more")
                    .role(gpui_kit::Role::Button)
                    .aria_label(crate::i18n::t("More"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(BUTTON_SIZE))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.bg(gpui_kit::rgba((LABEL_COLOR << 8) | HOVER_TINT)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            // The menu snaps to the window, so anchoring at
                            // the bar flips it upwards near the bottom edge.
                            this.open_context_menu_at(event.position, cx);
                        }),
                    )
                    .child(
                        gpui_kit::svg()
                            .data(lucide::MORE.as_bytes())
                            .size(px(ICON_SIZE))
                            .text_color(rgb(LABEL_COLOR)),
                    ),
            );

        Some(
            div()
                .absolute()
                .bottom(px(BAR_MARGIN))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                // Clicks and wheel on the bar must not pan or zoom the image
                // underneath it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                    cx.stop_propagation();
                }))
                .child(bar)
                .into_any_element(),
        )
    }
}

fn tool_button(
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    enabled: bool,
    on_press: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let label: SharedString = crate::i18n::t(label);
    let tooltip_label = label.clone();
    let mut button = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| {
            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(BUTTON_SIZE))
        .rounded(px(6.));
    if enabled {
        button = button
            .hover(|style| style.bg(gpui_kit::rgba((LABEL_COLOR << 8) | HOVER_TINT)))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_press(window, cx);
            });
    }
    button
        .child(
            gpui_kit::svg()
                .data(icon.as_bytes())
                .size(px(ICON_SIZE))
                .text_color(rgb(if enabled { LABEL_COLOR } else { DISABLED_COLOR })),
        )
        .into_any_element()
}

/// The sidebar toggle: same footprint as the other tool buttons, but the
/// icon stays lit cyan-blue while the strip is visible (Picview's behaviour).
fn sidebar_toggle_button(active: bool) -> AnyElement {
    let label: SharedString = crate::i18n::t("Sidebar");
    let tooltip_label = label.clone();
    div()
        .id("tool-sidebar")
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| {
            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(BUTTON_SIZE))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(gpui_kit::rgba((LABEL_COLOR << 8) | HOVER_TINT)))
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(ToggleSidebar), cx);
        })
        .child(
            gpui_kit::svg()
                .data(lucide::PANEL_LEFT.as_bytes())
                .size(px(ICON_SIZE))
                .text_color(rgb(if active { SIDEBAR_ACTIVE } else { LABEL_COLOR })),
        )
        .into_any_element()
}

/// The inspector toggle: lit cyan-blue while the metadata panel is visible,
/// matching Picview's ⓘ button.
fn info_toggle_button(active: bool) -> AnyElement {
    let label: SharedString = crate::i18n::t("Show File Info");
    let tooltip_label = label.clone();
    div()
        .id("tool-info")
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .tooltip(move |_, cx| {
            cx.new(|_| crate::ui::title_bar::ControlTooltip {
                text: tooltip_label.clone(),
            })
            .into()
        })
        .flex()
        .items_center()
        .justify_center()
        .size(px(BUTTON_SIZE))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(gpui_kit::rgba((LABEL_COLOR << 8) | HOVER_TINT)))
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            window.dispatch_action(Box::new(ShowFileInfo), cx);
        })
        .child(
            gpui_kit::svg()
                .data(lucide::INFO.as_bytes())
                .size(px(ICON_SIZE))
                .text_color(rgb(if active { SIDEBAR_ACTIVE } else { LABEL_COLOR })),
        )
        .into_any_element()
}

fn tool_label(text: String, min_width: f32) -> AnyElement {
    div()
        .min_w(px(min_width))
        .flex()
        .justify_center()
        .text_size(px(13.))
        .font_weight(gpui_kit::FontWeight::BOLD)
        .text_color(rgb(LABEL_COLOR))
        .child(text)
        .into_any_element()
}
