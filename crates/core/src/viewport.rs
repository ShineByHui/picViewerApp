//! Pure viewport math for the image viewer.
//!
//! `scale` is the number of logical pixels per source-image pixel. `pan_x` and
//! `pan_y` move the image away from the centred position, in logical pixels.
//! Keeping this module free of GPUI types makes the zoom/pan rules testable.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewState {
    pub scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    /// True while the zoom follows the window size (fit-to-window).
    pub auto_fit: bool,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            auto_fit: true,
        }
    }
}

impl ViewState {
    pub fn reset_fit(&mut self, fit_scale: f32) {
        self.scale = fit_scale.max(0.0001);
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.auto_fit = true;
    }

    pub fn set_original(&mut self, pixel_ratio: f32) {
        self.scale = original_scale(pixel_ratio);
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.auto_fit = false;
    }

    /// Recompute fit while the view is still in auto-fit mode.
    pub fn update_fit(&mut self, fit_scale: f32) {
        if self.auto_fit {
            self.scale = fit_scale.max(0.0001);
        }
    }

    pub fn display_size(&self, image_width: f32, image_height: f32) -> (f32, f32) {
        (
            (image_width * self.scale).max(0.0),
            (image_height * self.scale).max(0.0),
        )
    }

    pub fn origin(
        &self,
        view_width: f32,
        view_height: f32,
        display_width: f32,
        display_height: f32,
    ) -> (f32, f32) {
        (
            (view_width - display_width) / 2.0 + self.pan_x,
            (view_height - display_height) / 2.0 + self.pan_y,
        )
    }

    /// The part of the source image currently inside the viewport, in image
    /// pixels: `(x, y, width, height)`, clamped to the image bounds.
    pub fn visible_rect(
        &self,
        view_width: f32,
        view_height: f32,
        image_width: f32,
        image_height: f32,
    ) -> (f32, f32, f32, f32) {
        let (display_width, display_height) = self.display_size(image_width, image_height);
        let (origin_x, origin_y) =
            self.origin(view_width, view_height, display_width, display_height);
        let x0 = (-origin_x / self.scale).clamp(0.0, image_width);
        let y0 = (-origin_y / self.scale).clamp(0.0, image_height);
        let x1 = ((view_width - origin_x) / self.scale).clamp(0.0, image_width);
        let y1 = ((view_height - origin_y) / self.scale).clamp(0.0, image_height);
        (x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }

    /// Pan so an image-space point lands at the viewport centre (navigator
    /// click-to-jump), then clamp like a manual pan.
    pub fn center_on(
        &mut self,
        x: f32,
        y: f32,
        view_width: f32,
        view_height: f32,
        image_width: f32,
        image_height: f32,
    ) {
        let (display_width, display_height) = self.display_size(image_width, image_height);
        self.pan_x = view_width / 2.0 - x * self.scale - (view_width - display_width) / 2.0;
        self.pan_y = view_height / 2.0 - y * self.scale - (view_height - display_height) / 2.0;
        self.auto_fit = false;
        self.clamp_pan(view_width, view_height, image_width, image_height);
    }

    /// Clamp the pan so the image cannot be dragged completely away from the
    /// viewport. Images smaller than the viewport stay centred.
    pub fn clamp_pan(
        &mut self,
        view_width: f32,
        view_height: f32,
        image_width: f32,
        image_height: f32,
    ) {
        let (display_width, display_height) = self.display_size(image_width, image_height);
        self.pan_x = clamp_axis(self.pan_x, display_width, view_width);
        self.pan_y = clamp_axis(self.pan_y, display_height, view_height);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pan_by(
        &mut self,
        dx: f32,
        dy: f32,
        view_width: f32,
        view_height: f32,
        image_width: f32,
        image_height: f32,
    ) {
        let old_pan_x = self.pan_x;
        let old_pan_y = self.pan_y;
        self.pan_x += dx;
        self.pan_y += dy;
        self.clamp_pan(view_width, view_height, image_width, image_height);
        if (self.pan_x - old_pan_x).abs() > f32::EPSILON
            || (self.pan_y - old_pan_y).abs() > f32::EPSILON
        {
            self.auto_fit = false;
        }
    }

    /// Zoom around a cursor position (viewport coordinates), or around the
    /// viewport centre when `anchor` is `None`.
    #[allow(clippy::too_many_arguments)]
    pub fn zoom_to(
        &mut self,
        new_scale: f32,
        anchor: Option<(f32, f32)>,
        view_width: f32,
        view_height: f32,
        image_width: f32,
        image_height: f32,
        min_scale: f32,
        max_scale: f32,
    ) {
        let new_scale = new_scale.clamp(min_scale, max_scale);
        if (new_scale - self.scale).abs() < f32::EPSILON {
            return;
        }

        if let Some((cursor_x, cursor_y)) = anchor {
            let old_width = image_width * self.scale;
            let old_height = image_height * self.scale;
            let (origin_x, origin_y) = self.origin(view_width, view_height, old_width, old_height);
            let image_x = (cursor_x - origin_x) / self.scale;
            let image_y = (cursor_y - origin_y) / self.scale;

            let new_width = image_width * new_scale;
            let new_height = image_height * new_scale;
            let new_origin_x = (view_width - new_width) / 2.0;
            let new_origin_y = (view_height - new_height) / 2.0;
            self.pan_x = cursor_x - image_x * new_scale - new_origin_x;
            self.pan_y = cursor_y - image_y * new_scale - new_origin_y;
        }

        self.scale = new_scale;
        self.auto_fit = false;
        self.clamp_pan(view_width, view_height, image_width, image_height);
    }

    pub fn zoom_percent(&self, pixel_ratio: f32) -> f32 {
        self.scale * pixel_ratio * 100.0
    }
}

/// Ease-out cubic for view transitions: fast start, gentle settle.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Blend between two view states for an ongoing transition.
///
/// Scale is interpolated geometrically (a constant visual rate for a constant
/// progress rate) and pan linearly, so an anchored zoom stays anchored. `t` is
/// clamped to `0..=1`; the endpoints return the inputs unchanged.
pub fn interpolate_view(from: &ViewState, to: &ViewState, t: f32) -> ViewState {
    if t <= 0.0 {
        return *from;
    }
    if t >= 1.0 {
        return *to;
    }
    let scale = if from.scale > 0.0 && to.scale > 0.0 {
        from.scale * (to.scale / from.scale).powf(t)
    } else {
        from.scale + (to.scale - from.scale) * t
    };
    ViewState {
        scale,
        pan_x: from.pan_x + (to.pan_x - from.pan_x) * t,
        pan_y: from.pan_y + (to.pan_y - from.pan_y) * t,
        // An intermediate frame is a fixed framing, not window-following fit:
        // settling mid-transition must not make `update_fit` snap to a full
        // fit. Endpoints (handled above) still return the inputs verbatim.
        auto_fit: false,
    }
}

/// Coasting state after releasing a pan drag.
///
/// Velocity decays exponentially with time constant [`PanInertia::TIME_CONSTANT`];
/// the image glides about `speed * TIME_CONSTANT` logical pixels in total.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanInertia {
    vx: f32,
    vy: f32,
}

impl PanInertia {
    /// Time constant of the exponential decay, in seconds.
    pub const TIME_CONSTANT: f32 = 0.10;
    /// Releases slower than this do not glide at all (logical px/s).
    pub const MIN_SPEED: f32 = 80.0;
    /// The glide ends once the speed drops below this (logical px/s).
    pub const STOP_SPEED: f32 = 25.0;
    /// Upper bound for a flick's release speed (logical px/s).
    pub const MAX_SPEED: f32 = 6000.0;

    /// Start coasting at the release velocity, or `None` when it is too slow
    /// (or not finite) to be worth animating.
    pub fn new(vx: f32, vy: f32) -> Option<Self> {
        let speed = (vx * vx + vy * vy).sqrt();
        if !speed.is_finite() || speed < Self::MIN_SPEED {
            return None;
        }
        let scale = (Self::MAX_SPEED / speed).min(1.0);
        Some(Self {
            vx: vx * scale,
            vy: vy * scale,
        })
    }

    pub fn velocity(&self) -> (f32, f32) {
        (self.vx, self.vy)
    }

    /// Advance `dt` seconds and return the pan offset for that interval.
    pub fn step(&mut self, dt: f32) -> (f32, f32) {
        let dt = dt.max(0.0);
        let decay = (-dt / Self::TIME_CONSTANT).exp();
        let travel = Self::TIME_CONSTANT * (1.0 - decay);
        let offset = (self.vx * travel, self.vy * travel);
        self.vx *= decay;
        self.vy *= decay;
        offset
    }

    /// Stop an axis whose motion was clamped by the image edge.
    pub fn stop_axis(&mut self, x: bool, y: bool) {
        if x {
            self.vx = 0.0;
        }
        if y {
            self.vy = 0.0;
        }
    }

    pub fn is_active(&self) -> bool {
        let speed = (self.vx * self.vx + self.vy * self.vy).sqrt();
        speed.is_finite() && speed >= Self::STOP_SPEED
    }
}

/// Scale that renders the image at `percent` of its original pixels; the
/// inverse of [`ViewState::zoom_percent`].
pub fn scale_for_percent(percent: f32, pixel_ratio: f32) -> f32 {
    percent.max(1.0) / 100.0 / pixel_ratio.max(0.1)
}

pub fn original_scale(pixel_ratio: f32) -> f32 {
    1.0 / pixel_ratio.max(0.1)
}

/// Scale used when the image should fit the window.
///
/// `crop_mode`: 0 = fit whole image, 1 = fit height, 2 = fit width.
#[allow(clippy::too_many_arguments)]
pub fn fit_scale(
    view_width: f32,
    view_height: f32,
    image_width: f32,
    image_height: f32,
    crop_mode: i32,
    allow_upscale: bool,
    pixel_ratio: f32,
) -> f32 {
    if view_width <= 0.0 || view_height <= 0.0 || image_width <= 0.0 || image_height <= 0.0 {
        return original_scale(pixel_ratio);
    }

    let original = original_scale(pixel_ratio);
    let mut scale = match crop_mode {
        1 => view_height / image_height,
        2 => view_width / image_width,
        _ => (view_width / image_width).min(view_height / image_height),
    };

    if !allow_upscale {
        scale = scale.min(original);
    }

    scale.max(0.0001)
}

/// Inputs for qView's `resizeWindow` decision.
#[derive(Clone, Copy, Debug)]
pub struct WindowSizeInput {
    pub image_width: f32,
    pub image_height: f32,
    /// Full screen size; the min/max percentages are relative to this.
    pub screen_width: f32,
    pub screen_height: f32,
    /// Screen area available to the window (excludes menu bar and dock).
    pub available_width: f32,
    pub available_height: f32,
    /// Window frame decorations: titlebar and borders.
    pub frame_width: f32,
    pub frame_height: f32,
    /// Height of the viewer's own menu bar, which lives inside the content.
    pub menu_height: f32,
    pub min_percentage: f32,
    pub max_percentage: f32,
}

/// Window frame size (content plus decorations) that shows the image at its
/// natural size, clamped by the window-resize percentages.
///
/// Mirrors qView: percentages are taken from the full screen size but bounded
/// by the available area minus the frame and menu bar, so the picture never
/// ends up under the dock or titlebar.
pub fn window_size_for_image(input: WindowSizeInput) -> (f32, f32) {
    let image_width = input.image_width.max(1.0);
    let image_height = input.image_height.max(1.0);
    let screen_width = input.screen_width.max(1.0);
    let screen_height = input.screen_height.max(1.0);
    let available_width = (input.available_width - input.frame_width).max(160.0);
    let available_height =
        (input.available_height - input.frame_height - input.menu_height).max(120.0);

    let min_width = (screen_width * input.min_percentage).min(available_width);
    let min_height = (screen_height * input.min_percentage).min(available_height);
    let max_width = (screen_width * input.max_percentage).min(available_width);
    let max_height = (screen_height * input.max_percentage).min(available_height);

    let mut width = image_width;
    let mut height = image_height;
    if width < min_width && height < min_height {
        let factor = (min_width / width).min(min_height / height);
        width *= factor;
        height *= factor;
    } else if width > max_width || height > max_height {
        let factor = (max_width / width).min(max_height / height);
        width *= factor;
        height *= factor;
    }

    let window_width = (width + input.frame_width).clamp(160.0, screen_width.max(160.0));
    let window_height =
        (height + input.menu_height + input.frame_height).clamp(120.0, screen_height.max(120.0));
    (window_width, window_height)
}

pub fn min_scale(pixel_ratio: f32) -> f32 {
    (original_scale(pixel_ratio) * 0.02).max(0.00001)
}

pub fn max_scale(pixel_ratio: f32, fit_scale: f32, allow_above_window: bool) -> f32 {
    let original = original_scale(pixel_ratio);
    if allow_above_window {
        (original * 32.0).max(fit_scale * 8.0)
    } else {
        fit_scale.max(original)
    }
}

fn clamp_axis(pan: f32, display_length: f32, view_length: f32) -> f32 {
    let limit = ((display_length - view_length) / 2.0).max(0.0);
    pan.clamp(-limit, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(left: f32, right: f32) {
        assert!((left - right).abs() < 0.001, "expected {right}, got {left}");
    }

    #[test]
    fn fit_whole_image_centres_and_scales() {
        let scale = fit_scale(500.0, 500.0, 1000.0, 500.0, 0, true, 2.0);
        approx(scale, 0.5);

        let mut view = ViewState::default();
        view.reset_fit(scale);
        let (width, height) = view.display_size(1000.0, 500.0);
        approx(width, 500.0);
        approx(height, 250.0);
        let (x, y) = view.origin(500.0, 500.0, width, height);
        approx(x, 0.0);
        approx(y, 125.0);
    }

    #[test]
    fn fit_height_and_width_modes_crop_the_other_axis() {
        let height = fit_scale(500.0, 500.0, 1000.0, 500.0, 1, true, 2.0);
        approx(height, 1.0);
        let width = fit_scale(400.0, 500.0, 1000.0, 500.0, 2, true, 2.0);
        approx(width, 0.4);
    }

    #[test]
    fn original_size_uses_logical_pixels() {
        let mut view = ViewState::default();
        view.set_original(2.0);
        approx(view.scale, 0.5);
        approx(view.zoom_percent(2.0), 100.0);
    }

    #[test]
    fn percent_round_trips_through_scale() {
        for ratio in [1.0, 1.5, 2.0] {
            let view = ViewState {
                scale: scale_for_percent(150.0, ratio),
                ..ViewState::default()
            };
            approx(view.zoom_percent(ratio), 150.0);
        }
        // 100% is the original-pixel scale for the display density.
        approx(scale_for_percent(100.0, 2.0), 0.5);
        // Degenerate input is clamped instead of dividing by zero.
        approx(scale_for_percent(0.0, 0.0), 0.1);
    }

    #[test]
    fn scaling_above_window_can_be_disabled() {
        let fit = fit_scale(2000.0, 2000.0, 100.0, 100.0, 0, false, 2.0);
        approx(fit, 0.5);
        let fit = fit_scale(2000.0, 2000.0, 100.0, 100.0, 0, true, 2.0);
        approx(fit, 20.0);
    }

    #[test]
    fn zoom_around_cursor_keeps_the_same_image_pixel() {
        let mut view = ViewState::default();
        view.reset_fit(0.5);
        let cursor = (350.0, 260.0);
        let (origin_x, origin_y) = view.origin(500.0, 500.0, 500.0, 400.0);
        let before = (
            (cursor.0 - origin_x) / view.scale,
            (cursor.1 - origin_y) / view.scale,
        );

        view.zoom_to(1.0, Some(cursor), 500.0, 500.0, 1000.0, 800.0, 0.01, 100.0);

        let (origin_x, origin_y) = view.origin(500.0, 500.0, 1000.0, 800.0);
        let after = (
            (cursor.0 - origin_x) / view.scale,
            (cursor.1 - origin_y) / view.scale,
        );
        approx(before.0, after.0);
        approx(before.1, after.1);
    }

    #[test]
    fn pan_is_clamped_to_the_image_edges() {
        let mut view = ViewState::default();
        view.reset_fit(1.0);
        view.scale = 2.0;
        view.auto_fit = false;
        view.pan_by(10_000.0, -10_000.0, 500.0, 400.0, 500.0, 300.0);
        approx(view.pan_x, 250.0);
        approx(view.pan_y, -100.0);
    }

    #[test]
    fn small_images_stay_centred() {
        let mut view = ViewState::default();
        view.reset_fit(0.2);
        view.pan_by(100.0, 100.0, 800.0, 600.0, 500.0, 300.0);
        approx(view.pan_x, 0.0);
        approx(view.pan_y, 0.0);
    }

    #[test]
    fn visible_rect_covers_the_whole_image_when_fitted() {
        let mut view = ViewState::default();
        view.reset_fit(0.5);
        let (x, y, width, height) = view.visible_rect(500.0, 500.0, 1000.0, 500.0);
        approx(x, 0.0);
        approx(y, 0.0);
        approx(width, 1000.0);
        approx(height, 500.0);
    }

    #[test]
    fn visible_rect_is_the_centred_quarter_at_double_zoom() {
        let mut view = ViewState::default();
        view.reset_fit(1.0);
        view.scale = 2.0;
        view.auto_fit = false;
        let (x, y, width, height) = view.visible_rect(500.0, 400.0, 500.0, 300.0);
        approx(x, 125.0);
        approx(y, 50.0);
        approx(width, 250.0);
        approx(height, 200.0);
    }

    #[test]
    fn visible_rect_follows_the_pan_and_clamps_at_edges() {
        let mut view = ViewState::default();
        view.reset_fit(1.0);
        view.scale = 2.0;
        view.auto_fit = false;
        view.pan_by(10_000.0, 0.0, 500.0, 400.0, 500.0, 300.0);
        let (x, _, width, _) = view.visible_rect(500.0, 400.0, 500.0, 300.0);
        approx(x, 0.0);
        approx(width, 250.0);
    }

    #[test]
    fn center_on_puts_the_point_at_the_viewport_centre() {
        let mut view = ViewState::default();
        view.reset_fit(1.0);
        view.scale = 2.0;
        view.center_on(300.0, 150.0, 500.0, 400.0, 500.0, 300.0);
        let (x, y, width, height) = view.visible_rect(500.0, 400.0, 500.0, 300.0);
        approx(x + width / 2.0, 300.0);
        approx(y + height / 2.0, 150.0);
        assert!(!view.auto_fit);
    }

    #[test]
    fn center_on_clamps_like_a_manual_pan() {
        let mut view = ViewState::default();
        view.reset_fit(1.0);
        view.scale = 2.0;
        view.center_on(0.0, 0.0, 500.0, 400.0, 500.0, 300.0);
        approx(view.pan_x, 250.0);
        approx(view.pan_y, 100.0);
    }

    #[test]
    fn zoom_is_clamped() {
        let mut view = ViewState::default();
        view.reset_fit(0.5);
        view.zoom_to(10_000.0, None, 500.0, 500.0, 1000.0, 500.0, 0.01, 4.0);
        approx(view.scale, 4.0);
    }

    #[test]
    fn fit_update_only_applies_in_auto_fit_mode() {
        let mut view = ViewState::default();
        view.reset_fit(0.5);
        view.update_fit(0.25);
        approx(view.scale, 0.25);
        view.zoom_to(1.0, None, 500.0, 500.0, 1000.0, 500.0, 0.01, 10.0);
        view.update_fit(0.1);
        approx(view.scale, 1.0);
    }

    fn window_input(image: (f32, f32)) -> WindowSizeInput {
        WindowSizeInput {
            image_width: image.0,
            image_height: image.1,
            screen_width: 1920.0,
            screen_height: 1080.0,
            available_width: 1920.0,
            available_height: 1055.0,
            frame_width: 0.0,
            frame_height: 28.0,
            menu_height: 24.0,
            min_percentage: 0.01,
            max_percentage: 1.0,
        }
    }

    #[test]
    fn window_size_deducts_frame_and_menu_bar() {
        let (width, height) = window_size_for_image(window_input((2000.0, 1000.0)));
        // Width is the limit: 1920; the image is 2000x1000 -> 1920x960, plus
        // the 24px menu bar and 28px titlebar.
        approx(width, 1920.0);
        approx(height, 1012.0);
    }

    #[test]
    fn window_size_grows_small_images_to_the_minimum() {
        let mut input = window_input((100.0, 50.0));
        input.min_percentage = 0.5;
        let (width, height) = window_size_for_image(input);
        approx(width, 960.0);
        approx(height, 532.0);
    }

    #[test]
    fn window_size_keeps_images_that_already_fit() {
        let (width, height) = window_size_for_image(window_input((800.0, 600.0)));
        approx(width, 800.0);
        approx(height, 652.0);
    }

    #[test]
    fn interpolate_view_keeps_endpoints_exact_and_blends_geometrically() {
        let from = ViewState {
            scale: 0.25,
            pan_x: -10.0,
            pan_y: 4.0,
            auto_fit: false,
        };
        let to = ViewState {
            scale: 1.0,
            pan_x: 30.0,
            pan_y: -4.0,
            auto_fit: true,
        };
        assert_eq!(interpolate_view(&from, &to, 0.0), from);
        assert_eq!(interpolate_view(&from, &to, 1.0), to);
        assert_eq!(interpolate_view(&from, &to, -3.0), from);
        assert_eq!(interpolate_view(&from, &to, 7.0), to);

        let mid = interpolate_view(&from, &to, 0.5);
        // Geometric midpoint of 0.25 and 1.0 is 0.5.
        approx(mid.scale, 0.5);
        approx(mid.pan_x, 10.0);
        approx(mid.pan_y, 0.0);
        // Mid-transition is a fixed framing, not window-following fit.
        assert!(!mid.auto_fit);
    }

    #[test]
    fn ease_out_cubic_runs_from_zero_to_one() {
        approx(ease_out_cubic(0.0), 0.0);
        approx(ease_out_cubic(1.0), 1.0);
        approx(ease_out_cubic(-1.0), 0.0);
        approx(ease_out_cubic(4.0), 1.0);
        // Ease-out: past halfway of the time already covers most of the way.
        assert!(ease_out_cubic(0.5) > 0.8);
        assert!(ease_out_cubic(0.25) < ease_out_cubic(0.5));
    }

    #[test]
    fn inertia_requires_a_minimum_release_speed() {
        // 50,50 is ~70.7 px/s, just below MIN_SPEED (80).
        assert!(PanInertia::new(50.0, 50.0).is_none());
        assert!(PanInertia::new(0.0, 0.0).is_none());
        assert!(PanInertia::new(f32::NAN, 0.0).is_none());
        assert!(PanInertia::new(100.0, 0.0).is_some());
    }

    #[test]
    fn inertia_clamps_extreme_flicks() {
        let inertia = PanInertia::new(100_000.0, 0.0).unwrap();
        let (vx, vy) = inertia.velocity();
        approx(vx, PanInertia::MAX_SPEED);
        approx(vy, 0.0);
    }

    #[test]
    fn inertia_decays_and_stops() {
        let mut inertia = PanInertia::new(800.0, 0.0).unwrap();
        let (dx, dy) = inertia.step(0.016);
        assert!(dx > 0.0);
        approx(dy, 0.0);
        let (vx, _) = inertia.velocity();
        approx(vx, 800.0 * (-0.016f32 / PanInertia::TIME_CONSTANT).exp());

        let mut total = dx;
        let mut steps = 0;
        while inertia.is_active() && steps < 1000 {
            total += inertia.step(0.016).0;
            steps += 1;
        }
        assert!(!inertia.is_active());
        // Total glide approaches v0 * tau = 80 px, minus the stop-speed tail.
        assert!(total > 76.0 && total <= 80.01, "total glide {total}");
    }

    #[test]
    fn inertia_stops_an_axis_hit_by_the_image_edge() {
        let mut inertia = PanInertia::new(1000.0, 500.0).unwrap();
        inertia.stop_axis(true, false);
        let (vx, vy) = inertia.velocity();
        approx(vx, 0.0);
        approx(vy, 500.0);
        let (dx, dy) = inertia.step(0.016);
        approx(dx, 0.0);
        assert!(dy > 0.0);
    }
}
