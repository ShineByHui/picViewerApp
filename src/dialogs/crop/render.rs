use super::geometry::*;
use super::{
    ACCENT, BAR_BG, CropPhase, CropRatio, CropWindow, FullPreview, HOVER_TINT, NUDGE_PX,
    NUDGE_PX_SHIFT, PreviewLoad, TEXT, TOOLBAR_HEIGHT,
};
use crate::theme::Palette;
use gpui_kit::{
    AnyElement, Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Render, ScrollEvent, SharedString, Window, div, prelude::*, px, rgb,
};

impl Render for CropWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            // Route the native close button through `close` so a pending
            // overwrite confirmation is dropped and the menu state restored.
            crate::ui::window::install_dialog_close(window, cx, |this, window, cx| {
                this.close(window, cx);
            });
            // Creation happened at the restore size so AppKit has a valid
            // frame to zoom from; make sure the first painted frame is
            // maximized even if the post-show zoom raced the window server.
            crate::ui::window::maximize_window(window, cx);
            window.focus(&self.focus_handle, cx);
            // All crop-window keys are handled before bindings resolve: arrows
            // would otherwise navigate/rotate the viewer, and Escape/Enter must
            // work even if focus drifted away from the root.
            let handle = window.window_handle();
            let this = cx.entity().downgrade();
            self.key_interceptor = Some(cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() != handle {
                    return;
                }
                let key = event.keystroke.key.as_str();
                match key {
                    "left" | "right" | "up" | "down" => {
                        cx.stop_propagation();
                        let step = if event.keystroke.modifiers.shift {
                            NUDGE_PX_SHIFT
                        } else {
                            NUDGE_PX
                        };
                        let _ = this.update(cx, |this, cx| this.nudge_selection(key, step, cx));
                    }
                    "escape" => {
                        cx.stop_propagation();
                        let _ = this.update(cx, |this, cx| this.handle_escape(window, cx));
                    }
                    "enter" => {
                        cx.stop_propagation();
                        let _ = this.update(cx, |this, cx| this.handle_enter(window, cx));
                    }
                    "a" if event.keystroke.modifiers.platform
                        || event.keystroke.modifiers.control =>
                    {
                        cx.stop_propagation();
                        let _ = this.update(cx, |this, cx| this.select_all(cx));
                    }
                    "z" if event.keystroke.modifiers.platform
                        || event.keystroke.modifiers.control =>
                    {
                        cx.stop_propagation();
                        let redo = event.keystroke.modifiers.shift;
                        let _ = this.update(cx, |this, cx| this.undo_selection(redo, cx));
                    }
                    _ => {}
                }
            }));
        }
        let title = if self.phase.is_review() {
            "Preview"
        } else {
            "Crop"
        };
        crate::ui::window::sync_dialog_title_with(
            window,
            &mut self.applied_language,
            &mut self.applied_title,
            title,
        );
        let palette = Palette::for_window(window);
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let title_inset = if crate::ui::title_bar::enabled() {
            crate::ui::title_bar::HEIGHT
        } else {
            0.
        };
        let viewport = window.viewport_size();
        // The "Screen" aspect preset follows the monitor, not the image area.
        if let Some(display) = window.display(cx) {
            let bounds = display.bounds();
            self.screen_size = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
        }
        let area_width = viewport.width.as_f32().max(1.0);
        let area_height = (viewport.height.as_f32() - title_inset - TOOLBAR_HEIGHT).max(1.0);
        let mut scale = (area_width / image_width).min(area_height / image_height);
        // Show the crop result at no more than 100%; upscaling a small crop
        // would only invent pixels.
        if self.phase.is_review() {
            scale = scale.min(1.0);
        }
        let fit = (image_width * scale, image_height * scale);
        self.area = (area_width, area_height);
        // The backing scale changes when the window moves to another display;
        // the preview texture must be rebuilt at the new pixel density.
        let scale_factor = window.scale_factor();
        let scale_changed = (scale_factor - self.scale_factor).abs() > f32::EPSILON;
        if scale_changed {
            self.scale_factor = scale_factor;
        }
        let fit_changed = (self.fit.0 - fit.0).abs() > 0.5 || (self.fit.1 - fit.1).abs() > 0.5;
        if fit_changed {
            self.fit = fit;
        }
        if scale_changed || fit_changed {
            self.schedule_preview(cx);
        }
        // The first preview waits for the real window size, so opening the
        // window does not resample once at the restore size and again after
        // maximizing.
        if self.preview_load == PreviewLoad::Waiting {
            self.request_preview(cx);
        }
        // Upgrade a proxy only when this window actually needs more detail.
        self.maybe_request_full_preview(cx);
        let image = div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .items_center()
            .justify_center()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x212121));
        let mut image = image.child(
            div()
                .w(px(self.fit.0))
                .h(px(self.fit.1))
                .flex()
                .items_center()
                .justify_center()
                .child(if let Some(preview) = &self.preview {
                    gpui_kit::img(preview.clone())
                        .w(px(self.fit.0))
                        .h(px(self.fit.1))
                        .object_fit(gpui_kit::ObjectFit::Fill)
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(0x9A9A9F))
                        .child(crate::i18n::t(
                            if self.preview_load == PreviewLoad::Loading {
                                "Loading…"
                            } else {
                                "Image unavailable"
                            },
                        ))
                        .into_any_element()
                }),
        );
        if !self.phase.is_review()
            && self.preview.is_some()
            && let Some(overlay) = self.render_overlay(cx)
        {
            image = image.child(overlay);
        }

        let mut root = div()
            .id("crop-window")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x212121))
            .text_color(rgb(0xFFFFFF))
            .track_focus(&self.focus_handle)
            // The menu / shortcut route reaches this window; make Save Image
            // As work in the review stage instead of doing nothing.
            .on_action(
                cx.listener(|this, _: &crate::actions::SaveImageAs, window, cx| {
                    cx.stop_propagation();
                    if this.phase == CropPhase::Review {
                        this.save_review_as(window, cx);
                    }
                }),
            )
            .child(image)
            .child(if self.phase.is_review() {
                self.render_review_toolbar(cx)
            } else {
                self.render_toolbar(cx)
            });

        if matches!(
            self.phase,
            CropPhase::Applying | CropPhase::PreparingOverwrite
        ) {
            root = root.child(
                div()
                    .absolute()
                    .top(px(self.area.1 / 2.0 - 16.))
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(gpui_kit::rgba(0x000000CC))
                            .text_size(px(12.))
                            .text_color(rgb(TEXT))
                            .child(crate::i18n::t(if self.phase == CropPhase::Applying {
                                "Cropping…"
                            } else {
                                "Preparing…"
                            })),
                    ),
            );
        }

        if !self.phase.is_review() && self.ratio_menu_open {
            let image_width = self.document.meta.width.max(1) as f32;
            let image_height = self.document.meta.height.max(1) as f32;
            // "Screen" is the monitor size, matching Picview's preset.
            let display_width = self.screen_size.0;
            let display_height = self.screen_size.1;
            let mut menu = div()
                .flex()
                .flex_col()
                .w(px(180.))
                .p(px(4.))
                .rounded(px(6.))
                .bg(gpui_kit::rgba(0x1C1C1EF2))
                .border(px(1.))
                .border_color(gpui_kit::rgba(0xFFFFFF22))
                .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                });
            for ratio in CropRatio::ALL {
                let selected = ratio == self.selection.ratio;
                menu = menu.child(
                    div()
                        .id(ratio.label())
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(26.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(if selected { ACCENT } else { TEXT }))
                        .cursor_pointer()
                        .hover(|style| style.bg(gpui_kit::rgba((TEXT << 8) | HOVER_TINT)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                // The window may not have reported a display
                                // when the frame was drawn, leaving the cached
                                // size at (0, 0); ask again at click time so
                                // "Screen" still works on the first frame.
                                let (display_width, display_height) = window
                                    .display(cx)
                                    .map(|display| {
                                        let bounds = display.bounds();
                                        (bounds.size.width.as_f32(), bounds.size.height.as_f32())
                                    })
                                    .filter(|(width, height)| *width > 0.0 && *height > 0.0)
                                    .unwrap_or((display_width, display_height));
                                let before = this.selection.snapshot();
                                this.selection.set_ratio(
                                    ratio,
                                    image_width,
                                    image_height,
                                    display_width,
                                    display_height,
                                );
                                // Clicking the preset that is already active
                                // leaves the rectangle alone; it must not cost
                                // the user an undo step that does nothing.
                                this.history
                                    .record_if_changed(before, this.selection.snapshot());
                                this.end_nudge_run();
                                this.ratio_menu_open = false;
                                cx.notify();
                            }),
                        )
                        .child(if selected { "✓" } else { " " })
                        .child(crate::i18n::t(ratio.label())),
                );
            }
            root = root.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(TOOLBAR_HEIGHT + 6.))
                    .flex()
                    .justify_center()
                    .child(menu),
            );
        }

        let weak = cx.entity().downgrade();
        crate::ui::title_bar::wrap_with_close(
            window,
            root.into_any_element(),
            crate::i18n::t(if self.phase.is_review() {
                "Preview"
            } else {
                "Crop"
            }),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
            move |window, cx| {
                if let Some(this) = weak.upgrade() {
                    this.update(cx, |this, cx| this.close(window, cx));
                }
            },
        )
    }
}

/// Overlays and floating toolbars drawn on top of the crop preview.
impl CropWindow {
    fn render_review_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let dimensions = format!(
            "{} × {}",
            self.document.meta.width, self.document.meta.height
        );
        let enabled = self.phase != CropPhase::PreparingOverwrite;
        let mut children: Vec<AnyElement> = vec![
            div()
                .px(px(4.))
                .text_size(px(12.))
                .text_color(rgb(TEXT))
                .child(dimensions)
                .into_any_element(),
        ];
        children.push(separator());
        children.push(toolbar_button(
            "crop-review-cancel",
            "Cancel",
            false,
            enabled,
            cx,
            |this, _window, cx| this.recrop(cx),
        ));
        children.push(toolbar_button(
            "crop-save-as",
            "Save Image As...",
            true,
            enabled,
            cx,
            |this, window, cx| this.save_review_as(window, cx),
        ));
        if self.overwrite_path().is_some() {
            children.push(toolbar_button(
                "crop-overwrite",
                "Overwrite",
                false,
                enabled,
                cx,
                |this, window, cx| this.overwrite_review(window, cx),
            ));
        }
        div()
            .h(px(TOOLBAR_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(40.))
                    .rounded(px(8.))
                    .bg(gpui_kit::rgba(BAR_BG))
                    .children(children),
            )
            .into_any_element()
    }

    pub(crate) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ratio_menu_open = false;
        // Drop every background job that would land in this now-hidden window.
        self.overwrite_generation = self.overwrite_generation.wrapping_add(1);
        self.apply_generation = self.apply_generation.wrapping_add(1);
        self.upgrade_generation = self.upgrade_generation.wrapping_add(1);
        self.phase = match self.phase {
            CropPhase::PreparingOverwrite => CropPhase::Review,
            CropPhase::Applying => CropPhase::Editing,
            phase => phase,
        };
        self.full_preview = FullPreview::Idle;
        crate::windows::set_crop_active(cx, false);
        crate::ui::window::hide_window(window);
        cx.notify();
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let scale = (self.fit.0 / image_width).max(0.0001);
        let origin_x = (self.area.0 - self.fit.0) / 2.0;
        let origin_y = (self.area.1 - self.fit.1) / 2.0;
        let ratio = self.selection.ratio.value(
            image_width,
            image_height,
            self.screen_size.0,
            self.screen_size.1,
        );
        let rect = self.selection.rect;
        let rx = origin_x + rect.x * scale;
        let ry = origin_y + rect.y * scale;
        let rw = (rect.w * scale).max(1.0);
        let rh = (rect.h * scale).max(1.0);
        let dim = gpui_kit::rgba(0x00000099);
        let image_bounds = self.image_bounds.clone();
        let (area_width, area_height) = self.area;

        let mut overlay = div()
            .on_children_prepainted(move |children, _window, _cx| {
                *image_bounds.borrow_mut() = children.first().copied();
            })
            .id("crop-overlay")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .cursor(CursorStyle::Crosshair)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    if this.phase == CropPhase::Applying {
                        return;
                    }
                    if this.ratio_menu_open {
                        this.ratio_menu_open = false;
                        cx.notify();
                        return;
                    }
                    let Some((x, y)) = this.pointer_to_image(event.position) else {
                        return;
                    };
                    if event.click_count == 2 {
                        this.select_all(cx);
                        return;
                    }
                    this.drag_snapshot = Some(this.selection.snapshot());
                    this.selection
                        .pointer_down(x, y, scale, image_width, image_height, ratio);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                    if this.selection.drag.is_none() {
                        return;
                    }
                    let Some((x, y)) = this.pointer_to_image(event.position) else {
                        return;
                    };
                    this.selection.pointer_move(x, y, image_width, image_height);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                    this.selection.pointer_up();
                    if let Some(before) = this.drag_snapshot.take() {
                        this.history
                            .record_if_changed(before, this.selection.snapshot());
                        // A drag ends any nudge run: the next arrow press must
                        // open a fresh step instead of folding into the old one.
                        this.end_nudge_run();
                    }
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| cx.stop_propagation()));

        overlay = overlay.child(div().absolute().top(px(0.)).left(px(0.)).size_full());
        if ry > 0.0 {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w_full()
                    .h(px(ry))
                    .bg(dim),
            );
        }
        if ry + rh < area_height {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(ry + rh))
                    .w_full()
                    .h(px(area_height - ry - rh))
                    .bg(dim),
            );
        }
        if rx > 0.0 {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(ry))
                    .w(px(rx))
                    .h(px(rh))
                    .bg(dim),
            );
        }
        if rx + rw < area_width {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(rx + rw))
                    .top(px(ry))
                    .w(px(area_width - rx - rw))
                    .h(px(rh))
                    .bg(dim),
            );
        }

        let mut frame = div()
            .absolute()
            .left(px(rx))
            .top(px(ry))
            .w(px(rw))
            .h(px(rh))
            .border(px(1.))
            .border_color(rgb(0xFFFFFF));
        for fraction in [1.0 / 3.0, 2.0 / 3.0] {
            frame = frame
                .child(
                    div()
                        .absolute()
                        .left(px(rw * fraction))
                        .top(px(0.))
                        .w(px(1.))
                        .h_full()
                        .bg(gpui_kit::rgba(0xFFFFFF55)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(rh * fraction))
                        .w_full()
                        .h(px(1.))
                        .bg(gpui_kit::rgba(0xFFFFFF55)),
                );
        }
        overlay = overlay.child(frame);

        let handles = [
            (0.0, 0.0, CropHandle::NorthWest),
            (rw / 2.0, 0.0, CropHandle::North),
            (rw, 0.0, CropHandle::NorthEast),
            (rw, rh / 2.0, CropHandle::East),
            (rw, rh, CropHandle::SouthEast),
            (rw / 2.0, rh, CropHandle::South),
            (0.0, rh, CropHandle::SouthWest),
            (0.0, rh / 2.0, CropHandle::West),
        ];
        for (hx, hy, _) in handles {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(rx + hx - 3.5))
                    .top(px(ry + hy - 3.5))
                    .size(px(7.))
                    .border(px(1.))
                    .border_color(rgb(0x00000099))
                    .bg(rgb(0xFFFFFF)),
            );
        }

        // Invisible cursor hit regions: 18px matches the drag tolerance so a
        // resize cursor never lies about what a click will do.
        const CURSOR_ZONE: f32 = 18.0;
        overlay = overlay.child(
            div()
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .cursor(CursorStyle::OpenHand),
        );
        overlay = overlay
            .child(
                div()
                    .absolute()
                    .left(px(rx - CURSOR_ZONE / 2.0))
                    .top(px(ry))
                    .w(px(CURSOR_ZONE))
                    .h(px(rh))
                    .cursor(CursorStyle::ResizeLeftRight),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx + rw - CURSOR_ZONE / 2.0))
                    .top(px(ry))
                    .w(px(CURSOR_ZONE))
                    .h(px(rh))
                    .cursor(CursorStyle::ResizeLeftRight),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx))
                    .top(px(ry - CURSOR_ZONE / 2.0))
                    .w(px(rw))
                    .h(px(CURSOR_ZONE))
                    .cursor(CursorStyle::ResizeUpDown),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx))
                    .top(px(ry + rh - CURSOR_ZONE / 2.0))
                    .w(px(rw))
                    .h(px(CURSOR_ZONE))
                    .cursor(CursorStyle::ResizeUpDown),
            );
        for (hx, hy, handle) in handles {
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(px(rx + hx - CURSOR_ZONE / 2.0))
                    .top(px(ry + hy - CURSOR_ZONE / 2.0))
                    .size(px(CURSOR_ZONE))
                    .cursor(resize_cursor(handle)),
            );
        }
        // Keep the active resize/move cursor while dragging, even when the
        // pointer leaves the handle that started the drag.
        if let Some(drag) = self.selection.drag {
            let cursor = match drag.handle {
                CropHandle::Move => CursorStyle::ClosedHand,
                handle => resize_cursor(handle),
            };
            overlay = overlay.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .cursor(cursor),
            );
        }

        Some(overlay.into_any_element())
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let area = self.selection.area();
        let dimensions = match area {
            Some(area) => format!("{} × {}  ({}, {})", area.width, area.height, area.x, area.y),
            None => crate::i18n::t("Select an area").to_string(),
        };
        let can_crop = area.is_some() && self.preview.is_some() && self.phase == CropPhase::Editing;
        let mut children: Vec<AnyElement> = Vec::new();
        children.push(
            div()
                .px(px(4.))
                .text_size(px(12.))
                .text_color(rgb(if area.is_some() { TEXT } else { 0x9A9A9F }))
                .child(dimensions)
                .into_any_element(),
        );
        children.push(separator());
        children.push(
            div()
                .id("crop-ratio")
                .role(gpui_kit::Role::Button)
                .aria_label(crate::i18n::t("Aspect Ratio"))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(4.))
                .text_size(px(12.))
                .text_color(rgb(if self.ratio_menu_open { ACCENT } else { TEXT }))
                .cursor_pointer()
                .hover(|style| style.bg(gpui_kit::rgba((TEXT << 8) | HOVER_TINT)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.ratio_menu_open = !this.ratio_menu_open;
                        cx.notify();
                    }),
                )
                .child(crate::i18n::t(self.selection.ratio.label()))
                .into_any_element(),
        );
        children.push(separator());
        children.push(toolbar_button(
            "crop-cancel",
            "Cancel",
            false,
            true,
            cx,
            |this, window, cx| this.close(window, cx),
        ));
        children.push(toolbar_button(
            "crop-confirm",
            "Crop",
            true,
            can_crop,
            cx,
            |this, _window, cx| this.apply(cx),
        ));

        div()
            .h(px(TOOLBAR_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(40.))
                    .rounded(px(8.))
                    .bg(gpui_kit::rgba(BAR_BG))
                    .children(children),
            )
            .into_any_element()
    }
}

fn separator() -> AnyElement {
    div()
        .w(px(1.))
        .h(px(18.))
        .bg(gpui_kit::rgba(0xFFFFFF33))
        .into_any_element()
}

fn toolbar_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    enabled: bool,
    cx: &mut Context<CropWindow>,
    on_press: impl Fn(&mut CropWindow, &mut Window, &mut Context<CropWindow>) + 'static,
) -> AnyElement {
    let text: SharedString = crate::i18n::t(label);
    let mut button = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(text.clone())
        .px(px(10.))
        .py(px(5.))
        .rounded(px(4.))
        .text_size(px(12.))
        .text_color(rgb(if !enabled {
            0xFFFFFF55
        } else if primary {
            0x0A0A0A
        } else {
            TEXT
        }))
        .bg(if !enabled {
            gpui_kit::rgba(0xFFFFFF0D)
        } else if primary {
            rgb(ACCENT)
        } else {
            gpui_kit::rgba(0xFFFFFF14)
        });
    if enabled {
        button = button
            .cursor_pointer()
            .hover(move |style| {
                style.bg(if primary {
                    rgb(0x4CC4F0)
                } else {
                    gpui_kit::rgba(0xFFFFFF26)
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_press(this, window, cx);
                }),
            );
    }
    button.child(text).into_any_element()
}
