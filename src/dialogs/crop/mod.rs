//! Picview-style crop window: a separate window showing the image with a
//! drag-selectable crop frame, aspect-ratio presets and a bottom toolbar.
//! Confirming crops a full-resolution copy in the background and hands it back
//! to the main viewer.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{Bounds, Context, FocusHandle, Pixels, RenderImage, Task, WeakEntity, Window};

use crate::image_document::{CropArea, ImageDocument, ImageOrientation};
use crate::main_window::MainWindow;

mod geometry;
mod render;
mod save;

use geometry::*;

const MAX_IMAGE_WIDTH: f32 = 1000.;
const MAX_IMAGE_HEIGHT: f32 = 700.;
const MIN_IMAGE_WIDTH: f32 = 520.;
const MIN_IMAGE_HEIGHT: f32 = 360.;
const TOOLBAR_HEIGHT: f32 = 52.;
const MIN_CROP_PX: f32 = 8.0;
const NUDGE_PX: f32 = 1.0;
const NUDGE_PX_SHIFT: f32 = 10.0;
/// Colors shared with the quick bar, so both floating bars stay identical.
use crate::theme::overlay::{ACCENT, BAR_BG, HOVER_TINT, LABEL_COLOR as TEXT};

pub fn crop_window_size(document: &ImageDocument) -> (f32, f32) {
    let layout = crop_layout(document);
    (layout.window_width, layout.window_height)
}

/// What the crop window is showing / doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CropPhase {
    #[default]
    Editing,
    /// The selection is being cropped on the background executor.
    Applying,
    /// The cropped result is shown for review.
    Review,
    /// The cropped result is being encoded for the overwrite confirmation.
    PreparingOverwrite,
}

impl CropPhase {
    pub(super) fn is_review(self) -> bool {
        matches!(self, Self::Review | Self::PreparingOverwrite)
    }
}

/// Display-sized preview texture state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PreviewLoad {
    #[default]
    Idle,
    /// The first preview waits for the render pass so it uses the real size.
    Waiting,
    Loading,
}

/// Full-resolution decode used when the proxy is too small for the preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FullPreview {
    #[default]
    Idle,
    Loading,
    /// Do not retry on every render; reset clears it.
    Failed,
}

pub struct CropWindow {
    main: WeakEntity<MainWindow>,
    document: ImageDocument,
    base_document: ImageDocument,
    phase: CropPhase,
    preview_load: PreviewLoad,
    full_preview: FullPreview,
    token: u64,
    /// Bumped whenever this window is reset or hidden, so an overwrite that
    /// finishes after the window moved on does not ask to save the old image.
    overwrite_generation: u64,
    /// Bumped on reset so a crop that finishes after the window was reused
    /// cannot install its result into the new session.
    apply_generation: u64,
    /// Bumped on reset so a late full-resolution preview from the previous
    /// document cannot replace the current one.
    upgrade_generation: u64,
    upgrade_attempts: u64,
    orientation: ImageOrientation,
    layout: CropLayout,
    area: (f32, f32),
    fit: (f32, f32),
    /// Display bounds in logical pixels, refreshed each frame. The "Screen"
    /// aspect preset must use the monitor, not the window's image area.
    screen_size: (f32, f32),
    scale_factor: f32,
    preview: Option<Arc<RenderImage>>,
    preview_generation: u64,
    /// Pending resize-triggered resample; dropping it cancels the timer.
    preview_debounce: Option<Task<()>>,
    /// Suppresses the viewer's arrow-key bindings while this window is key.
    key_interceptor: Option<gpui_kit::Subscription>,
    selection: CropSelection,
    /// Undo/redo for `selection` (⌘Z / ⇧⌘Z).
    history: SelectionHistory,
    /// Selection snapshot taken on mouse-down; committed to the history only if
    /// the drag actually moved the rectangle.
    drag_snapshot: Option<SelectionSnapshot>,
    /// When the arrow key last fired. A held key repeats every few milliseconds,
    /// so the whole hold collapses into one undo step; a pause starts a new one.
    last_nudge: Option<Instant>,
    /// Whether the current nudge run already produced its history step.
    ///
    /// The step is taken at the run's first move rather than its first press: an
    /// arrow key pressed against the edge of the image moves nothing, and
    /// recording that would make the next undo appear to do nothing.
    nudge_recorded: bool,
    ratio_menu_open: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
    /// Last title key written to the native window ("Crop" / "Preview").
    applied_title: &'static str,
    applied_language: String,
    image_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// Rectangle (in the rotated image's pixels) the review document was cut
    /// from. Save-in-place replays it on a colour-preserving decode.
    applied_area: Option<CropArea>,
}

impl CropWindow {
    pub fn new(
        main: WeakEntity<MainWindow>,
        document: ImageDocument,
        token: u64,
        orientation: ImageOrientation,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        let layout = crop_layout(&document);
        let area = (layout.area_width, layout.area_height);
        let fit = (layout.fit_width, layout.fit_height);
        let base_document = document.clone();
        let mut window = Self {
            main,
            document,
            base_document,
            phase: CropPhase::Editing,
            preview_load: PreviewLoad::Waiting,
            full_preview: FullPreview::Idle,
            token,
            overwrite_generation: 0,
            apply_generation: 0,
            upgrade_generation: 0,
            upgrade_attempts: 0,
            orientation,
            layout,
            area,
            fit,
            screen_size: (0.0, 0.0),
            scale_factor,
            preview: None,
            preview_generation: 0,
            preview_debounce: None,
            key_interceptor: None,
            selection: CropSelection::default(),
            history: SelectionHistory::default(),
            drag_snapshot: None,
            last_nudge: None,
            nudge_recorded: false,
            ratio_menu_open: false,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_title: "",
            applied_language: crate::i18n::language(),
            image_bounds: Rc::new(RefCell::new(None)),
            applied_area: None,
        };
        window
            .selection
            .start(window.document.meta.width, window.document.meta.height);
        window
    }

    pub fn reset(
        &mut self,
        main: WeakEntity<MainWindow>,
        document: ImageDocument,
        token: u64,
        orientation: ImageOrientation,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        self.drop_preview(cx);
        self.main = main;
        self.token = token;
        self.orientation = orientation;
        self.layout = crop_layout(&document);
        self.area = (self.layout.area_width, self.layout.area_height);
        self.fit = (self.layout.fit_width, self.layout.fit_height);
        self.scale_factor = scale_factor;
        self.selection
            .start(document.meta.width, document.meta.height);
        self.history.reset();
        self.drag_snapshot = None;
        self.end_nudge_run();
        self.base_document = document.clone();
        self.document = document;
        self.applied_area = None;
        self.phase = CropPhase::Editing;
        crate::windows::set_crop_review(cx, false);
        self.apply_generation = self.apply_generation.wrapping_add(1);
        self.overwrite_generation = self.overwrite_generation.wrapping_add(1);
        self.ratio_menu_open = false;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.preview_load = PreviewLoad::Waiting;
        self.upgrade_generation = self.upgrade_generation.wrapping_add(1);
        self.full_preview = FullPreview::Idle;
        self.upgrade_attempts = 0;
        cx.notify();
    }

    /// Test/snapshot helper: jump straight to the post-crop review stage.
    #[doc(hidden)]
    pub fn preview_review(&mut self, cx: &mut Context<Self>) {
        let Some(area) = self.selection.area() else {
            return;
        };
        let Ok(document) = self.base_document.cropped(area) else {
            return;
        };
        let width = document.meta.width.max(1) as f32;
        let height = document.meta.height.max(1) as f32;
        let scale = (self.area.0 / width).min(self.area.1 / height).min(1.0);
        self.fit = (width * scale, height * scale);
        self.document = document;
        self.applied_area = Some(area);
        self.phase = CropPhase::Review;
        crate::windows::set_crop_review(cx, true);
        self.drop_preview(cx);
        self.request_preview(cx);
        cx.notify();
    }

    fn drop_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(image) = self.preview.take() {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    fn request_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_debounce = None;
        self.preview_load = PreviewLoad::Idle;
        let Some(frame) = self.document.first_render() else {
            return;
        };
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let width = (self.fit.0 * self.scale_factor).round().max(1.0) as u32;
        let height = (self.fit.1 * self.scale_factor).round().max(1.0) as u32;
        let generation = self.preview_generation;
        let resample = crate::resample::Resample::from_filtering_enabled(
            crate::app_state::state(cx).settings().filtering_enabled,
        );
        self.preview_load = PreviewLoad::Loading;
        let task = cx.background_executor().spawn(async move {
            crate::resample::resize_frame_image(&*frame, width, height, resample)
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.preview_generation != generation {
                    return;
                }
                this.preview_load = PreviewLoad::Idle;
                if let Some(image) = image {
                    this.preview = Some(crate::frame_bridge::gpu(&image));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Replace a downscaled proxy with the full decode when the window needs
    /// more pixels than the proxy holds. The upgrade also feeds `apply`, so a
    /// confirm after it lands does not reload the file a second time.
    fn maybe_request_full_preview(&mut self, cx: &mut Context<Self>) {
        if self.full_preview != FullPreview::Idle
            || !self.document.is_proxy()
            || !self.preview_needs_full()
        {
            return;
        }
        let Some(path) = self.base_document.origin.file_path().map(PathBuf::from) else {
            return;
        };
        self.upgrade_generation = self.upgrade_generation.wrapping_add(1);
        let generation = self.upgrade_generation;
        self.full_preview = FullPreview::Loading;
        self.upgrade_attempts = self.upgrade_attempts.wrapping_add(1);
        let orientation = self.orientation;
        let color_mode = self.base_document.color_mode;
        let task = cx
            .background_executor()
            .spawn(async move { orientation.apply(ImageDocument::load_full(&path, color_mode)?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.upgrade_generation != generation {
                    return;
                }
                this.full_preview = FullPreview::Idle;
                let document = match result {
                    Ok(document) => document,
                    Err(error) => {
                        crate::log_debug!("crop preview upgrade failed: {error:?}");
                        this.full_preview = FullPreview::Failed;
                        return;
                    }
                };
                if this.phase.is_review() {
                    return;
                }
                this.base_document = document.clone();
                this.document = document;
                this.drop_preview(cx);
                this.request_preview(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the preview texture (fit × backing scale) is asking for more
    /// detail than the proxy decode holds.
    fn preview_needs_full(&self) -> bool {
        needs_full_decode(
            self.fit,
            self.scale_factor,
            (self.document.meta.width, self.document.meta.height),
            self.document.proxy_scale(),
        )
    }

    /// Debounced resample for window resizes. The delayed call reads the final
    /// `fit`, so only the last size in a burst costs a resample.
    fn schedule_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_debounce.is_some() {
            return;
        }
        self.preview_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.preview_debounce = None;
                this.request_preview(cx);
            });
        }));
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.phase != CropPhase::Editing || self.preview.is_none() {
            return;
        }
        let Some(area) = self.selection.area() else {
            return;
        };
        let document = self.document.clone();
        let orientation = self.orientation;
        let color_mode = document.color_mode;
        let path = document.origin.file_path().map(PathBuf::from);
        let needs_full = document.is_proxy();
        self.phase = CropPhase::Applying;
        let generation = self.apply_generation;
        cx.notify();
        let task =
            cx.background_executor()
                .spawn_with_priority(gpui_kit::Priority::High, async move {
                    let base = match (needs_full, path) {
                        (true, Some(path)) => {
                            orientation.apply(ImageDocument::load_full(&path, color_mode)?)?
                        }
                        // Memory images have no file to reload; crop the decode we have.
                        _ => document,
                    };
                    let cropped = base.cropped(area)?;
                    Ok::<_, crate::errors::ImageError>((base, cropped))
                });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.apply_generation != generation {
                    return;
                }
                this.phase = CropPhase::Editing;
                match result {
                    Ok((base, document)) => {
                        let width = document.meta.width.max(1) as f32;
                        let height = document.meta.height.max(1) as f32;
                        let scale = (this.area.0 / width).min(this.area.1 / height).min(1.0);
                        this.fit = (width * scale, height * scale);
                        // Keep the full decode for "back to selection" and
                        // discard any preview upgrade still in flight.
                        this.base_document = base;
                        this.document = document;
                        this.applied_area = Some(area);
                        this.upgrade_generation = this.upgrade_generation.wrapping_add(1);
                        this.full_preview = FullPreview::Idle;
                        this.phase = CropPhase::Review;
                        crate::windows::set_crop_review(cx, true);
                        this.ratio_menu_open = false;
                        this.drop_preview(cx);
                        this.request_preview(cx);
                    }
                    Err(error) => {
                        crate::windows::open_alert(
                            cx,
                            crate::ui::error_text::image_message(&error),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn recrop(&mut self, cx: &mut Context<Self>) {
        if !self.phase.is_review() {
            return;
        }
        self.phase = CropPhase::Editing;
        crate::windows::set_crop_review(cx, false);
        self.document = self.base_document.clone();
        let width = self.document.meta.width.max(1) as f32;
        let height = self.document.meta.height.max(1) as f32;
        // Match `apply()` and the render pass: never upscale a small image past
        // 100% when returning from the review stage to the selection frame.
        let scale = (self.area.0 / width).min(self.area.1 / height).min(1.0);
        self.fit = (width * scale, height * scale);
        self.ratio_menu_open = false;
        self.drop_preview(cx);
        self.request_preview(cx);
        cx.notify();
    }

    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Background work finishes into this window; keep it open until the
        // result lands.
        if matches!(
            self.phase,
            CropPhase::Applying | CropPhase::PreparingOverwrite
        ) {
            return;
        }
        if self.ratio_menu_open {
            self.ratio_menu_open = false;
            cx.notify();
        } else if self.phase.is_review() {
            self.recrop(cx);
        } else {
            self.close(window, cx);
        }
    }

    fn handle_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase == CropPhase::PreparingOverwrite {
            return;
        }
        if self.phase.is_review() {
            self.save_review_as(window, cx);
        } else {
            self.apply(cx);
        }
    }

    /// Whether this window is the crop session for `main`.
    pub fn is_bound_to(&self, main: &WeakEntity<MainWindow>) -> bool {
        match (self.main.upgrade(), main.upgrade()) {
            (Some(current), Some(requested)) => current.entity_id() == requested.entity_id(),
            _ => false,
        }
    }

    /// Test-only view of the selection as `(x, y, width, height)`.
    #[doc(hidden)]
    pub fn selection_for_test(&self) -> Option<(u32, u32, u32, u32)> {
        self.selection
            .area()
            .map(|area| (area.x, area.y, area.width, area.height))
    }

    /// Test-only view of the current stage.
    #[doc(hidden)]
    pub fn review_for_test(&self) -> bool {
        self.phase.is_review()
    }

    /// Test-only view of whether the preview is still a downscaled proxy.
    #[doc(hidden)]
    pub fn is_proxy_for_test(&self) -> bool {
        self.document.is_proxy()
    }

    /// Test-only view of the failed full-resolution upgrade.
    #[doc(hidden)]
    pub fn upgrade_failed_for_test(&self) -> bool {
        self.full_preview == FullPreview::Failed
    }

    /// Test-only count of full-resolution decode attempts.
    #[doc(hidden)]
    pub fn upgrade_attempts_for_test(&self) -> u64 {
        self.upgrade_attempts
    }

    /// Test-only entry point for the overwrite path.
    #[doc(hidden)]
    pub fn overwrite_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overwrite_review(window, cx);
    }

    fn nudge_selection(&mut self, key: &str, step: f32, cx: &mut Context<Self>) {
        if self.phase != CropPhase::Editing {
            return;
        }
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let (dx, dy) = match key {
            "left" => (-step, 0.0),
            "right" => (step, 0.0),
            "up" => (0.0, -step),
            _ => (0.0, step),
        };
        // A held key repeats every few milliseconds: only the first press of a
        // run records, so "undo" means "undo my adjustment", not "undo one
        // pixel". Every press refreshes the timestamp so a long hold stays one
        // step no matter how long it lasts.
        let now = Instant::now();
        if nudge_starts_step(self.last_nudge, now) {
            // A new run owes the history one step, but it is taken at the run's
            // first move: pressed against the selection's edge nothing changes,
            // and recording that would make the next undo do nothing.
            self.nudge_recorded = false;
        }
        self.last_nudge = Some(now);
        let before = self.selection.snapshot();
        self.selection.nudge(dx, dy, image_width, image_height);
        if !self.nudge_recorded {
            self.nudge_recorded = self
                .history
                .record_if_changed(before, self.selection.snapshot());
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.phase != CropPhase::Editing {
            return;
        }
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let ratio = self.selection.ratio.value(
            image_width,
            image_height,
            self.screen_size.0,
            self.screen_size.1,
        );
        let before = self.selection.snapshot();
        self.selection.select_all(image_width, image_height, ratio);
        // ⌘A on an already-complete selection is not a step.
        self.history
            .record_if_changed(before, self.selection.snapshot());
        self.end_nudge_run();
        self.ratio_menu_open = false;
        cx.notify();
    }

    /// Close the current nudge run: the next arrow press opens a fresh step.
    fn end_nudge_run(&mut self) {
        self.last_nudge = None;
        self.nudge_recorded = false;
    }

    /// ⌘Z (undo) and ⇧⌘Z (redo) for the selection rectangle.
    fn undo_selection(&mut self, redo: bool, cx: &mut Context<Self>) {
        if self.phase != CropPhase::Editing {
            return;
        }
        let current = self.selection.snapshot();
        let restored = if redo {
            self.history.redo(current)
        } else {
            self.history.undo(current)
        };
        if let Some(snapshot) = restored {
            self.selection.restore(snapshot);
            // Undo/redo is a step of its own: the next arrow press must open a
            // fresh history step instead of folding into the nudge run that was
            // interrupted. Otherwise that nudge records nothing, leaves the redo
            // branch armed, and a later redo jumps to a state the user never
            // asked for.
            self.end_nudge_run();
            cx.notify();
        }
    }

    fn pointer_to_image(&self, position: gpui_kit::Point<Pixels>) -> Option<(f32, f32)> {
        let bounds = *self.image_bounds.borrow();
        let bounds = bounds?;
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let scale = (self.fit.0 / image_width).max(0.0001);
        let origin_x = (bounds.size.width.as_f32() - self.fit.0) / 2.0;
        let origin_y = (bounds.size.height.as_f32() - self.fit.1) / 2.0;
        let x = (position.x.as_f32() - bounds.origin.x.as_f32() - origin_x) / scale;
        let y = (position.y.as_f32() - bounds.origin.y.as_f32() - origin_y) / scale;
        (x >= 0.0 && y >= 0.0 && x <= image_width && y <= image_height).then_some((x, y))
    }
}

#[cfg(test)]
mod tests;
