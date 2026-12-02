use super::{DragState, MainWindow, viewer_size};
use crate::settings::Settings;
use crate::viewport::ViewState;
use crate::{app_state, viewport};
use gpui_kit::{Context, Window};

/// Viewport transform, drag state and hit-testing for one window.
#[derive(Default)]
pub(super) struct ViewportController {
    pub(super) view: ViewState,
    pub(super) drag: Option<DragState>,
}

impl MainWindow {
    pub(super) fn fit_scale(&self, settings: &Settings, window: &Window) -> Option<f32> {
        let document = self.session.document.as_ref()?;
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        Some(viewport::fit_scale(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            document.meta.width as f32,
            document.meta.height as f32,
            settings.crop_mode,
            settings.past_actual_size_enabled,
            window.scale_factor(),
        ))
    }

    pub(super) fn zoom_to_scale(
        &mut self,
        target: f32,
        anchor: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = &self.session.document else {
            return;
        };
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let settings = app_state::state(cx).settings().clone();
        let Some(fit) = self.fit_scale(&settings, window) else {
            return;
        };
        let viewport = viewer_size(settings.menu_bar_enabled, settings.hide_titlebar, window);
        let ratio = window.scale_factor();
        let min = viewport::min_scale(ratio);
        let max = viewport::max_scale(ratio, fit, settings.scaling_two_enabled);
        self.viewport.view.zoom_to(
            target,
            anchor,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            width,
            height,
            min,
            max,
        );
        cx.notify();
    }

    pub(super) fn zoom_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale * (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    pub(super) fn zoom_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale / (1.0 + step);
        self.zoom_to_scale(target, None, window, cx);
    }

    pub(super) fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = app_state::state(cx).settings().clone();
        if let Some(fit) = self.fit_scale(&settings, window) {
            self.viewport.view.reset_fit(fit);
            cx.notify();
        }
    }

    pub(super) fn original_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewport.view.set_original(window.scale_factor());
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_starts_without_drag() {
        let viewport = ViewportController::default();
        assert!(viewport.drag.is_none());
        assert_eq!(viewport.view.scale, 1.0);
    }
}
