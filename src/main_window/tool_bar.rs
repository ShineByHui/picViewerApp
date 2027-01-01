//! Picview-style floating quick action bar along the bottom of the viewer:
//! zoom buttons around a live percent, the folder position between step
//! buttons, then transform / delete / sidebar / info shortcuts and a "more"
//! menu. Picview's crop and contact sheet buttons are omitted — this app has
//! no such features; its filmstrip button is the sidebar toggle.

use gpui_kit::{
    AnyElement, AppContext, Context, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent,
    ScrollEvent, SharedString, Window, div, px, rgb,
};

use super::{
    InteractiveElement, IntoElement, MainWindow, OverlayInsets, ParentElement, RenderSettings,
    StatefulInteractiveElement, Styled,
};
use crate::actions::{
    Crop, Mirror, MoveToTrash, NextFile, PreviousFile, ResetZoom, RotateRight, ShowFileInfo,
    ToggleSidebar, ZoomIn, ZoomOut,
};
use crate::theme::lucide;
use crate::theme::overlay::{ACCENT, BAR_BG, DISABLED_COLOR, HOVER_TINT, LABEL_COLOR, SEPARATOR};
use crate::ui::numeric::{NumericKey, clipboard_number};
use crate::{app_state, viewport};

pub(super) const BAR_HEIGHT: f32 = 40.;
pub(super) const BAR_MARGIN: f32 = 12.;
const BUTTON_SIZE: f32 = 30.;
const ICON_SIZE: f32 = 16.;

impl MainWindow {
    /// Flip the persisted quick-bar preference and repaint every main window.
    /// Shares the View menu item with the Settings toggle.
    pub(super) fn toggle_quick_bar(&mut self, cx: &mut Context<Self>) {
        {
            let state = cx.global_mut::<app_state::AppState>();
            let enabled = !state.settings().quick_bar_enabled;
            state.settings_mut().quick_bar_enabled = enabled;
            state.save();
        }
        cx.notify();
        // Same deferral as toggle_sidebar: refresh_menus reads every main
        // window entity, which would double-lease self inside this callback.
        cx.defer(|cx| {
            crate::windows::refresh_menus(cx);
            let windows = cx
                .global::<app_state::AppState>()
                .windows
                .main_windows
                .clone();
            for view in windows {
                view.update(cx, |_, cx| cx.notify());
            }
        });
    }

    /// The bottom quick action bar, or None without an image / when disabled.
    pub(super) fn render_tool_bar(
        &mut self,
        settings: &RenderSettings,
        overlay: &OverlayInsets,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // Clicking elsewhere moves focus away; drop a half-typed percentage so
        // the bar keeps showing the zoom that is actually applied.
        if self.zoom_edit.is_editing() && !self.zoom_edit.focus_handle().is_focused(window) {
            self.zoom_edit.cancel();
        }
        if !settings.quick_bar_enabled || !self.commands.has_image {
            return None;
        }
        // The bar centres between the side panels and drops secondary groups
        // instead of overlapping them when the window gets narrow.
        let available =
            window.viewport_size().width.as_f32() - overlay.left - overlay.right - BAR_MARGIN * 2.0;
        let visible = quick_bar_visibility(available);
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

        let mut bar = div()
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
            .child(self.render_zoom_percent(percent, cx))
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
            ));
        if visible.navigation {
            bar = bar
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
                ));
        }
        if visible.transform {
            bar = bar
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
                ));
        }
        bar = bar.child(tool_button(
            "tool-delete",
            "Move to Trash",
            lucide::TRASH,
            file,
            |window, cx| {
                window.dispatch_action(Box::new(MoveToTrash), cx);
            },
        ));
        if visible.crop {
            bar = bar.child(tool_button(
                "tool-crop",
                "Crop",
                lucide::CROP,
                true,
                |window, cx| {
                    window.dispatch_action(Box::new(Crop), cx);
                },
            ));
        }
        bar = bar.child(
            div()
                .w(px(1.))
                .h(px(18.))
                .mx(px(6.))
                .bg(gpui_kit::rgba(SEPARATOR)),
        );
        if visible.sidebar {
            bar = bar.child(sidebar_toggle_button(settings.sidebar_enabled));
        }
        bar = bar.child(info_toggle_button(self.inspector.open)).child(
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
                .left(px(overlay.left + BAR_MARGIN))
                .right(px(overlay.right + BAR_MARGIN))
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

    /// The zoom percentage: a label that turns into a numeric field on click.
    /// Enter commits, Escape restores the current value.
    fn render_zoom_percent(&self, percent: i32, cx: &mut Context<Self>) -> AnyElement {
        let focus = self.zoom_edit.focus_handle().clone();
        let editing = self.zoom_edit.is_editing();
        let text = self.zoom_edit.display(format!("{percent}"));
        let caret = self.zoom_edit.caret();
        let select_all = self.zoom_edit.select_all();

        let mut field = div()
            .id("tool-zoom-percent")
            .role(gpui_kit::Role::Button)
            .aria_label(crate::i18n::t("Zoom Percentage"))
            .min_w(px(48.))
            .h(px(24.))
            .px(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .font_weight(gpui_kit::FontWeight::BOLD)
            .text_color(rgb(LABEL_COLOR))
            .track_focus(&focus)
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let percent = this
                        .viewport
                        .view
                        .zoom_percent(window.scale_factor())
                        .round() as i32;
                    this.zoom_edit.begin(format!("{percent}"), None);
                    window.focus(this.zoom_edit.focus_handle(), cx);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.zoom_percent_key(event, window, cx);
            }));
        if !editing {
            field = field.hover(|style| style.bg(gpui_kit::rgba((LABEL_COLOR << 8) | HOVER_TINT)));
        }
        match caret {
            Some(_) if select_all => {
                field = field
                    .child(
                        div()
                            .rounded(px(2.))
                            .bg(gpui_kit::rgba((ACCENT << 8) | 0xFF))
                            .text_color(rgb(0xFFFFFF))
                            .child(text),
                    )
                    .child("%".to_string());
            }
            Some(pos) => {
                let (head, tail) = text.split_at(pos.min(text.len()));
                if !head.is_empty() {
                    field = field.child(head.to_string());
                }
                field = field.child(div().w(px(1.5)).h(px(14.)).bg(rgb(LABEL_COLOR)));
                if !tail.is_empty() {
                    field = field.child(tail.to_string());
                }
                field = field.child("%".to_string());
            }
            None => field = field.child(format!("{percent}%")),
        }
        field.into_any_element()
    }

    fn zoom_percent_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.zoom_percent_keystroke(&event.keystroke, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Handle a keystroke while the zoom percentage field is editing.
    ///
    /// Global viewer bindings resolve before the field's key-down listener, so
    /// the app-level keystroke interceptor routes keys here first. Returns
    /// whether the key belonged to the field.
    pub(crate) fn handle_zoom_edit_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.zoom_edit.is_editing() {
            return false;
        }
        self.zoom_percent_keystroke(keystroke, window, cx)
    }

    fn zoom_percent_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.zoom_edit.key_keystroke(keystroke) {
            NumericKey::Ignored => {
                // Unmodified printable keys are typing noise to the numeric
                // field; consume them so viewer shortcuts (r, o, f, p…) do not
                // fire behind the editor. Global chords still pass through.
                let modifiers = &keystroke.modifiers;
                !(modifiers.platform || modifiers.control || modifiers.alt)
                    && keystroke.key_char.is_some()
            }
            NumericKey::Edited => {
                cx.notify();
                true
            }
            NumericKey::Commit => {
                self.commit_zoom_percent(window, cx);
                true
            }
            NumericKey::Cancel => {
                self.zoom_edit.cancel();
                window.focus(&self.focus_handle, cx);
                cx.notify();
                true
            }
            NumericKey::StepUp => {
                self.step_zoom_percent(1, window, cx);
                true
            }
            NumericKey::StepDown => {
                self.step_zoom_percent(-1, window, cx);
                true
            }
            NumericKey::Paste => {
                if let Some(text) = clipboard_number(cx) {
                    self.zoom_edit.paste(&text);
                    cx.notify();
                }
                true
            }
        }
    }

    fn commit_zoom_percent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.zoom_edit.is_editing() {
            return;
        }
        if let Some(percent) = self.zoom_edit.parse() {
            let target = viewport::scale_for_percent(percent as f32, window.scale_factor());
            self.animate_zoom_to_scale(target, window, cx);
        }
        let actual = self
            .viewport
            .view
            .zoom_percent(window.scale_factor())
            .round() as i32;
        self.zoom_edit.finish(format!("{actual}"));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn step_zoom_percent(&mut self, direction: i32, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32;
        let current = self.viewport.view.zoom_percent(window.scale_factor());
        let target = viewport::scale_for_percent(
            (current + direction as f32 * step).max(1.0),
            window.scale_factor(),
        );
        self.animate_zoom_to_scale(target, window, cx);
        let actual = self
            .viewport
            .view
            .zoom_percent(window.scale_factor())
            .round() as i32;
        self.zoom_edit.show(format!("{actual}"));
        cx.notify();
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
                .text_color(rgb(if active { ACCENT } else { LABEL_COLOR })),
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
                .text_color(rgb(if active { ACCENT } else { LABEL_COLOR })),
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

/// Optional control groups of the quick bar. Zoom, delete, info and "more"
/// always stay; a hidden group remains reachable from the context menu and its
/// shortcut, so a narrow window loses no functionality.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct QuickBarVisibility {
    pub navigation: bool,
    pub transform: bool,
    pub crop: bool,
    pub sidebar: bool,
}

/// Width of the fully populated bar, including its own padding.
const BAR_CONTENT_WIDTH: f32 = 530.0;
const NAVIGATION_WIDTH: f32 = 104.0;
const TRANSFORM_WIDTH: f32 = 62.0;
const CROP_WIDTH: f32 = 32.0;
const SIDEBAR_TOGGLE_WIDTH: f32 = 32.0;

/// Which groups still fit. Groups are shed in order of how easily their action
/// can be reached elsewhere (context menu, shortcut, View menu).
pub(super) fn quick_bar_visibility(available: f32) -> QuickBarVisibility {
    let mut visible = QuickBarVisibility {
        navigation: true,
        transform: true,
        crop: true,
        sidebar: true,
    };
    let mut width = BAR_CONTENT_WIDTH;
    if width > available {
        visible.transform = false;
        width -= TRANSFORM_WIDTH;
    }
    if width > available {
        visible.crop = false;
        width -= CROP_WIDTH;
    }
    if width > available {
        visible.sidebar = false;
        width -= SIDEBAR_TOGGLE_WIDTH;
    }
    if width > available {
        visible.navigation = false;
        width -= NAVIGATION_WIDTH;
    }
    debug_assert!(width > 0.0, "the bar keeps a positive core width");
    visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_windows_keep_every_group() {
        let visible = quick_bar_visibility(600.0);
        assert!(visible.navigation && visible.transform && visible.crop && visible.sidebar);
        // Exactly the content width still fits.
        assert!(quick_bar_visibility(BAR_CONTENT_WIDTH).transform);
    }

    #[test]
    fn narrow_windows_shed_secondary_groups_in_order() {
        let medium = quick_bar_visibility(500.0);
        assert!(!medium.transform);
        assert!(medium.crop && medium.sidebar && medium.navigation);

        let narrow = quick_bar_visibility(420.0);
        assert!(!narrow.transform && !narrow.crop && !narrow.sidebar);
        assert!(narrow.navigation);

        let tiny = quick_bar_visibility(310.0);
        assert!(!tiny.navigation);
    }
}
