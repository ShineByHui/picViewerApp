use super::{DragState, MainWindow};
use crate::action_scope::ActionClass;
use crate::app_state;
use crate::settings::Settings;
use crate::viewport::{self, PanInertia, ViewState};
use gpui_kit::{Context, Window};
use std::time::{Duration, Instant};

/// Easing time for discrete zoom commands (zoom in/out, fit, 100%, percent
/// entry). Wheel and pinch input is continuous and stays immediate.
const ZOOM_ANIMATION_MS: u64 = 140;
/// Easing time for a navigator thumbnail click-to-jump.
const NAVIGATOR_ANIMATION_MS: u64 = 120;
/// Frame interval for transition and inertia drivers (~60 Hz).
const MOTION_FRAME_MS: u64 = 16;
/// A drag released longer than this after its last move carries no momentum.
const RELEASE_VELOCITY_WINDOW_SECS: f32 = 0.08;

/// One in-flight view transition. `ViewportController::view` already holds the
/// target; this only supplies the drawn intermediate states.
#[derive(Clone, Copy)]
struct ViewAnimation {
    from: ViewState,
    to: ViewState,
    start: Instant,
    duration: Duration,
}

impl ViewAnimation {
    fn sample(&self, now: Instant) -> ViewState {
        let total = self.duration.as_secs_f32().max(f32::MIN_POSITIVE);
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / total).clamp(0.0, 1.0);
        viewport::interpolate_view(&self.from, &self.to, viewport::ease_out_cubic(t))
    }

    fn finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }
}

/// Viewport transform, drag state and hit-testing for one window.
///
/// `view` is always the committed target; a running transition only changes
/// what is drawn (`effective_view`). Keeping the target in `view` means the
/// per-frame resample and proxy decisions (which compare `view.scale`) see one
/// zoom change per command instead of every intermediate animation frame.
#[derive(Default)]
pub(super) struct ViewportController {
    pub(super) view: ViewState,
    pub(super) drag: Option<DragState>,
    animation: Option<ViewAnimation>,
    /// Bumped whenever an animation starts or is cancelled, so an older driver
    /// task sees the mismatch and exits.
    animation_epoch: u64,
    /// Coasting left after a pan drag is released.
    inertia: Option<PanInertia>,
    inertia_epoch: u64,
    /// Smoothed pointer velocity while a pan drag is in progress.
    pan_velocity: (f32, f32),
    pan_last_sample: Option<Instant>,
}

impl ViewportController {
    /// What the viewer should draw right now: the sampled midpoint of a
    /// running transition, or the committed view.
    pub(super) fn effective_view(&self) -> ViewState {
        match self.animation {
            Some(animation) => animation.sample(Instant::now()),
            None => self.view,
        }
    }

    /// Drop the view and any in-flight motion (new document, rotation).
    pub(super) fn reset_view(&mut self) {
        self.view = ViewState::default();
        self.cancel_motion();
    }

    /// Cancel transitions and coasting without committing a sampled value.
    pub(super) fn cancel_motion(&mut self) {
        self.clear_animation();
        self.stop_inertia();
    }

    fn clear_animation(&mut self) {
        if self.animation.take().is_some() {
            self.animation_epoch = self.animation_epoch.wrapping_add(1);
        }
    }

    pub(super) fn stop_inertia(&mut self) {
        if self.inertia.take().is_some() {
            self.inertia_epoch = self.inertia_epoch.wrapping_add(1);
        }
    }

    /// Commit the on-screen sample of a running transition and stop it, so a
    /// new gesture continues from what the user actually sees.
    pub(super) fn settle_animation(&mut self) -> bool {
        let Some(animation) = self.animation.take() else {
            return false;
        };
        self.animation_epoch = self.animation_epoch.wrapping_add(1);
        self.view = animation.sample(Instant::now());
        true
    }

    pub(super) fn begin_pan_sample(&mut self) {
        self.pan_velocity = (0.0, 0.0);
        self.pan_last_sample = Some(Instant::now());
    }

    pub(super) fn record_pan_sample(&mut self, dx: f32, dy: f32) {
        let now = Instant::now();
        if let Some(previous) = self.pan_last_sample {
            let dt = now.saturating_duration_since(previous).as_secs_f32();
            if dt > 0.0005 {
                let instant = (dx / dt, dy / dt);
                if dt > 0.12 {
                    // A pause before moving again: old momentum is stale.
                    self.pan_velocity = instant;
                } else {
                    self.pan_velocity.0 = self.pan_velocity.0 * 0.6 + instant.0 * 0.4;
                    self.pan_velocity.1 = self.pan_velocity.1 * 0.6 + instant.1 * 0.4;
                }
            }
        }
        self.pan_last_sample = Some(now);
    }

    pub(super) fn take_pan_velocity(&mut self) -> (f32, f32) {
        let fresh = self
            .pan_last_sample
            .is_some_and(|last| last.elapsed().as_secs_f32() <= RELEASE_VELOCITY_WINDOW_SECS);
        self.pan_last_sample = None;
        let velocity = std::mem::take(&mut self.pan_velocity);
        if fresh { velocity } else { (0.0, 0.0) }
    }
}

impl MainWindow {
    /// Stop any transition or glide and keep what is currently on screen as
    /// the new settled view. Pointer and wheel gestures call this before they
    /// take over, so their input continues from the visible state.
    pub(super) fn interrupt_view_motion(&mut self, cx: &mut Context<Self>) {
        self.viewport.stop_inertia();
        if self.viewport.settle_animation() {
            cx.notify();
        }
    }

    pub(super) fn fit_scale(&self, settings: &Settings, window: &Window) -> Option<f32> {
        let document = self.session.document.as_ref()?;
        let viewport = self.view_area_size(settings, window);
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

    /// Compute the view a zoom command would reach without applying it.
    fn zoom_target(
        &self,
        target: f32,
        anchor: Option<(f32, f32)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ViewState> {
        let document = self.session.document.as_ref()?;
        let width = document.meta.width as f32;
        let height = document.meta.height as f32;
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let settings = app_state::state(cx).settings().clone();
        let fit = self.fit_scale(&settings, window)?;
        let viewport = self.view_area_size(&settings, window);
        let ratio = window.scale_factor();
        let min = viewport::min_scale(ratio);
        let max = viewport::max_scale(ratio, fit, settings.scaling_two_enabled);
        let mut view = self.viewport.view;
        view.zoom_to(
            target,
            anchor,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            width,
            height,
            min,
            max,
        );
        Some(view)
    }

    /// Immediate zoom for continuous input (wheel, pinch) and tests.
    pub(super) fn zoom_to_scale(
        &mut self,
        target: f32,
        anchor: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.zoom_target(target, anchor, window, cx) else {
            return;
        };
        self.viewport.cancel_motion();
        self.viewport.view = view;
        cx.notify();
    }

    /// Zoom to `target` as a discrete command, easing the transition.
    pub(super) fn animate_zoom_to_scale(
        &mut self,
        target: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.zoom_target(target, None, window, cx) {
            self.animate_view_to(view, ZOOM_ANIMATION_MS, cx);
        }
    }

    /// Ease from the drawn view to `target`. Tests snap, since timers never
    /// advance there.
    pub(super) fn animate_view_to(
        &mut self,
        target: ViewState,
        duration_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.viewport.stop_inertia();
        let from = self.viewport.effective_view();
        if from == target || cx.background_executor().is_test() {
            self.viewport.clear_animation();
            self.viewport.view = target;
            cx.notify();
            return;
        }
        let duration = Duration::from_millis(duration_ms.max(1));
        self.viewport.animation_epoch = self.viewport.animation_epoch.wrapping_add(1);
        let epoch = self.viewport.animation_epoch;
        self.viewport.view = target;
        self.viewport.animation = Some(ViewAnimation {
            from,
            to: target,
            start: Instant::now(),
            duration,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(MOTION_FRAME_MS))
                    .await;
                let keep_going = this.update(cx, |this, cx| {
                    if this.viewport.animation_epoch != epoch {
                        return false;
                    }
                    let Some(animation) = this.viewport.animation else {
                        return false;
                    };
                    if animation.finished(Instant::now()) {
                        this.viewport.animation = None;
                        cx.notify();
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Start coasting after a pan drag is released.
    pub(super) fn start_pan_inertia(&mut self, vx: f32, vy: f32, cx: &mut Context<Self>) {
        self.viewport.stop_inertia();
        if cx.background_executor().is_test() {
            return;
        }
        let Some(inertia) = PanInertia::new(vx, vy) else {
            return;
        };
        self.viewport.inertia_epoch = self.viewport.inertia_epoch.wrapping_add(1);
        let epoch = self.viewport.inertia_epoch;
        self.viewport.inertia = Some(inertia);
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(MOTION_FRAME_MS))
                    .await;
                let keep_going = this.update(cx, |this, cx| {
                    if this.viewport.inertia_epoch != epoch {
                        return false;
                    }
                    let Some(mut inertia) = this.viewport.inertia.take() else {
                        return false;
                    };
                    let Some((image_width, image_height)) =
                        this.session.document.as_ref().map(|document| {
                            (document.meta.width as f32, document.meta.height as f32)
                        })
                    else {
                        return false;
                    };
                    let Some((viewport_width, viewport_height)) = this.chrome.last_viewport_size
                    else {
                        return false;
                    };
                    let area = this.view_area_from_full(viewport_width, viewport_height);
                    let (view_width, view_height) = (area.width.as_f32(), area.height.as_f32());
                    let now = Instant::now();
                    let dt = now.saturating_duration_since(last).as_secs_f32().min(0.05);
                    last = now;
                    let (dx, dy) = inertia.step(dt);
                    let before = (this.viewport.view.pan_x, this.viewport.view.pan_y);
                    this.viewport.view.pan_by(
                        dx,
                        dy,
                        view_width,
                        view_height,
                        image_width,
                        image_height,
                    );
                    let moved = (
                        this.viewport.view.pan_x - before.0,
                        this.viewport.view.pan_y - before.1,
                    );
                    // Hitting an image edge stops that axis instead of sliding
                    // against the clamp.
                    inertia.stop_axis((moved.0 - dx).abs() > 0.01, (moved.1 - dy).abs() > 0.01);
                    let active = inertia.is_active();
                    if active {
                        this.viewport.inertia = Some(inertia);
                    }
                    cx.notify();
                    active
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn zoom_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Zoom) {
            return;
        }
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale * (1.0 + step);
        self.animate_zoom_to_scale(target, window, cx);
    }

    pub(super) fn zoom_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Zoom) {
            return;
        }
        let step = app_state::state(cx).settings().scale_factor.max(1) as f32 / 100.0;
        let target = self.viewport.view.scale / (1.0 + step);
        self.animate_zoom_to_scale(target, window, cx);
    }

    pub(super) fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Zoom) {
            return;
        }
        let settings = app_state::state(cx).settings().clone();
        if let Some(fit) = self.fit_scale(&settings, window) {
            let mut target = self.viewport.view;
            target.reset_fit(fit);
            self.animate_view_to(target, ZOOM_ANIMATION_MS, cx);
        }
    }

    pub(super) fn original_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Zoom) {
            return;
        }
        let mut target = self.viewport.view;
        target.set_original(window.scale_factor());
        self.animate_view_to(target, ZOOM_ANIMATION_MS, cx);
    }

    /// Navigator click-to-jump: ease the pan instead of teleporting.
    pub(super) fn animate_view_pan_to(&mut self, target: ViewState, cx: &mut Context<Self>) {
        self.animate_view_to(target, NAVIGATOR_ANIMATION_MS, cx);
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
