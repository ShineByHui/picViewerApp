//! Picview-style crop window: a separate window showing the image with a
//! drag-selectable crop frame, aspect-ratio presets and a bottom toolbar.
//! Confirming crops a full-resolution copy in the background and hands it back
//! to the main viewer.

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, FocusHandle, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, RenderImage, ScrollEvent, SharedString, Task,
    WeakEntity, Window, div, prelude::*, px, rgb,
};

use crate::image_document::{CropArea, ImageDocument};
use crate::main_window::MainWindow;
use crate::theme::Palette;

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CropRatio {
    #[default]
    Freeform,
    Image,
    Screen,
    OneOne,
    FourThree,
    ThreeFour,
    ThreeTwo,
    TwoThree,
    SixteenNine,
    NineSixteen,
    TwoOne,
    OneTwo,
}

impl CropRatio {
    const ALL: [Self; 12] = [
        Self::Freeform,
        Self::Image,
        Self::Screen,
        Self::OneOne,
        Self::FourThree,
        Self::ThreeFour,
        Self::ThreeTwo,
        Self::TwoThree,
        Self::SixteenNine,
        Self::NineSixteen,
        Self::TwoOne,
        Self::OneTwo,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Freeform => "Freeform",
            Self::Image => "Image Ratio",
            Self::Screen => "Screen Ratio",
            Self::OneOne => "1:1",
            Self::FourThree => "4:3",
            Self::ThreeFour => "3:4",
            Self::ThreeTwo => "3:2",
            Self::TwoThree => "2:3",
            Self::SixteenNine => "16:9",
            Self::NineSixteen => "9:16",
            Self::TwoOne => "2:1",
            Self::OneTwo => "1:2",
        }
    }

    fn value(
        self,
        image_width: f32,
        image_height: f32,
        display_width: f32,
        display_height: f32,
    ) -> Option<f32> {
        let ratio = match self {
            Self::Freeform => return None,
            Self::Image => image_width / image_height,
            Self::Screen => display_width / display_height,
            Self::OneOne => 1.0,
            Self::FourThree => 4.0 / 3.0,
            Self::ThreeFour => 3.0 / 4.0,
            Self::ThreeTwo => 3.0 / 2.0,
            Self::TwoThree => 2.0 / 3.0,
            Self::SixteenNine => 16.0 / 9.0,
            Self::NineSixteen => 9.0 / 16.0,
            Self::TwoOne => 2.0,
            Self::OneTwo => 0.5,
        };
        (ratio.is_finite() && ratio > 0.0).then_some(ratio)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn right(self) -> f32 {
        self.x + self.w
    }

    fn bottom(self) -> f32 {
        self.y + self.h
    }

    fn center(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn clamped(self, image_width: f32, image_height: f32) -> Self {
        let w = self
            .w
            .clamp(MIN_CROP_PX.min(image_width), image_width.max(1.0));
        let h = self
            .h
            .clamp(MIN_CROP_PX.min(image_height), image_height.max(1.0));
        Self {
            x: self.x.clamp(0.0, (image_width - w).max(0.0)),
            y: self.y.clamp(0.0, (image_height - h).max(0.0)),
            w,
            h,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CropHandle {
    Move,
    New,
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

fn resize_cursor(handle: CropHandle) -> CursorStyle {
    match handle {
        CropHandle::NorthWest | CropHandle::SouthEast => CursorStyle::ResizeUpLeftDownRight,
        CropHandle::NorthEast | CropHandle::SouthWest => CursorStyle::ResizeUpRightDownLeft,
        CropHandle::North | CropHandle::South => CursorStyle::ResizeUpDown,
        CropHandle::West | CropHandle::East => CursorStyle::ResizeLeftRight,
        CropHandle::Move | CropHandle::New => CursorStyle::Crosshair,
    }
}

/// Whether the preview texture (fit × backing scale) needs more pixels than
/// the proxy decode holds.
fn needs_full_decode(
    fit: (f32, f32),
    scale_factor: f32,
    image_size: (u32, u32),
    proxy_scale: f32,
) -> bool {
    let decoded_width = image_size.0 as f32 * proxy_scale;
    let decoded_height = image_size.1 as f32 * proxy_scale;
    fit.0 * scale_factor > decoded_width * 1.1 || fit.1 * scale_factor > decoded_height * 1.1
}

/// Formats whose overwrite path re-encodes in-place. WebP is excluded: the
/// `image` crate only has a lossless encoder, which can balloon a lossy source.
fn overwrite_format(path: &std::path::Path) -> Option<image::ImageFormat> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(image::ImageFormat::Png),
        "jpg" | "jpeg" => Some(image::ImageFormat::Jpeg),
        _ => None,
    }
}

/// Whether the file on disk still matches what was decoded when it was opened.
fn disk_changed(
    metadata: Option<&std::fs::Metadata>,
    size: u64,
    modified: Option<std::time::SystemTime>,
) -> bool {
    !metadata.is_some_and(|metadata| metadata.len() == size && metadata.modified().ok() == modified)
}

/// Failure of the background encode/prepare step, split so the UI can show a
/// translated message for the common case.
enum OverwriteError {
    ReadOnly,
    CropUnreadable,
    Encode(String),
}

#[derive(Clone, Copy, Debug)]
struct CropDrag {
    handle: CropHandle,
    start: (f32, f32),
    original: RectF,
    ratio: Option<f32>,
}

#[derive(Default)]
struct CropSelection {
    rect: RectF,
    ratio: CropRatio,
    drag: Option<CropDrag>,
}

impl CropSelection {
    fn start(&mut self, image_width: u32, image_height: u32) {
        let width = image_width.max(1) as f32;
        let height = image_height.max(1) as f32;
        let crop_width = (width * 0.8).max(MIN_CROP_PX).min(width);
        let crop_height = (height * 0.8).max(MIN_CROP_PX).min(height);
        self.rect = RectF {
            x: (width - crop_width) / 2.0,
            y: (height - crop_height) / 2.0,
            w: crop_width,
            h: crop_height,
        };
        self.ratio = CropRatio::Freeform;
        self.drag = None;
    }

    fn set_ratio(
        &mut self,
        ratio: CropRatio,
        image_width: f32,
        image_height: f32,
        display_width: f32,
        display_height: f32,
    ) {
        self.ratio = ratio;
        let Some(value) = ratio.value(image_width, image_height, display_width, display_height)
        else {
            return;
        };
        let (cx, cy) = self.rect.center();
        let mut width = self.rect.w.max(MIN_CROP_PX);
        let mut height = width / value;
        if height > image_height {
            height = image_height;
            width = height * value;
        }
        if width > image_width {
            width = image_width;
            height = width / value;
        }
        let width = width.min(image_width).max(MIN_CROP_PX.min(image_width));
        let height = height.min(image_height).max(MIN_CROP_PX.min(image_height));
        self.rect = RectF {
            x: (cx - width / 2.0).clamp(0.0, (image_width - width).max(0.0)),
            y: (cy - height / 2.0).clamp(0.0, (image_height - height).max(0.0)),
            w: width,
            h: height,
        };
    }

    fn handle_at(&self, x: f32, y: f32, tolerance: f32) -> CropHandle {
        let rect = self.rect;
        let near_left = (x - rect.x).abs() <= tolerance;
        let near_right = (x - rect.right()).abs() <= tolerance;
        let near_top = (y - rect.y).abs() <= tolerance;
        let near_bottom = (y - rect.bottom()).abs() <= tolerance;
        let inside_x = x >= rect.x && x <= rect.right();
        let inside_y = y >= rect.y && y <= rect.bottom();
        match (near_left, near_right, near_top, near_bottom) {
            (true, _, true, _) => CropHandle::NorthWest,
            (_, true, true, _) => CropHandle::NorthEast,
            (true, _, _, true) => CropHandle::SouthWest,
            (_, true, _, true) => CropHandle::SouthEast,
            (true, _, _, _) if inside_y => CropHandle::West,
            (_, true, _, _) if inside_y => CropHandle::East,
            (_, _, true, _) if inside_x => CropHandle::North,
            (_, _, _, true) if inside_x => CropHandle::South,
            _ if inside_x && inside_y => CropHandle::Move,
            _ => CropHandle::New,
        }
    }

    fn pointer_down(
        &mut self,
        x: f32,
        y: f32,
        scale: f32,
        image_width: f32,
        image_height: f32,
        ratio: Option<f32>,
    ) {
        let tolerance = 9.0 / scale.max(0.0001);
        let handle = self.handle_at(x, y, tolerance);
        let x = x.clamp(0.0, image_width);
        let y = y.clamp(0.0, image_height);
        // Keep the current rect visible until the pointer actually moves; a
        // click that never becomes a drag then leaves it untouched.
        self.drag = Some(CropDrag {
            handle,
            start: (x, y),
            original: self.rect,
            ratio,
        });
    }

    fn pointer_move(&mut self, x: f32, y: f32, image_width: f32, image_height: f32) {
        let Some(drag) = self.drag else {
            return;
        };
        let rect = match drag.handle {
            CropHandle::Move => {
                let dx = x - drag.start.0;
                let dy = y - drag.start.1;
                RectF {
                    x: drag.original.x + dx,
                    y: drag.original.y + dy,
                    ..drag.original
                }
            }
            CropHandle::New => {
                let mut width = (x - drag.start.0).abs();
                let mut height = (y - drag.start.1).abs();
                if let Some(ratio) = drag.ratio {
                    if width / height.max(0.0001) > ratio {
                        width = height * ratio;
                    } else {
                        height = width / ratio;
                    }
                }
                let rect_x = if x >= drag.start.0 {
                    drag.start.0
                } else {
                    drag.start.0 - width
                };
                let rect_y = if y >= drag.start.1 {
                    drag.start.1
                } else {
                    drag.start.1 - height
                };
                RectF {
                    x: rect_x,
                    y: rect_y,
                    w: width,
                    h: height,
                }
            }
            _ => resize_rect(drag, x, y),
        };
        self.rect = rect.clamped(image_width, image_height);
    }

    fn pointer_up(&mut self) {
        if let Some(drag) = self.drag
            && matches!(drag.handle, CropHandle::New)
            && (self.rect.w < MIN_CROP_PX || self.rect.h < MIN_CROP_PX)
        {
            self.rect = drag.original;
        }
        self.drag = None;
    }

    fn nudge(&mut self, dx: f32, dy: f32, image_width: f32, image_height: f32) {
        self.rect = RectF {
            x: self.rect.x + dx,
            y: self.rect.y + dy,
            ..self.rect
        }
        .clamped(image_width, image_height);
    }

    /// Select the whole image, or the largest centred rect that fits the
    /// locked aspect ratio.
    fn select_all(&mut self, image_width: f32, image_height: f32, ratio: Option<f32>) {
        let Some(ratio) = ratio else {
            self.rect = RectF {
                x: 0.0,
                y: 0.0,
                w: image_width,
                h: image_height,
            };
            return;
        };
        let (width, height) = if image_width / image_height > ratio {
            (image_height * ratio, image_height)
        } else {
            (image_width, image_width / ratio)
        };
        self.rect = RectF {
            x: (image_width - width) / 2.0,
            y: (image_height - height) / 2.0,
            w: width,
            h: height,
        };
    }

    fn area(&self) -> Option<CropArea> {
        let x = self.rect.x.round().max(0.0) as u32;
        let y = self.rect.y.round().max(0.0) as u32;
        let width = self.rect.w.round().max(0.0) as u32;
        let height = self.rect.h.round().max(0.0) as u32;
        (width >= 2 && height >= 2).then_some(CropArea {
            x,
            y,
            width,
            height,
        })
    }
}

fn resize_rect(drag: CropDrag, x: f32, y: f32) -> RectF {
    let rect = drag.original;
    let (mut left, mut right) = (rect.x, rect.right());
    let (mut top, mut bottom) = (rect.y, rect.bottom());
    match drag.handle {
        CropHandle::West | CropHandle::NorthWest | CropHandle::SouthWest => left = x,
        CropHandle::East | CropHandle::NorthEast | CropHandle::SouthEast => right = x,
        _ => {}
    }
    match drag.handle {
        CropHandle::North | CropHandle::NorthWest | CropHandle::NorthEast => top = y,
        CropHandle::South | CropHandle::SouthWest | CropHandle::SouthEast => bottom = y,
        _ => {}
    }
    let (mut x0, mut x1) = if left <= right {
        (left, right)
    } else {
        (right, left)
    };
    let (mut y0, mut y1) = if top <= bottom {
        (top, bottom)
    } else {
        (bottom, top)
    };
    if x1 - x0 < MIN_CROP_PX {
        if left <= right {
            x1 = x0 + MIN_CROP_PX;
        } else {
            x0 = x1 - MIN_CROP_PX;
        }
    }
    if y1 - y0 < MIN_CROP_PX {
        if top <= bottom {
            y1 = y0 + MIN_CROP_PX;
        } else {
            y0 = y1 - MIN_CROP_PX;
        }
    }

    if let Some(ratio) = drag.ratio {
        let mut width = x1 - x0;
        let mut height = y1 - y0;
        match drag.handle {
            CropHandle::West | CropHandle::East => {
                height = width / ratio;
                let center = (y0 + y1) / 2.0;
                y0 = center - height / 2.0;
                y1 = center + height / 2.0;
            }
            CropHandle::North | CropHandle::South => {
                width = height * ratio;
                let center = (x0 + x1) / 2.0;
                x0 = center - width / 2.0;
                x1 = center + width / 2.0;
            }
            _ => {
                if width / height.max(0.0001) > ratio {
                    width = height * ratio;
                } else {
                    height = width / ratio;
                }
                match drag.handle {
                    CropHandle::NorthWest | CropHandle::SouthWest => x0 = x1 - width,
                    _ => x1 = x0 + width,
                }
                match drag.handle {
                    CropHandle::NorthWest | CropHandle::NorthEast => y0 = y1 - height,
                    _ => y1 = y0 + height,
                }
            }
        }
    }

    RectF {
        x: x0.min(x1),
        y: y0.min(y1),
        w: (x1 - x0).abs(),
        h: (y1 - y0).abs(),
    }
}

struct CropLayout {
    window_width: f32,
    window_height: f32,
    area_width: f32,
    area_height: f32,
    fit_width: f32,
    fit_height: f32,
}

fn crop_layout(document: &ImageDocument) -> CropLayout {
    let image_width = document.meta.width.max(1) as f32;
    let image_height = document.meta.height.max(1) as f32;
    let scale = (MAX_IMAGE_WIDTH / image_width)
        .min(MAX_IMAGE_HEIGHT / image_height)
        .min(1.0);
    let fit_width = image_width * scale;
    let fit_height = image_height * scale;
    let area_width = fit_width.clamp(MIN_IMAGE_WIDTH, MAX_IMAGE_WIDTH);
    let area_height = fit_height.clamp(MIN_IMAGE_HEIGHT, MAX_IMAGE_HEIGHT);
    CropLayout {
        window_width: area_width,
        window_height: area_height + TOOLBAR_HEIGHT,
        area_width,
        area_height,
        fit_width,
        fit_height,
    }
}

pub fn crop_window_size(document: &ImageDocument) -> (f32, f32) {
    let layout = crop_layout(document);
    (layout.window_width, layout.window_height)
}

pub struct CropWindow {
    main: WeakEntity<MainWindow>,
    document: ImageDocument,
    base_document: ImageDocument,
    review: bool,
    applying: bool,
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
    upgrade_inflight: bool,
    /// A failed full decode must not be retried on every render.
    upgrade_failed: bool,
    upgrade_attempts: u64,
    /// The cropped result is being encoded for the overwrite confirmation.
    preparing_overwrite: bool,
    rotation: u16,
    layout: CropLayout,
    area: (f32, f32),
    fit: (f32, f32),
    scale_factor: f32,
    preview: Option<Arc<RenderImage>>,
    loading: bool,
    preview_generation: u64,
    /// First preview of a document waits for the render pass so it is built at
    /// the real window size instead of the creation-time restore size.
    needs_preview: bool,
    /// Pending resize-triggered resample; dropping it cancels the timer.
    preview_debounce: Option<Task<()>>,
    /// Suppresses the viewer's arrow-key bindings while this window is key.
    key_interceptor: Option<gpui_kit::Subscription>,
    selection: CropSelection,
    ratio_menu_open: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_review: bool,
    applied_language: String,
    image_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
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
            review: false,
            applying: false,
            token,
            overwrite_generation: 0,
            apply_generation: 0,
            upgrade_generation: 0,
            upgrade_inflight: false,
            upgrade_failed: false,
            upgrade_attempts: 0,
            preparing_overwrite: false,
            rotation,
            layout,
            area,
            fit,
            scale_factor,
            preview: None,
            loading: false,
            preview_generation: 0,
            needs_preview: true,
            preview_debounce: None,
            key_interceptor: None,
            selection: CropSelection::default(),
            ratio_menu_open: false,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_review: false,
            applied_language: crate::i18n::language(),
            image_bounds: Rc::new(RefCell::new(None)),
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
        self.base_document = document.clone();
        self.document = document;
        self.review = false;
        crate::windows::set_crop_review(cx, false);
        self.applying = false;
        self.preparing_overwrite = false;
        self.apply_generation = self.apply_generation.wrapping_add(1);
        self.overwrite_generation = self.overwrite_generation.wrapping_add(1);
        self.loading = false;
        self.ratio_menu_open = false;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.upgrade_generation = self.upgrade_generation.wrapping_add(1);
        self.upgrade_inflight = false;
        self.upgrade_failed = false;
        self.upgrade_attempts = 0;
        self.needs_preview = true;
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
        self.review = true;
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
        self.needs_preview = false;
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
        self.loading = true;
        let task = cx.background_executor().spawn(async move {
            crate::resample::resize_frame_image(&*frame, width, height, resample)
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.preview_generation != generation {
                    return;
                }
                this.loading = false;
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
        if self.upgrade_inflight
            || self.upgrade_failed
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
        self.upgrade_inflight = true;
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
                this.upgrade_inflight = false;
                let document = match result {
                    Ok(document) => document,
                    Err(error) => {
                        crate::log_debug!("crop preview upgrade failed: {error:?}");
                        this.upgrade_failed = true;
                        return;
                    }
                };
                if this.review {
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
        if self.review || self.applying || self.preview.is_none() {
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
        self.applying = true;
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
                this.applying = false;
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
                        this.upgrade_generation = this.upgrade_generation.wrapping_add(1);
                        this.upgrade_inflight = false;
                        this.review = true;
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
        if !self.review || self.applying {
            return;
        }
        self.review = false;
        crate::windows::set_crop_review(cx, false);
        self.document = self.base_document.clone();
        let width = self.document.meta.width.max(1) as f32;
        let height = self.document.meta.height.max(1) as f32;
        let scale = (self.area.0 / width).min(self.area.1 / height);
        self.fit = (width * scale, height * scale);
        self.ratio_menu_open = false;
        self.drop_preview(cx);
        self.request_preview(cx);
        cx.notify();
    }

    fn save_review_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.review {
            return;
        }
        let document = self.document.clone();
        let source = self.base_document.origin.file_path().map(PathBuf::from);
        let main = self.main.clone();
        let handle = window.window_handle();
        // Keep the review on screen until the export actually succeeds; a
        // cancelled or failed dialog leaves the user right where they were.
        crate::windows::open_export_window(
            cx,
            document,
            source,
            0,
            0,
            Some("-cropped"),
            Some(Box::new(
                move |cx: &mut gpui_kit::App, saved: &std::path::Path| {
                    let _ =
                        handle.update(cx, |_, window, _| crate::ui::window::hide_window(window));
                    crate::windows::set_crop_active(cx, false);
                    if let Some(main) = main.upgrade() {
                        main.update(cx, |main, cx| main.open_baked_crop(saved.to_path_buf(), cx));
                    }
                },
            )),
        );
        cx.notify();
    }

    fn overwrite_path(&self) -> Option<(PathBuf, image::ImageFormat)> {
        let path = self.base_document.origin.file_path()?.to_path_buf();
        let format = overwrite_format(&path)?;
        Some((path, format))
    }

    fn overwrite_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.review || self.applying || self.preparing_overwrite {
            return;
        }
        let Some((path, format)) = self.overwrite_path() else {
            return;
        };
        let document = self.document.clone();
        let handle = window.window_handle();
        // Encode first so the confirmation can show the real resulting size.
        let icc = crate::image_document::working_space_icc();
        let quality = crate::app_state::state(cx)
            .prefs
            .export_jpeg_quality
            .clamp(1, 100);
        // Freeze the session identity at click time: the reused window may be
        // reset for another image before the encode finishes.
        let main = self.main.clone();
        let expected_size = self.base_document.meta.file_size;
        let expected_modified = self.base_document.meta.modified;
        self.overwrite_generation = self.overwrite_generation.wrapping_add(1);
        let generation = self.overwrite_generation;
        self.preparing_overwrite = true;
        cx.notify();
        let encode_task = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                // One stat covers the read-only check, the old size and the
                // "changed on disk" test; network shares can block here.
                let metadata = std::fs::metadata(&path).ok();
                if metadata
                    .as_ref()
                    .is_some_and(|metadata| metadata.permissions().readonly())
                {
                    return Err(OverwriteError::ReadOnly);
                }
                let original_size = metadata.as_ref().map(|metadata| metadata.len());
                let changed_on_disk =
                    disk_changed(metadata.as_ref(), expected_size, expected_modified);
                let is_symlink = std::fs::symlink_metadata(&path)
                    .map(|metadata| metadata.file_type().is_symlink())
                    .unwrap_or(false);
                let rgba = document
                    .frame_rgba(0)
                    .ok_or(OverwriteError::CropUnreadable)?;
                let bytes = crate::exporter::encode_rgba(
                    &rgba,
                    crate::exporter::ExportOptions {
                        format,
                        quality,
                        scale_percent: 100,
                        icc,
                    },
                )
                .map_err(OverwriteError::Encode)?;
                Ok::<_, OverwriteError>((bytes, original_size, changed_on_disk, is_symlink))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = encode_task.await;
            let _ = this.update(cx, |this, cx| {
                if this.overwrite_generation != generation {
                    return;
                }
                this.preparing_overwrite = false;
                cx.notify();
                let (bytes, original_size, changed_on_disk, is_symlink) = match result {
                    Ok(encoded) => encoded,
                    Err(OverwriteError::ReadOnly) => {
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("The file is read-only.").to_string(),
                        );
                        return;
                    }
                    Err(OverwriteError::CropUnreadable) => {
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("Could not read the cropped image.").to_string(),
                        );
                        return;
                    }
                    Err(OverwriteError::Encode(detail)) => {
                        crate::log_debug!("crop overwrite encode failed: {detail}");
                        crate::windows::open_alert(
                            cx,
                            crate::i18n::t("Could not encode the image.").to_string(),
                        );
                        return;
                    }
                };
                let new_size = bytes.len() as u64;
                let jpeg_quality = (format == image::ImageFormat::Jpeg).then_some(quality);
                crate::windows::open_overwrite_confirmation(
                    cx,
                    path.clone(),
                    original_size,
                    new_size,
                    jpeg_quality,
                    changed_on_disk,
                    is_symlink,
                    move |cx| {
                        // Hide before the write starts so the review toolbar
                        // cannot start a second overwrite while this one runs.
                        crate::windows::set_crop_active(cx, false);
                        let _ = handle
                            .update(cx, |_, window, _| crate::ui::window::hide_window(window));
                        let target = path.clone();
                        let adopt = path.clone();
                        let write_task = cx.background_executor().spawn(async move {
                            crate::exporter::write_atomic(&target, &bytes).map_err(|error| {
                                crate::i18n::tf("Could not save image: {}", &[&error.to_string()])
                            })
                        });
                        cx.spawn(async move |cx| {
                            let result = write_task.await;
                            cx.update(|cx| match result {
                                Ok(()) => {
                                    if let Some(main) = main.upgrade() {
                                        main.update(cx, |main, cx| main.open_baked_crop(adopt, cx));
                                    }
                                }
                                Err(error) => {
                                    let _ = handle.update(cx, |_, window, _| {
                                        crate::ui::window::show_window(window)
                                    });
                                    crate::windows::open_alert(cx, error);
                                }
                            });
                        })
                        .detach();
                    },
                );
            });
        })
        .detach();
    }

    fn render_review_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let dimensions = format!(
            "{} × {}",
            self.document.meta.width, self.document.meta.height
        );
        let enabled = !self.preparing_overwrite;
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
        self.preparing_overwrite = false;
        self.apply_generation = self.apply_generation.wrapping_add(1);
        self.applying = false;
        self.upgrade_generation = self.upgrade_generation.wrapping_add(1);
        self.upgrade_inflight = false;
        self.upgrade_failed = false;
        crate::windows::set_crop_active(cx, false);
        crate::ui::window::hide_window(window);
        cx.notify();
    }

    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Background work finishes into this window; keep it open until the
        // result lands.
        if self.applying || self.preparing_overwrite {
            return;
        }
        if self.ratio_menu_open {
            self.ratio_menu_open = false;
            cx.notify();
        } else if self.review {
            self.recrop(cx);
        } else {
            self.close(window, cx);
        }
    }

    fn handle_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing_overwrite {
            return;
        }
        if self.review {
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
        self.review
    }

    /// Test-only view of whether the preview is still a downscaled proxy.
    #[doc(hidden)]
    pub fn is_proxy_for_test(&self) -> bool {
        self.document.is_proxy()
    }

    /// Test-only view of the failed full-resolution upgrade.
    #[doc(hidden)]
    pub fn upgrade_failed_for_test(&self) -> bool {
        self.upgrade_failed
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
        if self.review || self.applying {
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
        self.selection.nudge(dx, dy, image_width, image_height);
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.review || self.applying {
            return;
        }
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let ratio = self
            .selection
            .ratio
            .value(image_width, image_height, self.area.0, self.area.1);
        self.selection.select_all(image_width, image_height, ratio);
        self.ratio_menu_open = false;
        cx.notify();
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let scale = (self.fit.0 / image_width).max(0.0001);
        let origin_x = (self.area.0 - self.fit.0) / 2.0;
        let origin_y = (self.area.1 - self.fit.1) / 2.0;
        let ratio = self
            .selection
            .ratio
            .value(image_width, image_height, self.area.0, self.area.1);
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
                    if this.applying {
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
        let can_crop = area.is_some() && self.preview.is_some() && !self.applying;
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
                    _ => {}
                }
            }));
        }
        let language = crate::i18n::language();
        if self.applied_review != self.review || self.applied_language != language {
            self.applied_review = self.review;
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t(if self.review {
                "Preview"
            } else {
                "Crop"
            }));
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
        let area_width = viewport.width.as_f32().max(1.0);
        let area_height = (viewport.height.as_f32() - title_inset - TOOLBAR_HEIGHT).max(1.0);
        let mut scale = (area_width / image_width).min(area_height / image_height);
        // Show the crop result at no more than 100%; upscaling a small crop
        // would only invent pixels.
        if self.review {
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
        if self.needs_preview {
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
                        .child(crate::i18n::t(if self.loading {
                            "Loading…"
                        } else {
                            "Image unavailable"
                        }))
                        .into_any_element()
                }),
        );
        if !self.review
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
                    if this.review && !this.preparing_overwrite {
                        this.save_review_as(window, cx);
                    }
                }),
            )
            .child(image)
            .child(if self.review {
                self.render_review_toolbar(cx)
            } else {
                self.render_toolbar(cx)
            });

        if self.applying || self.preparing_overwrite {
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
                            .child(crate::i18n::t(if self.applying {
                                "Cropping…"
                            } else {
                                "Preparing…"
                            })),
                    ),
            );
        }

        if !self.review && self.ratio_menu_open {
            let image_width = self.document.meta.width.max(1) as f32;
            let image_height = self.document.meta.height.max(1) as f32;
            // "Screen" means the window's image area, not the image's own fit.
            let display_width = self.area.0;
            let display_height = self.area.1;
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
                                this.selection.set_ratio(
                                    ratio,
                                    image_width,
                                    image_height,
                                    display_width,
                                    display_height,
                                );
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

        crate::ui::title_bar::wrap(
            window,
            root.into_any_element(),
            crate::i18n::t(if self.review { "Preview" } else { "Crop" }),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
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
    use super::*;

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
