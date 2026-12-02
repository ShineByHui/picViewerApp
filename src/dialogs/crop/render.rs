use super::{
    ACCENT, CropPhase, CropRatio, CropWindow, HOVER_TINT, InteractiveElement, IntoElement,
    NUDGE_PX, NUDGE_PX_SHIFT, ParentElement, PreviewLoad, Styled, StyledImage, TEXT,
    TOOLBAR_HEIGHT,
};
use crate::theme::Palette;
use gpui_kit::{Context, MouseButton, MouseDownEvent, Render, Window, div, px, rgb};

impl Render for CropWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.first_frame {
            self.first_frame = false;
            // Route the native close button through `close` so a pending
            // overwrite confirmation is dropped and the menu state restored.
            #[cfg(target_os = "macos")]
            {
                let this = cx.entity().downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.close(window, cx));
                    false
                });
            }
            #[cfg(not(target_os = "macos"))]
            let _ = cx;
            crate::ui::window::configure_dialog_window(window);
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
        let language = crate::i18n::language();
        let review = self.phase.is_review();
        if self.applied_review != review || self.applied_language != language {
            self.applied_review = review;
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t(if review { "Preview" } else { "Crop" }));
        }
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
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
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
