//! Element tree for the main window.
//!
//! `MainWindow::render` first applies the frame's window-level side effects in
//! `sync_window_state`, then hands the resulting settings to `render_root`,
//! which only builds elements. Keeping the two apart makes the view easy to
//! read and leaves the platform calls in one place.

use super::drag_out::can_drag_out;

use super::{
    InteractiveElement, IntoElement, MainWindow, OverlayInsets, ParentElement, RenderSettings,
    Styled, StyledImage, menu_bar, perceived_brightness, viewer_size,
};
use crate::actions::{ToggleAlwaysOnTop, ToggleFullScreen, ToggleSlideshow};
use crate::errors::ImageErrorKind;
use crate::theme::Palette;
use crate::ui::menu;
use crate::ui::menu::{MenuClose, MenuHover, MenuSelect};
use gpui_kit::{
    AnyElement, Context, ExternalPaths, MouseButton, MouseDownEvent, ObjectFit, Window, div, img,
    px, rgb,
};
use std::rc::Rc;

/// One-shot diagnostics: whether the drag source was ever attached, so a
/// user reporting "dragging does nothing" only needs one run to see where it
/// stopped. Logged once per process to keep the debug stream readable.
static DRAG_ATTACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DRAG_SKIPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl MainWindow {
    /// One-line summary the error page shows for the current failure,
    /// including the network-guidance choice. The render path and the UI
    /// tests both call this, so they cannot drift apart.
    pub(super) fn error_summary(&self) -> Option<gpui_kit::SharedString> {
        let error = self.session.image_error.as_ref()?;
        Some(crate::ui::error_text::image_summary_for(
            error,
            self.session.load_on_network,
        ))
    }

    /// Build the viewer, status overlays, context menu and in-window menu bar.
    ///
    /// `settings` and `fullscreen` come from [`MainWindow::sync_window_state`],
    /// which has already applied the window-level side effects for this frame.
    pub(super) fn render_root(
        &mut self,
        settings: RenderSettings,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The color picker caches its readout for the copy keys; only a chip
        // painted in this frame may leave a reading behind.
        self.picker.begin_frame();
        let palette = Palette::for_window(window);
        let background = settings.background;
        let foreground = if perceived_brightness(background) > 0.5 {
            0x000000
        } else {
            0xFFFFFF
        };
        let painted_background = crate::theme::display_color(window, background);
        // In glass mode the bar floats over the full-bleed image with a
        // semi-transparent tint; the canvas keeps its opaque background.
        let glass = crate::ui::title_bar::glass_enabled(window, settings.hide_titlebar);
        let viewport_size = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        // One geometry source for every floating overlay: the quick bar centres
        // inside what the side panels leave, and the navigator clears the bar.
        // Compare mode gives the whole width to its two panes, so the side
        // panels step aside instead of covering the outer image edges.
        let compare_active = self.compare.active;
        let culling_active = self.culling.active;
        let sidebar_visible = !culling_active
            && self
                .sidebar
                .visible(settings.sidebar_enabled || compare_active);
        let inspector_visible = !culling_active
            && !compare_active
            && self.inspector.open
            && (self.session.file_path().is_some() || self.session.document.is_some());
        let quick_bar_visible =
            !culling_active && settings.quick_bar_enabled && self.commands.has_image;
        let overlay = OverlayInsets::for_window(
            sidebar_visible,
            if inspector_visible {
                self.inspector.right_inset()
            } else {
                0.0
            },
            quick_bar_visible,
        );
        let mut root = div()
            .id("main-window")
            .relative()
            .size_full()
            .bg(rgb(painted_background))
            .text_color(rgb(foreground))
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_viewer_left_down))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(Self::on_viewer_middle_down),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                cx.listener(Self::on_viewer_step_back),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui_kit::NavigationDirection::Forward),
                cx.listener(Self::on_viewer_step_forward),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_viewer_right_down))
            .on_mouse_move(cx.listener(Self::on_viewer_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_viewer_drag_end))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_viewer_drag_end))
            .on_scroll(cx.listener(Self::on_viewer_scroll))
            .on_pinch(cx.listener(Self::on_viewer_pinch))
            .on_drop(cx.listener(Self::on_viewer_drop))
            .on_drag_move::<ExternalPaths>(cx.listener(Self::on_external_drag_move))
            .on_file_drop_exit(cx.listener(Self::on_external_drag_exit))
            .on_key_down(cx.listener(Self::on_viewer_key_down))
            .on_action(cx.listener(|this, _: &ToggleFullScreen, window, cx| {
                this.toggle_full_screen(window, cx);
            }));

        root = Self::attach_actions(root, cx);

        // GNOME on Wayland refuses server-side decorations and GPUI draws no
        // client-side ones; macOS draws its own bar to carry the action
        // buttons. Both hide it while full screen or when the user hides the
        // titlebar.
        let title_bar_visible = crate::ui::title_bar::main_visible(window, settings.hide_titlebar);

        // qView shows its menu bar only while `menubarenabled` is set; when the
        // setting is switched off while a menu is open, drop it too.
        let menu_bar_visible = menu_bar::visible(settings.menu_bar_enabled);
        if !menu_bar_visible {
            self.chrome.menu_bar = None;
            // The prepaint listener only runs while the bar is drawn; drop the
            // stale label bounds so nobody anchors a dropdown to them.
            self.chrome.menu_bar_bounds.borrow_mut().clear();
        }

        let mut viewport = div()
            .id("viewer-viewport")
            .relative()
            .w_full()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden();

        let render =
            self.resample
                .current_render(self.session.document.as_ref(), &mut self.playback, cx);
        if let (Some(document), Some(render)) = (&self.session.document, render) {
            let image_width = document.meta.width as f32;
            let image_height = document.meta.height as f32;
            // Draw the sampled view, not the committed target: a running zoom
            // transition only changes what is painted, not the state every
            // other subsystem reads. Clamp the sample so an interpolated pan
            // never exposes background past an image edge.
            let mut displayed = self.viewport.effective_view();
            // Culling reserves the right-hand lists strip; fit/clamp/origin use
            // the image area left of it.
            let draw_area = if culling_active {
                self.view_area_from_full(
                    viewport_size.width.as_f32(),
                    viewport_size.height.as_f32(),
                )
            } else {
                viewport_size
            };
            displayed.clamp_pan(
                draw_area.width.as_f32(),
                draw_area.height.as_f32(),
                image_width,
                image_height,
            );
            let (display_width, display_height) = displayed.display_size(image_width, image_height);
            let (origin_x, origin_y) = displayed.origin(
                draw_area.width.as_f32(),
                draw_area.height.as_f32(),
                display_width,
                display_height,
            );
            // Compare mode replaces the single-image box with a two-image
            // scene sharing the same view transform. Until the reference has
            // decoded, the normal viewer is shown with a loading badge.
            let compare_scene = if self.compare.active {
                self.render_compare(
                    &settings,
                    viewport_size,
                    &displayed,
                    (image_width, image_height),
                    &render,
                    window,
                    cx,
                )
            } else {
                None
            };
            if let Some(scene) = compare_scene {
                viewport = viewport.child(scene);
            } else {
                let mut image_box = div()
                    // The id is what lets GPUI register the drag listener; without
                    // it `on_drag` would never fire.
                    .id("viewer-image-drag")
                    .absolute()
                    .left(px(origin_x))
                    .top(px(origin_y))
                    .w(px(display_width.max(1.0)))
                    .h(px(display_height.max(1.0)));
                // Dragging out is only offered while the whole image fits: when it
                // is zoomed in, dragging pans and must keep doing so.
                if can_drag_out(
                    display_width,
                    display_height,
                    viewport_size.width.as_f32(),
                    viewport_size.height.as_f32(),
                ) && self.session.file_path().is_some()
                {
                    if !DRAG_ATTACHED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        crate::log_debug!("drag source attached (first time this session)");
                    }
                    image_box = self.attach_image_drag(image_box);
                    // The drag preview is invisible, so without this a drag inside
                    // the window looks like nothing happened. A ring and a grabbing
                    // cursor appear for as long as an in-window drag is active; the
                    // platform takes over once the pointer leaves.
                    if cx.has_active_drag() {
                        image_box = image_box
                            .border_2()
                            .border_color(gpui_kit::rgba((palette.accent << 8) | 0xCC))
                            .cursor(gpui_kit::CursorStyle::ClosedHand);
                    }
                } else if !DRAG_SKIPPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    crate::log_debug!(
                        "drag source skipped: display {}x{} vs viewport {}x{}",
                        display_width,
                        display_height,
                        viewport_size.width.as_f32(),
                        viewport_size.height.as_f32()
                    );
                }
                viewport = viewport.child(
                    image_box.child(
                        img(render.clone())
                            .id("viewer-image")
                            .size_full()
                            .object_fit(ObjectFit::Fill),
                    ),
                );
                if !compare_active && !culling_active && !self.gallery.active {
                    if let Some(loupe) = self.render_loupe(
                        &render,
                        viewport_size,
                        (origin_x, origin_y),
                        (display_width, display_height),
                        &overlay,
                    ) {
                        viewport = viewport.child(loupe);
                    }
                    if let Some(picker) = self.render_picker(
                        viewport_size,
                        (origin_x, origin_y),
                        (display_width, display_height),
                        &overlay,
                        window,
                    ) {
                        viewport = viewport.child(picker);
                    }
                }
            }
        } else if let Some(error) = &self.session.image_error {
            let error_kind = error.kind();
            let can_reload = self.session.file_path().is_some();
            // The flag was sampled off the UI thread when the load started, so
            // the error page never probes the path on render and a share that
            // went away after the failure still gets share-specific guidance.
            let summary = self
                .error_summary()
                .unwrap_or_else(|| crate::ui::error_text::image_summary(error_kind));
            let mut error_view = div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(15.))
                        .text_color(rgb(foreground))
                        .child(crate::i18n::t("Unable to open image")),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(0x9A9A9F))
                        .child(self.session.title_text.clone()),
                )
                .child(
                    div()
                        .max_w(px(460.))
                        .text_size(px(11.5))
                        .text_color(rgb(0x8A8A8F))
                        .child(summary),
                )
                .child(
                    div()
                        .max_w(px(460.))
                        .text_size(px(11.5))
                        .text_color(rgb(0x8A8A8F))
                        .child(error.message().to_string()),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(0x8A8A8F))
                        .child(crate::ui::error_text::image_error_code(error)),
                );
            if error_kind == ImageErrorKind::Io && can_reload {
                error_view = error_view.child(crate::ui::widgets::button(
                    cx,
                    "reload-error",
                    crate::i18n::t("Reload"),
                    false,
                    true,
                    palette,
                    |this, _window, cx| this.reload_file(cx),
                ));
            }
            viewport = viewport.child(error_view);
        } else if self.session.is_loading() || self.resample.awaiting_first {
            viewport = viewport.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(rgb(0x9A9A9F))
                    .child(crate::i18n::t("Loading…")),
            );
        } else {
            viewport = viewport.child(self.render_empty_state(&settings, window, cx));
        }

        if self.session.proxy.is_upgrading() {
            viewport = viewport.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(gpui_kit::rgba(0x000000AA))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF))
                    .child(crate::i18n::t("Loading full resolution…")),
            );
        }

        if !culling_active {
            if let Some(navigator) =
                self.render_navigator(&settings, viewport_size, &overlay, window, cx)
            {
                viewport = viewport.child(navigator);
            }
        }

        let profile_panels = crate::logging::enabled(crate::logging::Level::Debug);
        let mut panel_time = std::time::Duration::ZERO;

        let started = profile_panels.then(std::time::Instant::now);
        let sidebar = if culling_active {
            None
        } else {
            self.render_sidebar(&settings, window, cx)
        };
        if let Some(started) = started {
            panel_time += started.elapsed();
        }
        if let Some(sidebar) = sidebar {
            viewport = viewport.child(sidebar);
        }

        let started = profile_panels.then(std::time::Instant::now);
        let inspector = if compare_active || culling_active {
            None
        } else {
            self.render_inspector(&settings, window, cx)
        };
        if let Some(started) = started {
            panel_time += started.elapsed();
        }
        if let Some(inspector) = inspector {
            viewport = viewport.child(inspector);
        }

        let started = profile_panels.then(std::time::Instant::now);
        let tool_bar = if culling_active {
            None
        } else {
            self.render_tool_bar(&settings, &overlay, window, cx)
        };
        if let Some(started) = started {
            panel_time += started.elapsed();
        }
        if let Some(tool_bar) = tool_bar {
            viewport = viewport.child(tool_bar);
        }
        // Gallery mode is an opaque in-viewport overlay drawn above the image
        // and every panel, so those keep their layout and cache state.
        if let Some(gallery) = self.render_gallery(&settings, viewport_size, window, cx) {
            viewport = viewport.child(gallery);
        }
        if self.session.folder_scan.is_scanning() {
            let mut label = crate::i18n::t("Scanning...").to_string();
            if let Some((done, total)) = self.session.folder_scan.progress()
                && total > 0
            {
                label = format!("{label} {done}/{total}");
            }
            label = format!("{label} · {}", crate::i18n::t("Esc to cancel"));
            let scan_top = if culling_active { 46. } else { 8. };
            viewport = viewport.child(
                div()
                    .absolute()
                    .top(px(scan_top))
                    .left(px(overlay.left))
                    .right(px(overlay.right))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(gpui_kit::rgba(0x000000CC))
                            .text_size(px(11.))
                            .text_color(rgb(0xFFFFFF))
                            .child(label),
                    ),
            );
        }
        if let Some(culling) = self.render_culling(&settings, palette, viewport_size, window, cx) {
            viewport = viewport.child(culling);
        }
        if profile_panels {
            self.frame_timings.panels_pending += panel_time;
        }

        let bar = if title_bar_visible {
            Some(crate::ui::title_bar::render_main(
                window,
                self.window_title(&settings),
                palette,
                palette.menu_bg,
                settings.titlebar_glass_alpha,
                crate::ui::title_bar::MainActions {
                    slideshow_active: self.playback.active,
                    slideshow_enabled: self.commands.has_folder,
                    pin_active: self.always_on_top,
                },
                |window, cx| window.dispatch_action(Box::new(ToggleSlideshow), cx),
                |window, cx| window.dispatch_action(Box::new(ToggleAlwaysOnTop), cx),
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.open_title_path_menu(event.position, cx);
                }),
                crate::ui::title_bar::close_window,
            ))
        } else {
            None
        };
        let mut lower = div().flex().flex_col().flex_1().min_h(px(0.));
        if glass {
            lower = lower.bg(rgb(painted_background));
        }
        if menu_bar_visible {
            lower = lower.child(self.render_menu_bar(cx, palette));
        }
        lower = lower.child(viewport);
        let mut content = div().flex().flex_col().size_full();
        if glass {
            // Full-bleed viewer with the bar floating above it, so the image
            // colours show through the tint; the canvas keeps its opaque
            // background where the image does not cover it.
            content = content.child(lower);
            if let Some(bar) = bar {
                content = content.child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .w_full()
                        .child(bar),
                );
            }
        } else {
            if let Some(bar) = bar {
                content = content.child(bar);
            }
            content = content.child(lower);
        }
        let mut root = root.child(content);

        if self.chrome.file_drag_active {
            // Inert overlay: no hitbox, so the drop target underneath keeps
            // receiving the platform drag events.
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .border(px(2.))
                    .border_color(rgb(0x29B3E7))
                    .bg(gpui_kit::rgba(0x29B3E70F)),
            );
        }

        if self.playback.animation_buffering {
            root = root.child(
                div()
                    .absolute()
                    .top(px(crate::ui::title_bar::main_inset(
                        window,
                        settings.hide_titlebar,
                    ) + menu_bar::inset(settings.menu_bar_enabled)
                        + 8.))
                    .right(px(8.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(gpui_kit::rgba(0x000000AA))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF))
                    .child(crate::i18n::t("Buffering…")),
            );
        }

        if self.playback.active {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(10.))
                    .right(px(10.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(gpui_kit::rgba(0x000000AA))
                    .text_size(px(11.))
                    .text_color(rgb(0xFFFFFF))
                    .child(crate::i18n::t("Slideshow running")),
            );
        }

        if let Some(message) = self.toast_message().cloned() {
            root = root.child(
                div()
                    .absolute()
                    .left(px(overlay.left))
                    .right(px(overlay.right))
                    .bottom(px(overlay.bottom + 12.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(gpui_kit::rgba(0x000000D9))
                            .text_size(px(12.))
                            .text_color(rgb(0xFFFFFF))
                            .child(message),
                    ),
            );
        }

        if fullscreen && settings.fullscreen_details {
            root = root.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::rgba(0x00000099))
                    .text_size(px(13.))
                    .text_color(rgb(0xFFFFFF))
                    .child(self.window_title(&settings)),
            );
        }

        let mut overlays: Vec<AnyElement> = Vec::new();
        if let Some(sheet) = self.render_shortcut_sheet(&settings, palette, window, cx) {
            overlays.push(sheet);
        }
        if let Some(finder) = self.render_finder(&settings, palette, window, cx) {
            overlays.push(finder);
        }
        if self.context_menu.is_some() {
            // Built when the menu opened; this only rebuilds it if the state
            // behind the entries changed while it stayed open.
            self.refresh_context_menu_entries(cx);
        }
        if let Some(menu_state) = self.context_menu.as_ref() {
            let entries = menu_state.entries.clone();

            let close: MenuClose<Self> = Rc::new(|this, _window, cx| {
                this.close_context_menu(cx);
            });
            let hover: MenuHover<Self> = Rc::new(|this, index, _window, cx| {
                if let Some(menu) = &mut this.context_menu {
                    menu.open_submenu = index;
                    // The mouse takes over from the keyboard highlight.
                    menu.highlight = None;
                }
                cx.notify();
            });
            let select: MenuSelect<Self> = Rc::new(|this, action, window, cx| {
                this.context_menu = None;
                window.dispatch_action(action, cx);
                cx.notify();
            });

            let close_for_backdrop = close.clone();
            overlays.push(menu::backdrop(cx, close_for_backdrop, px(0.), 90));
            overlays.push(menu::context_menu(
                cx,
                &entries,
                menu_state.position,
                menu_state.open_submenu,
                menu_state.highlight,
                window.viewport_size().width,
                palette,
                hover,
                select,
                close,
            ));
        }

        // The menu bar dropdown. Its backdrop starts below the bar, so the
        // other top-level labels stay hoverable and switch the open menu.
        if self.chrome.menu_bar.is_some() {
            self.refresh_menu_bar_entries(cx);
        }
        if let Some(state) = self.chrome.menu_bar.as_ref()
            && state.index < menu_bar::MENU_LABELS.len()
        {
            // Only the open menu is built, and only when it opens (or its
            // command state changes); the other five would cost their shortcut
            // hints and Open With enumeration for nothing.
            let entries = state.entries.clone();
            let position = self.menu_bar_anchor(
                state.index,
                crate::ui::title_bar::main_inset(window, settings.hide_titlebar),
            );
            let close: MenuClose<Self> = Rc::new(|this, _window, cx| this.close_menu_bar_menu(cx));
            let hover: MenuHover<Self> = Rc::new(|this, index, _window, cx| {
                if let Some(state) = &mut this.chrome.menu_bar {
                    state.open_submenu = index;
                    state.highlight = None;
                }
                cx.notify();
            });
            let select: MenuSelect<Self> = Rc::new(|this, action, window, cx| {
                this.chrome.menu_bar = None;
                window.dispatch_action(action, cx);
                cx.notify();
            });

            let close_for_backdrop = close.clone();
            overlays.push(menu::backdrop(
                cx,
                close_for_backdrop,
                // The bar sits below the client-side title bar when one is drawn.
                px(
                    crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
                        + menu_bar::MENU_BAR_HEIGHT,
                ),
                90,
            ));
            overlays.push(menu::context_menu(
                cx,
                &entries,
                position,
                state.open_submenu,
                state.highlight,
                window.viewport_size().width,
                palette,
                hover,
                select,
                close,
            ));
        }

        if title_bar_visible && !self.chrome.guide_active {
            for handle in crate::ui::title_bar::resize_handles(window) {
                root = root.child(handle);
            }
        }

        root.children(overlays).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_window::{INSPECTOR_WIDTH, SIDEBAR_WIDTH, tool_bar};

    #[test]
    fn overlay_insets_reserve_only_visible_panels() {
        assert_eq!(
            OverlayInsets::for_window(false, 0.0, false),
            OverlayInsets::default()
        );

        let all = OverlayInsets::for_window(true, INSPECTOR_WIDTH, true);
        assert_eq!(all.left, SIDEBAR_WIDTH);
        assert_eq!(all.right, INSPECTOR_WIDTH);
        assert!(all.bottom > tool_bar::BAR_HEIGHT);
    }

    #[test]
    fn hidden_quick_bar_releases_the_bottom_inset() {
        assert_eq!(OverlayInsets::for_window(false, 0.0, false).bottom, 0.0);
    }
}
