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

use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, FocusHandle, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, RenderImage, ScrollEvent, SharedString, Task,
    WeakEntity, Window, div, prelude::*, px, rgb,
};

use crate::image_document::{CropArea, ImageDocument};
use crate::main_window::MainWindow;
use crate::theme::Palette;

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
const TEXT: u32 = 0xFFFFFF;
const ACCENT: u32 = 0x29B3E7;
const HOVER_TINT: u32 = 0x24;
const BAR_BG: u32 = 0x1C1C1EE6;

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
    rotation: u16,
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
    applied_review: bool,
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
        rotation: u16,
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
            rotation,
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
            applied_review: false,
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
        rotation: u16,
        scale_factor: f32,
        cx: &mut Context<Self>,
    ) {
        self.drop_preview(cx);
        self.main = main;
        self.token = token;
        self.rotation = rotation;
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
        let rotation = self.rotation;
        let color_mode = self.base_document.color_mode;
        let task = cx.background_executor().spawn(async move {
            ImageDocument::load_full(&path, color_mode)
                .and_then(|document| document.rotated(rotation))
        });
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
        let rotation = self.rotation;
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
                            ImageDocument::load_full(&path, color_mode)?.rotated(rotation)?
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

#[cfg(test)]
mod tests {
    use super::save::{disk_changed, overwrite_format};
    use super::*;

    #[test]
    fn review_phase_covers_review_and_saving_stages() {
        assert!(!CropPhase::Editing.is_review());
        assert!(!CropPhase::Applying.is_review());
        assert!(CropPhase::Review.is_review());
        assert!(CropPhase::PreparingOverwrite.is_review());
    }

    fn snapshot_at(x: f32) -> SelectionSnapshot {
        SelectionSnapshot {
            rect: RectF {
                x,
                y: 0.0,
                w: 100.0,
                h: 50.0,
            },
            ratio: CropRatio::Freeform,
        }
    }

    #[test]
    fn selection_history_undoes_and_redoes_whole_states() {
        let mut history = SelectionHistory::default();
        let first = snapshot_at(0.0);
        let second = snapshot_at(10.0);

        history.record(first);
        assert_eq!(
            history.undo(second),
            Some(first),
            "undo returns the state from before the change"
        );
        assert_eq!(
            history.redo(first),
            Some(second),
            "redo restores the state undo left behind"
        );
    }

    #[test]
    fn a_new_edit_drops_the_redo_branch() {
        let mut history = SelectionHistory::default();
        let a = snapshot_at(0.0);
        let b = snapshot_at(10.0);
        let c = snapshot_at(20.0);

        history.record(a);
        assert_eq!(history.undo(b), Some(a));
        // Editing after an undo makes the undone state unreachable again.
        history.record(c);
        assert_eq!(history.redo(b), None);
    }

    #[test]
    fn recording_the_same_state_twice_does_not_add_a_step() {
        let mut history = SelectionHistory::default();
        let a = snapshot_at(0.0);
        let b = snapshot_at(5.0);

        history.record(a);
        history.record(a);
        assert_eq!(history.undo(b), Some(a));
        assert_eq!(
            history.undo(b),
            None,
            "the duplicate record must not survive"
        );
    }

    #[test]
    fn consecutive_nudges_collapse_into_one_history_step() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        let initial = selection.snapshot();
        let mut history = SelectionHistory::default();

        // Holding the right arrow: a repeat every ~30 ms for a second. Only the
        // first press may record, so the run is one undo.
        let start = Instant::now();
        let mut last = None;
        for press in 0..30 {
            let now = start + Duration::from_millis(press * 30);
            if nudge_starts_step(last, now) {
                history.record(selection.snapshot());
            }
            last = Some(now);
            selection.nudge(1.0, 0.0, 1000.0, 500.0);
        }
        let moved = selection.snapshot();
        assert_ne!(
            moved.rect, initial.rect,
            "the run should move the selection"
        );

        assert_eq!(history.undo(moved), Some(initial));
        assert_eq!(
            history.undo(initial),
            None,
            "the 29 later repeats must not be separate steps"
        );
    }

    #[test]
    fn a_pause_ends_the_nudge_run() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        let initial = selection.snapshot();
        let mut history = SelectionHistory::default();
        let start = Instant::now();

        // First run: three quick presses.
        let mut last = None;
        for press in 0..3 {
            let now = start + Duration::from_millis(press * 30);
            if nudge_starts_step(last, now) {
                history.record(selection.snapshot());
            }
            last = Some(now);
            selection.nudge(1.0, 0.0, 1000.0, 500.0);
        }
        let after_first_run = selection.snapshot();

        // After a pause the next press opens a new step.
        let later = start + Duration::from_millis(1200);
        assert!(nudge_starts_step(last, later));
        history.record(selection.snapshot());
        selection.nudge(1.0, 0.0, 1000.0, 500.0);
        let after_second_run = selection.snapshot();
        assert_ne!(after_second_run.rect, after_first_run.rect);

        assert_eq!(history.undo(after_second_run), Some(after_first_run));
        assert_eq!(history.undo(after_first_run), Some(initial));
    }

    #[test]
    fn a_click_that_never_moves_is_not_a_history_step() {
        let mut history = SelectionHistory::default();
        let before = snapshot_at(0.0);
        // pointer_up leaves the rect untouched, so the drag must not be recorded.
        assert!(!history.record_if_changed(before, before));
        assert_eq!(
            history.undo(before),
            None,
            "a plain click must not leave a step that undo would consume"
        );
    }

    #[test]
    fn a_drag_that_moves_the_rect_adds_exactly_one_step() {
        let mut history = SelectionHistory::default();
        let before = snapshot_at(0.0);
        let mut moved = before;
        moved.rect.x = 12.0;
        assert!(history.record_if_changed(before, moved));
        assert_eq!(history.undo(moved), Some(before));
        assert_eq!(history.undo(before), None);
    }

    #[test]
    fn a_command_that_changes_nothing_keeps_the_redo_branch() {
        // Clicking the ratio preset that is already active: the rectangle stays
        // put, so there is no step — and the redo the previous undo armed must
        // survive, or ⇧⌘Z would jump somewhere the user never went.
        let mut history = SelectionHistory::default();
        let initial = snapshot_at(0.0);
        let mut edited = initial;
        edited.rect.x = 10.0;

        history.record(initial);
        assert_eq!(history.undo(edited), Some(initial), "undo arms the redo");

        assert!(
            !history.record_if_changed(initial, initial),
            "a no-op command must not add a step"
        );
        assert_eq!(
            history.redo(initial),
            Some(edited),
            "the redo branch must survive a no-op command"
        );
    }

    #[test]
    fn a_drag_through_pointer_events_records_the_previous_rect() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        let before = selection.snapshot();
        let mut history = SelectionHistory::default();

        selection.pointer_down(500.0, 250.0, 1.0, 1000.0, 500.0, None);
        selection.pointer_move(600.0, 320.0, 1000.0, 500.0);
        selection.pointer_up();
        history.record_if_changed(before, selection.snapshot());

        assert_ne!(selection.rect, before.rect, "the drag should move the rect");
        assert_eq!(history.undo(selection.snapshot()), Some(before));
    }

    #[test]
    fn history_drops_the_oldest_steps_at_the_limit() {
        let mut history = SelectionHistory::default();
        for step in 0..HISTORY_LIMIT + 8 {
            history.record(snapshot_at(step as f32));
        }
        let mut undone = 0;
        while history.undo(snapshot_at(-1.0)).is_some() {
            undone += 1;
        }
        assert_eq!(undone, HISTORY_LIMIT);
    }

    #[test]
    fn ratio_changes_keep_the_selection_centered_and_inside_the_image() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        selection.set_ratio(CropRatio::OneOne, 1000.0, 500.0, 800.0, 400.0);
        assert!((selection.rect.w - selection.rect.h).abs() < 0.01);
        assert!(selection.rect.x >= 0.0 && selection.rect.right() <= 1000.0);
    }

    #[test]
    fn dragging_a_corner_resizes_and_clamps() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        selection.rect = RectF {
            x: 100.0,
            y: 100.0,
            w: 400.0,
            h: 200.0,
        };
        selection.pointer_down(500.0, 300.0, 1.0, 1000.0, 500.0, None);
        selection.pointer_move(2000.0, 2000.0, 1000.0, 500.0);
        assert!(selection.rect.right() <= 1000.0);
        assert!(selection.rect.bottom() <= 500.0);
        assert!(selection.rect.w >= MIN_CROP_PX && selection.rect.h >= MIN_CROP_PX);
    }

    #[test]
    fn clicking_empty_space_keeps_the_previous_selection() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        let before = selection.rect;
        // Outside the frame and its 9px hit tolerance: starts a new selection.
        selection.pointer_down(20.0, 20.0, 1.0, 1000.0, 500.0, None);
        selection.pointer_up();
        assert_eq!(selection.rect, before);
        assert!(selection.area().is_some());
    }

    #[test]
    fn nudging_moves_the_selection_and_stops_at_the_image_edge() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        let before = selection.rect;
        selection.nudge(-5000.0, 0.0, 1000.0, 500.0);
        assert_eq!(selection.rect.x, 0.0);
        assert_eq!((selection.rect.w, selection.rect.h), (before.w, before.h));
        selection.nudge(5.0, -3.0, 1000.0, 500.0);
        assert_eq!(selection.rect.x, 5.0);
        assert_eq!(selection.rect.y, before.y - 3.0);
    }

    #[test]
    fn select_all_fills_the_image_or_respects_a_locked_ratio() {
        let mut selection = CropSelection::default();
        selection.start(1000, 500);
        selection.select_all(1000.0, 500.0, None);
        assert_eq!(
            (
                selection.rect.x,
                selection.rect.y,
                selection.rect.w,
                selection.rect.h
            ),
            (0.0, 0.0, 1000.0, 500.0)
        );
        selection.select_all(1000.0, 500.0, Some(1.0));
        assert!((selection.rect.w - selection.rect.h).abs() < 0.01);
        assert!((selection.rect.x - 250.0).abs() < 0.01);
    }

    #[test]
    fn overwrite_formats_exclude_webp() {
        use std::path::Path;

        assert_eq!(
            overwrite_format(Path::new("a.png")),
            Some(image::ImageFormat::Png)
        );
        assert_eq!(
            overwrite_format(Path::new("a.JPG")),
            Some(image::ImageFormat::Jpeg)
        );
        assert_eq!(
            overwrite_format(Path::new("a.jpeg")),
            Some(image::ImageFormat::Jpeg)
        );
        assert_eq!(overwrite_format(Path::new("a.webp")), None);
        assert_eq!(overwrite_format(Path::new("a.gif")), None);
    }

    #[test]
    fn disk_change_detection_tracks_size_and_mtime() {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-crop-disk-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.png");
        std::fs::write(&path, b"one").unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        let size = metadata.len();
        let modified = metadata.modified().ok();

        assert!(!disk_changed(Some(&metadata), size, modified));

        std::fs::write(&path, b"changed-longer").unwrap();
        let metadata = std::fs::metadata(&path).unwrap();
        assert!(disk_changed(Some(&metadata), size, modified));
        assert!(disk_changed(None, size, modified));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn preview_upgrades_only_when_the_proxy_is_too_small() {
        // A 48MP proxy still covers a 1000x700 preview at 2x backing scale.
        assert!(!needs_full_decode((1000.0, 700.0), 2.0, (6000, 4200), 0.5));
        // Wanting more pixels than the proxy holds triggers the upgrade.
        assert!(needs_full_decode((2000.0, 1400.0), 2.0, (6000, 4200), 0.5));
        // A tiny proxy always needs the full decode.
        assert!(needs_full_decode((500.0, 350.0), 1.0, (6000, 4200), 0.05));
    }

    #[test]
    fn ratios_compute_expected_values() {
        assert_eq!(
            CropRatio::FourThree.value(100.0, 50.0, 50.0, 50.0),
            Some(4.0 / 3.0)
        );
        assert_eq!(CropRatio::Image.value(100.0, 50.0, 10.0, 10.0), Some(2.0));
        assert_eq!(CropRatio::Freeform.value(1.0, 1.0, 1.0, 1.0), None);
    }
}
