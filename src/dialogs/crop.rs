//! Picview-style crop window: a separate window showing the image with a
//! drag-selectable crop frame, aspect-ratio presets and a bottom toolbar.
//! Confirming crops a full-resolution copy in the background and hands it back
//! to the main viewer.

use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc};

use gpui_kit::{
    AnyElement, Bounds, Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Render, RenderImage, ScrollEvent, SharedString,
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
const TEXT: u32 = 0xFFFFFF;
const ACCENT: u32 = 0x29B3E7;
const HOVER_TINT: u32 = 0x24;
const BAR_BG: u32 = 0x1C1C1EE6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CropRatio {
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

impl Default for CropRatio {
    fn default() -> Self {
        Self::Freeform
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
        if matches!(handle, CropHandle::New) {
            self.rect = RectF {
                x,
                y,
                w: 0.0,
                h: 0.0,
            };
        }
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
    token: u64,
    rotation: u16,
    layout: CropLayout,
    preview: Option<Arc<RenderImage>>,
    loading: bool,
    preview_generation: u64,
    selection: CropSelection,
    ratio_menu_open: bool,
    focus_handle: FocusHandle,
    first_frame: bool,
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
        let mut window = Self {
            main,
            document,
            token,
            rotation,
            layout,
            preview: None,
            loading: false,
            preview_generation: 0,
            selection: CropSelection::default(),
            ratio_menu_open: false,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            image_bounds: Rc::new(RefCell::new(None)),
        };
        window
            .selection
            .start(window.document.meta.width, window.document.meta.height);
        window.request_preview(scale_factor, cx);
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
        self.selection
            .start(document.meta.width, document.meta.height);
        self.document = document;
        self.loading = false;
        self.ratio_menu_open = false;
        self.preview_generation = self.preview_generation.wrapping_add(1);
        self.request_preview(scale_factor, cx);
        cx.notify();
    }

    fn drop_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(image) = self.preview.take() {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    fn request_preview(&mut self, scale_factor: f32, cx: &mut Context<Self>) {
        let Some(frame) = self.document.first_render() else {
            return;
        };
        let width = (self.layout.fit_width * scale_factor).round().max(1.0) as u32;
        let height = (self.layout.fit_height * scale_factor).round().max(1.0) as u32;
        let generation = self.preview_generation;
        self.loading = true;
        let task = cx.background_executor().spawn(async move {
            crate::resample::resize_frame_image(
                &*frame,
                width,
                height,
                crate::resample::Resample::Smooth,
            )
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

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.is_none() {
            return;
        }
        let Some(area) = self.selection.area() else {
            return;
        };
        let Some(main) = self.main.upgrade() else {
            crate::ui::window::hide_window(window);
            return;
        };
        let document = self.document.clone();
        let token = self.token;
        let rotation = self.rotation;
        let expected_size = (document.meta.width, document.meta.height);
        let color_mode = document.color_mode;
        let path = document.origin.file_path().map(PathBuf::from);
        let needs_full = document.is_proxy();
        crate::ui::window::hide_window(window);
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
                    base.cropped(area)
                });
        cx.spawn(async move |_this, cx| {
            let result = task.await;
            let _ = main.update(cx, |main, cx| match result {
                Ok(document) => main.apply_cropped_document(document, token, expected_size, cx),
                Err(error) => {
                    crate::windows::open_alert(cx, crate::ui::error_text::image_message(&error))
                }
            });
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ratio_menu_open = false;
        crate::ui::window::hide_window(window);
        cx.notify();
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let scale = (self.layout.fit_width / image_width).max(0.0001);
        let origin_x = (self.layout.area_width - self.layout.fit_width) / 2.0;
        let origin_y = (self.layout.area_height - self.layout.fit_height) / 2.0;
        let ratio = self.selection.ratio.value(
            image_width,
            image_height,
            self.layout.fit_width,
            self.layout.fit_height,
        );
        let rect = self.selection.rect;
        let rx = origin_x + rect.x * scale;
        let ry = origin_y + rect.y * scale;
        let rw = (rect.w * scale).max(1.0);
        let rh = (rect.h * scale).max(1.0);
        let dim = gpui_kit::rgba(0x00000099);
        let image_bounds = self.image_bounds.clone();
        let (area_width, area_height) = (self.layout.area_width, self.layout.area_height);

        let mut overlay = div()
            .on_children_prepainted(move |children, _window, _cx| {
                *image_bounds.borrow_mut() = children.first().copied();
            })
            .id("crop-overlay")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    if this.ratio_menu_open {
                        this.ratio_menu_open = false;
                        cx.notify();
                        return;
                    }
                    let Some((x, y)) = this.pointer_to_image(event.position) else {
                        return;
                    };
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

        for (hx, hy) in [
            (0.0, 0.0),
            (rw / 2.0, 0.0),
            (rw, 0.0),
            (rw, rh / 2.0),
            (rw, rh),
            (rw / 2.0, rh),
            (0.0, rh),
            (0.0, rh / 2.0),
        ] {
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

        Some(overlay.into_any_element())
    }

    fn pointer_to_image(&self, position: gpui_kit::Point<Pixels>) -> Option<(f32, f32)> {
        let bounds = *self.image_bounds.borrow();
        let bounds = bounds?;
        let image_width = self.document.meta.width.max(1) as f32;
        let image_height = self.document.meta.height.max(1) as f32;
        let scale = (self.layout.fit_width / image_width).max(0.0001);
        let origin_x = (bounds.size.width.as_f32() - self.layout.fit_width) / 2.0;
        let origin_y = (bounds.size.height.as_f32() - self.layout.fit_height) / 2.0;
        let x = (position.x.as_f32() - bounds.origin.x.as_f32() - origin_x) / scale;
        let y = (position.y.as_f32() - bounds.origin.y.as_f32() - origin_y) / scale;
        (x >= 0.0 && y >= 0.0 && x <= image_width && y <= image_height).then_some((x, y))
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let dimensions = format!(
            "{} × {}",
            self.selection.rect.w.round().max(0.0) as u32,
            self.selection.rect.h.round().max(0.0) as u32
        );
        let mut children: Vec<AnyElement> = Vec::new();
        children.push(
            div()
                .px(px(4.))
                .text_size(px(12.))
                .text_color(rgb(TEXT))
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
            cx,
            |this, window, cx| this.close(window, cx),
        ));
        children.push(toolbar_button(
            "crop-confirm",
            "Crop",
            true,
            cx,
            |this, window, cx| this.apply(window, cx),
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
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);
        let layout = &self.layout;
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
                .w(px(layout.fit_width))
                .h(px(layout.fit_height))
                .flex()
                .items_center()
                .justify_center()
                .child(if let Some(preview) = &self.preview {
                    gpui_kit::img(preview.clone())
                        .w(px(layout.fit_width))
                        .h(px(layout.fit_height))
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
        if self.preview.is_some()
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
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        if this.ratio_menu_open {
                            this.ratio_menu_open = false;
                            cx.notify();
                        } else {
                            this.close(window, cx);
                        }
                    }
                    "enter" => {
                        cx.stop_propagation();
                        this.apply(window, cx);
                    }
                    _ => {}
                }
            }))
            .child(image)
            .child(self.render_toolbar(cx));

        if self.ratio_menu_open {
            let image_width = self.document.meta.width.max(1) as f32;
            let image_height = self.document.meta.height.max(1) as f32;
            let display_width = self.layout.fit_width;
            let display_height = self.layout.fit_height;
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
            crate::i18n::t("Crop"),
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
    cx: &mut Context<CropWindow>,
    on_press: impl Fn(&mut CropWindow, &mut Window, &mut Context<CropWindow>) + 'static,
) -> AnyElement {
    let text: SharedString = crate::i18n::t(label);
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(text.clone())
        .px(px(10.))
        .py(px(5.))
        .rounded(px(4.))
        .text_size(px(12.))
        .text_color(rgb(if primary { 0x0A0A0A } else { TEXT }))
        .bg(if primary {
            gpui_kit::rgba(ACCENT)
        } else {
            gpui_kit::rgba(0xFFFFFF14)
        })
        .cursor_pointer()
        .hover(move |style| {
            style.bg(if primary {
                gpui_kit::rgba(0x4CC4F0)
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
        )
        .child(text)
        .into_any_element()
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
    fn ratios_compute_expected_values() {
        assert_eq!(
            CropRatio::FourThree.value(100.0, 50.0, 50.0, 50.0),
            Some(4.0 / 3.0)
        );
        assert_eq!(CropRatio::Image.value(100.0, 50.0, 10.0, 10.0), Some(2.0));
        assert_eq!(CropRatio::Freeform.value(1.0, 1.0, 1.0, 1.0), None);
    }
}
