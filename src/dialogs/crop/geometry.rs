use gpui_kit::CursorStyle;

use super::{
    MAX_IMAGE_HEIGHT, MAX_IMAGE_WIDTH, MIN_CROP_PX, MIN_IMAGE_HEIGHT, MIN_IMAGE_WIDTH,
    TOOLBAR_HEIGHT,
};
use crate::image_document::{CropArea, ImageDocument};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CropRatio {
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
    pub(super) const ALL: [Self; 12] = [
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

    pub(super) fn label(self) -> &'static str {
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

    pub(super) fn value(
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
pub(super) struct RectF {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

impl RectF {
    pub(super) fn right(self) -> f32 {
        self.x + self.w
    }

    pub(super) fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub(super) fn center(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub(super) fn clamped(self, image_width: f32, image_height: f32) -> Self {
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

    /// Clamp into the image while preserving a locked aspect ratio. Width and
    /// height are scaled together instead of being clipped independently.
    pub(super) fn clamped_with_ratio(
        self,
        image_width: f32,
        image_height: f32,
        ratio: Option<f32>,
    ) -> Self {
        let Some(ratio) = ratio.filter(|ratio| ratio.is_finite() && *ratio > 0.0) else {
            return self.clamped(image_width, image_height);
        };
        let max_w = image_width.max(1.0);
        let max_h = image_height.max(1.0);
        let mut w = self.w.max(1.0);
        let mut h = w / ratio;
        let fit = (max_w / w).min(max_h / h);
        if fit < 1.0 {
            w *= fit;
            h *= fit;
        }
        let min_w = MIN_CROP_PX.min(max_w);
        let min_h = MIN_CROP_PX.min(max_h);
        if w < min_w || h < min_h {
            let grow = (min_w / w).max(min_h / h);
            let cap = (max_w / w).min(max_h / h);
            let grow = grow.min(cap);
            w *= grow;
            h *= grow;
        }
        Self {
            x: self.x.clamp(0.0, (max_w - w).max(0.0)),
            y: self.y.clamp(0.0, (max_h - h).max(0.0)),
            w,
            h,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CropHandle {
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

pub(super) fn resize_cursor(handle: CropHandle) -> CursorStyle {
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
pub(super) fn needs_full_decode(
    fit: (f32, f32),
    scale_factor: f32,
    image_size: (u32, u32),
    proxy_scale: f32,
) -> bool {
    let decoded_width = image_size.0 as f32 * proxy_scale;
    let decoded_height = image_size.1 as f32 * proxy_scale;
    fit.0 * scale_factor > decoded_width * 1.1 || fit.1 * scale_factor > decoded_height * 1.1
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CropDrag {
    pub(super) handle: CropHandle,
    pub(super) start: (f32, f32),
    pub(super) original: RectF,
    pub(super) ratio: Option<f32>,
}

#[derive(Default)]
pub(super) struct CropSelection {
    pub(super) rect: RectF,
    pub(super) ratio: CropRatio,
    pub(super) drag: Option<CropDrag>,
}

/// The part of a selection worth undoing: the rectangle and the aspect preset
/// that produced it. The in-flight drag is deliberately excluded — undo must
/// never land in the middle of a gesture.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct SelectionSnapshot {
    pub(super) rect: RectF,
    pub(super) ratio: CropRatio,
}

impl CropSelection {
    pub(super) fn snapshot(&self) -> SelectionSnapshot {
        SelectionSnapshot {
            rect: self.rect,
            ratio: self.ratio,
        }
    }

    pub(super) fn restore(&mut self, snapshot: SelectionSnapshot) {
        self.rect = snapshot.rect;
        self.ratio = snapshot.ratio;
        self.drag = None;
    }
}

/// How many selection states are kept. A nudge is one step, so holding an
/// arrow key fills this quickly; older steps are dropped rather than growing
/// without bound.
pub(super) const HISTORY_LIMIT: usize = 64;

/// How long a nudged selection keeps folding into the previous history step.
///
/// A held arrow key generates repeats every ~30 ms; without grouping, a couple
/// of seconds of nudging would bury the drag the user actually wants to undo.
pub(super) const NUDGE_GROUP: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether a nudge should open a new history step.
///
/// `last` is when the arrow key last fired, not when a step was last recorded:
/// a held key repeats every ~30 ms for as long as it is held, so comparing
/// against the previous press keeps the whole hold in one step however long the
/// user leans on the key. A pause ends the gesture, so the next press records.
pub(super) fn nudge_starts_step(
    last_press: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    match last_press {
        None => true,
        Some(last) => now.saturating_duration_since(last) >= NUDGE_GROUP,
    }
}

/// Undo/redo for the crop selection.
///
/// Both stacks hold whole states rather than deltas: a crop rectangle is four
/// floats, and restoring one cannot drift the way replaying a delta can.
#[derive(Default)]
pub(super) struct SelectionHistory {
    undo: Vec<SelectionSnapshot>,
    redo: Vec<SelectionSnapshot>,
}

impl SelectionHistory {
    /// Forget everything, ready for a new image in the window.
    ///
    /// The starting state is not pushed: the first [`record_if_changed`] already
    /// captures the state before the user's first edit.
    ///
    /// [`record_if_changed`]: Self::record_if_changed
    pub(super) fn reset(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Record the state *before* a change, so undo can return to it.
    pub(super) fn record(&mut self, previous: SelectionSnapshot) {
        if self.undo.last() == Some(&previous) {
            return;
        }
        if self.undo.len() == HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push(previous);
        // A new edit invalidates the redo branch.
        self.redo.clear();
    }

    /// Record `before` only when the command actually changed the selection, and
    /// report whether a step was taken.
    ///
    /// Several commands can be no-ops: a click that never became a drag, a new
    /// selection too small to keep, the ratio preset that is already active, ⌘A
    /// on a complete selection, an arrow key pressed against the edge. Adding a
    /// step for those would make the first undo appear to do nothing — and would
    /// also throw away a redo branch the user had not touched.
    pub(super) fn record_if_changed(
        &mut self,
        before: SelectionSnapshot,
        after: SelectionSnapshot,
    ) -> bool {
        if before == after {
            return false;
        }
        self.record(before);
        true
    }

    pub(super) fn undo(&mut self, current: SelectionSnapshot) -> Option<SelectionSnapshot> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        Some(previous)
    }

    pub(super) fn redo(&mut self, current: SelectionSnapshot) -> Option<SelectionSnapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }
}

impl CropSelection {
    pub(super) fn start(&mut self, image_width: u32, image_height: u32) {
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

    pub(super) fn set_ratio(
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
            // "Screen" cannot be honoured without a display size; do not leave
            // it selected as if it were active.
            if ratio != CropRatio::Freeform {
                self.ratio = CropRatio::Freeform;
            }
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

    pub(super) fn handle_at(&self, x: f32, y: f32, tolerance: f32) -> CropHandle {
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

    pub(super) fn pointer_down(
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

    pub(super) fn pointer_move(&mut self, x: f32, y: f32, image_width: f32, image_height: f32) {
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
        self.rect = rect.clamped_with_ratio(image_width, image_height, drag.ratio);
    }

    pub(super) fn pointer_up(&mut self) {
        if let Some(drag) = self.drag
            && matches!(drag.handle, CropHandle::New)
            && (self.rect.w < MIN_CROP_PX || self.rect.h < MIN_CROP_PX)
        {
            self.rect = drag.original;
        }
        self.drag = None;
    }

    pub(super) fn nudge(&mut self, dx: f32, dy: f32, image_width: f32, image_height: f32) {
        self.rect = RectF {
            x: self.rect.x + dx,
            y: self.rect.y + dy,
            ..self.rect
        }
        .clamped(image_width, image_height);
    }

    /// Select the whole image, or the largest centred rect that fits the
    /// locked aspect ratio.
    pub(super) fn select_all(&mut self, image_width: f32, image_height: f32, ratio: Option<f32>) {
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

    pub(super) fn area(&self) -> Option<CropArea> {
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

pub(super) fn resize_rect(drag: CropDrag, x: f32, y: f32) -> RectF {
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

pub(super) struct CropLayout {
    pub(super) window_width: f32,
    pub(super) window_height: f32,
    pub(super) area_width: f32,
    pub(super) area_height: f32,
    pub(super) fit_width: f32,
    pub(super) fit_height: f32,
}

pub(super) fn crop_layout(document: &ImageDocument) -> CropLayout {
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
