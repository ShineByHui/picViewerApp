//! Picview-style right-side inspector: the image's file/EXIF metadata.
//!
//! Toggled from the quick bar's info button, the "Show File Info" action and
//! its shortcut. The panel overlays the right edge of the viewer and refreshes
//! whenever the document changes.

use std::{path::Path, rc::Rc, time::SystemTime};

use chrono::{DateTime, Local, NaiveDateTime};

use super::{
    InteractiveElement, IntoElement, MainWindow, ParentElement, RenderSettings, Styled,
    perceived_brightness,
};
use crate::histogram::{self, Histogram};
use crate::image_document::{DocumentOrigin, ImageDocument, ImageMeta, PhotoMeta};
use crate::ui::format::format_bytes;
use gpui_kit::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, PathBuilder, Pixels, Priority,
    ScrollEvent, SharedString, Window, canvas, div, linear_color_stop, linear_gradient, point, px,
    rgb, rgba,
};

/// Inspector width in logical pixels, matching Picview's panel.
pub(super) const INSPECTOR_WIDTH: f32 = 236.;
const ROW_HEIGHT: f32 = 15.;
const TEXT_SIZE: f32 = 11.;
const SIDE_PADDING: f32 = 16.;
const TOP_PADDING: f32 = 12.;
/// Picview's inspector is a translucent dark sheet: measuring the panel over
/// the image and over the bare window background gives alpha ≈ 0.5.
const PANEL_ALPHA: f32 = 0.5;
/// Chart height and column count inside the 236 px panel.
const HISTOGRAM_HEIGHT: f32 = 72.;
const HISTOGRAM_BUCKETS: usize = 64;
/// Inset of the plot inside the rounded chart card, so curves never touch the
/// card's rounded corners.
const HISTOGRAM_PAD_X: f32 = 8.;
const HISTOGRAM_PAD_Y: f32 = 7.;

#[derive(Debug, Clone, Default)]
pub struct FileInfo {
    pub name: String,
    pub format: String,
    pub size_bytes: u64,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub width: u32,
    pub height: u32,
    /// EXIF/ICC values; empty for formats without readable metadata.
    pub photo: PhotoMeta,
    /// Set when the file's profile could not be converted; the profile row
    /// then says it was not applied instead of implying it was.
    pub color_profile_unapplied: bool,
}

impl FileInfo {
    /// Filesystem-only snapshot: name, format, size, timestamps and dimensions.
    /// EXIF and ICC values arrive with [`FileInfo::apply_document`] from the
    /// decoded document, which avoids re-reading the file on every image switch.
    pub fn from_path(path: &Path) -> Self {
        let mut info = Self::from_path_name(path);
        if let Ok(metadata) = std::fs::metadata(path) {
            info.apply_stat(&metadata);
        }
        info
    }

    /// Name and format only; the filesystem snapshot arrives with
    /// [`FileInfo::apply_stat`] so it can be read off the UI thread.
    pub fn from_path_name(path: &Path) -> Self {
        Self {
            name: file_stem(path),
            format: file_extension(path),
            ..Default::default()
        }
    }

    /// Apply the result of a background `metadata` call.
    pub fn apply_stat(&mut self, metadata: &std::fs::Metadata) {
        self.size_bytes = metadata.len();
        self.created = metadata.created().ok();
        self.modified = metadata.modified().ok();
    }

    /// Snapshot for a memory-backed image: the name and size are known, and the
    /// format comes from the decoded document.
    pub fn from_document(document: &ImageDocument) -> Self {
        let mut info = Self {
            name: document.name.clone(),
            size_bytes: document.meta.file_size,
            ..Default::default()
        };
        if let DocumentOrigin::File(path) = &document.origin {
            info.name = file_stem(path);
            info.format = file_extension(path);
        }
        info.apply_document(document);
        info
    }

    /// Fill in the values that are already known from the decoded document.
    pub fn apply_document(&mut self, document: &ImageDocument) {
        self.apply_meta(&document.meta);
    }

    /// Fill in dimensions, format and photo metadata from a header read. Used as
    /// a fallback when the image failed to decode, so no pixels are involved.
    pub fn apply_meta(&mut self, meta: &ImageMeta) {
        self.width = meta.width;
        self.height = meta.height;
        if self.format.is_empty() {
            self.format = meta
                .format
                .extensions_str()
                .first()
                .copied()
                .unwrap_or_default()
                .to_string();
        }
        self.photo = meta.photo.clone();
        self.color_profile_unapplied = meta.color_profile_unapplied;
    }

    /// Rows in Picview's inspector order; EXIF/ICC rows only appear when the
    /// file actually carries the value.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        let mut rows = vec![
            ("Name", self.name.clone()),
            ("Format", self.format.clone()),
            ("Size", self.size_text()),
            ("Created", self.created_text()),
            ("Modified", self.modified_text()),
            ("Dimensions", self.dimensions_text()),
            ("Megapixels", self.megapixels_text()),
        ];
        let photo = &self.photo;
        if let Some(date) = &photo.date_taken {
            rows.push(("Date Taken", date_taken_text(date)));
        }
        if let Some(space) = &photo.color_space {
            rows.push(("Color Space", space.clone()));
        }
        let profile_row = match (&photo.color_profile, self.color_profile_unapplied) {
            (Some(profile), true) => Some(format!("{profile} ({})", crate::i18n::t("not applied"))),
            (Some(profile), false) => Some(profile.clone()),
            (None, true) => Some(crate::i18n::t("not applied").to_string()),
            (None, false) => None,
        };
        if let Some(value) = profile_row {
            rows.push(("Color Profile", value));
        }
        if let Some(make) = &photo.make {
            rows.push(("Camera Make", make.clone()));
        }
        if let Some(model) = &photo.model {
            rows.push(("Camera Model", model.clone()));
        }
        if let Some(lens) = &photo.lens {
            rows.push(("Lens Model", lens.clone()));
        }
        if let Some(focal) = photo.focal_length {
            rows.push(("Focal Length", format!("{:.1}mm", focal.value())));
        }
        if let Some(focal) = photo.focal_length_35mm {
            rows.push(("35mm Equivalent", format!("{:.1}", f64::from(focal))));
        }
        if let Some(iso) = photo.iso {
            rows.push(("ISO Speed", iso.to_string()));
        }
        if let Some(aperture) = photo.aperture {
            rows.push((
                "Aperture",
                format!("f/{}", trim_decimal(aperture.value(), 1)),
            ));
        }
        if let Some(exposure) = photo.exposure_time {
            rows.push(("Exposure Time", exposure_text(exposure)));
        }
        if let Some(mode) = photo.metering_mode {
            rows.push(("Metering Mode", metering_mode_text(mode)));
        }
        if let Some(program) = photo.exposure_program {
            rows.push(("Exposure Program", exposure_program_text(program)));
        }
        if let Some(flash) = photo.flash {
            rows.push(("Flash", flash_text(flash)));
        }
        if let Some(balance) = photo.white_balance {
            rows.push(("White Balance", white_balance_text(balance)));
        }
        if let Some(mode) = photo.exposure_mode {
            rows.push(("Exposure Mode", exposure_mode_text(mode)));
        }
        if let Some(bias) = photo.exposure_bias {
            rows.push(("Exposure Bias", format!("{:.1}", bias.value())));
        }
        rows
    }

    fn dimensions_text(&self) -> String {
        if self.width == 0 || self.height == 0 {
            "—".to_string()
        } else {
            format!("{} x {}", self.width, self.height)
        }
    }

    fn megapixels_text(&self) -> String {
        if self.width == 0 || self.height == 0 {
            return "—".to_string();
        }
        let megapixels = self.width as f64 * self.height as f64 / 1_000_000.0;
        format!("{megapixels:.1}")
    }

    fn size_text(&self) -> String {
        if self.size_bytes == 0 {
            return "—".to_string();
        }
        format!(
            "{} ({} {})",
            format_bytes(self.size_bytes),
            format_with_commas(self.size_bytes),
            crate::i18n::t("bytes")
        )
    }

    fn created_text(&self) -> String {
        self.created
            .map(format_time)
            .unwrap_or_else(|| "—".to_string())
    }

    fn modified_text(&self) -> String {
        self.modified
            .map(format_time)
            .unwrap_or_else(|| "—".to_string())
    }
}

/// Chart-ready histogram: the channel bins folded into chart columns plus
/// the normalisation peak.
///
/// Built once when the histogram arrives so repaints — slideshow ticks,
/// animation frames, hover — paint these cached columns instead of folding
/// four 256-bin arrays and allocating a vector on every frame. The cached
/// chart is shared with the paint closure through an `Rc`.
struct HistogramChart {
    red: Vec<u32>,
    green: Vec<u32>,
    blue: Vec<u32>,
    /// Rec.709 luminance, painted as the neutral silhouette behind the colour
    /// channels so the overall tonal shape reads even where channels overlap.
    luma: Vec<u32>,
    peak: f32,
}

impl HistogramChart {
    fn new(counts: &Histogram) -> Self {
        let red = histogram::fold(&counts.red, HISTOGRAM_BUCKETS);
        let green = histogram::fold(&counts.green, HISTOGRAM_BUCKETS);
        let blue = histogram::fold(&counts.blue, HISTOGRAM_BUCKETS);
        let luma = histogram::fold(&counts.luma, HISTOGRAM_BUCKETS);
        let peak = red
            .iter()
            .chain(&green)
            .chain(&blue)
            .chain(&luma)
            .copied()
            .max()
            .unwrap_or(0)
            .max(1) as f32;
        Self {
            red,
            green,
            blue,
            luma,
            peak,
        }
    }
}

/// File Info state for one window. `open` is session-only, like Picview's
/// inspector toggle.
#[derive(Default)]
pub struct Inspector {
    pub open: bool,
    pub info: FileInfo,
    /// Folded chart columns for the first frame; cleared while a new
    /// document's sample runs so a stale chart never sits beside new metadata.
    chart: Option<Rc<HistogramChart>>,
    /// Discards a background metadata refresh whose image has already been
    /// replaced.
    pub(super) generation: u64,
    /// Discards a background histogram sample that belongs to an older
    /// document.
    histogram_generation: u64,
    /// Picview rows built from `info`, reused across frames. Values are
    /// `SharedString`s so a repaint clones a refcount instead of formatting
    /// every row again — animations repaint continuously while the panel is
    /// open, which used to allocate this whole list on every frame.
    cached_rows: Rc<Vec<(&'static str, SharedString)>>,
}

impl Inspector {
    /// Replace the metadata snapshot and rebuild the cached rows exactly once.
    pub fn set_info(&mut self, info: FileInfo) {
        self.info = info;
        self.cached_rows = Rc::new(
            self.info
                .rows()
                .into_iter()
                .map(|(label, value)| (label, SharedString::from(value)))
                .collect(),
        );
    }

    /// The rows to paint, shared with the element tree for this frame.
    pub(super) fn rows(&self) -> Rc<Vec<(&'static str, SharedString)>> {
        self.cached_rows.clone()
    }

    /// Horizontal inset the rest of the overlay UI has to keep clear of.
    pub(super) fn right_inset(&self) -> f32 {
        if self.open { INSPECTOR_WIDTH } else { 0. }
    }

    /// Replace the chart with `histogram`, folding the channel bins into
    /// chart columns once. `None` clears it.
    pub fn set_histogram(&mut self, histogram: Option<Histogram>) {
        self.chart = histogram
            .as_ref()
            .map(|counts| Rc::new(HistogramChart::new(counts)));
    }

    /// Start a background histogram refresh: invalidate any sample still in
    /// flight, drop the previous document's chart, and return the generation
    /// the new sample must carry.
    fn begin_histogram_refresh(&mut self) -> u64 {
        self.histogram_generation = self.histogram_generation.wrapping_add(1);
        self.chart = None;
        self.histogram_generation
    }
}

impl MainWindow {
    /// Snapshot-only helper: open the inspector for a visual regression capture.
    #[cfg(feature = "snapshot")]
    pub fn preview_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector.set_info(self.current_file_info());
        let histogram = self
            .session
            .document
            .as_ref()
            .and_then(|document| document.first_render())
            .map(|frame| histogram::histogram(frame.as_ref()));
        self.inspector.set_histogram(histogram);
        self.inspector.open = true;
        cx.notify();
    }

    /// Recompute the inspector's histogram on the background executor.
    ///
    /// Sampling a 40 MP frame touches tens of thousands of strided cache
    /// lines, so the sample runs off the UI thread. The previous document's
    /// chart is dropped up front rather than left on screen until the new
    /// sample lands; the generation guard discards a result whose document
    /// has since been replaced, and the panel repaints once the folded chart
    /// arrives.
    pub(super) fn refresh_histogram(&mut self, cx: &mut Context<Self>) {
        let had_chart = self.inspector.chart.is_some();
        let generation = self.inspector.begin_histogram_refresh();
        if had_chart && self.inspector.open {
            cx.notify();
        }
        let Some(frame) = self
            .session
            .document
            .as_ref()
            .and_then(|document| document.first_render())
        else {
            return;
        };
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                histogram::histogram(frame.as_ref())
            });
        cx.spawn(async move |this, cx| {
            let histogram = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.inspector.histogram_generation != generation {
                    return;
                }
                this.inspector.set_histogram(Some(histogram));
                if this.inspector.open {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The right-side metadata panel, or None while it is closed/empty.
    pub(super) fn render_inspector(
        &self,
        settings: &RenderSettings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.inspector.open {
            return None;
        }
        if self.session.file_path().is_none() && self.session.document.is_none() {
            return None;
        }
        let bright = perceived_brightness(settings.background) > 0.5;
        let base = if bright {
            super::sidebar::mix(settings.background, 0x000000, 0.08)
        } else {
            super::sidebar::mix(settings.background, 0xFFFFFF, 0.04)
        };
        // Keep the panel's look over the canvas unchanged while letting the
        // image through: solve the solid tint that composites back to `base`.
        let tint = crate::theme::display_color(
            window,
            translucent_tint(base, settings.background, PANEL_ALPHA),
        );
        let panel_fill = (tint << 8) | ((PANEL_ALPHA * 255.0).round() as u32);
        let text = if bright { 0x000000 } else { 0xFFFFFF };
        // In glass mode the canvas runs under the floating title bar; keep the
        // panel below it like the thumbnail strip.
        let top_inset = if crate::ui::title_bar::glass_enabled(window, settings.hide_titlebar) {
            crate::ui::title_bar::main_inset(window, settings.hide_titlebar)
        } else {
            0.
        };

        let mut rows = div().flex().flex_col();
        if let Some(chart) = &self.inspector.chart {
            rows = rows.child(histogram_chart(chart.clone()));
            rows = rows.child(div().h(px(10.)));
        }
        let info_rows = self.inspector.rows();
        for (label, value) in info_rows.iter() {
            rows = rows.child(inspector_row(label, value.clone(), text));
        }

        Some(
            div()
                .id("inspector")
                .absolute()
                .top(px(top_inset))
                .right(px(0.))
                .bottom(px(0.))
                .w(px(INSPECTOR_WIDTH))
                .overflow_hidden()
                .bg(gpui_kit::rgba(panel_fill))
                .px(px(SIDE_PADDING))
                .pt(px(TOP_PADDING))
                // Clicks and wheel on the panel must not pan, zoom or toggle
                // fullscreen on the image underneath it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                    }),
                )
                .on_scroll(cx.listener(|_, _: &ScrollEvent, _, cx| {
                    cx.stop_propagation();
                }))
                .child(rows)
                .into_any_element(),
        )
    }
}

/// Solid tint that composites over `background` to the opaque `base` color at
/// the given alpha. Keeps the panel's appearance over the canvas while the
/// image shows through at Picview's transparency.
fn translucent_tint(base: u32, background: u32, alpha: f32) -> u32 {
    let channel = |shift: u32| {
        let base = ((base >> shift) & 0xFF) as f32;
        let background = ((background >> shift) & 0xFF) as f32;
        ((base - (1.0 - alpha) * background) / alpha)
            .clamp(0.0, 255.0)
            .round() as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// Modern histogram card: a dark rounded well with a subtle quarter grid, a
/// neutral luminance silhouette and three smooth channel curves (soft gradient
/// area plus a bright hairline) painted on a canvas.
fn histogram_chart(counts: Rc<HistogramChart>) -> AnyElement {
    let well = div()
        .w_full()
        .h(px(HISTOGRAM_HEIGHT))
        .rounded(px(8.))
        .border_1()
        .border_color(rgba(0xFFFFFF26))
        .overflow_hidden()
        .bg(linear_gradient(
            180.,
            linear_color_stop(rgba(0x1C1C24D9), 0.),
            linear_color_stop(rgba(0x0D0D12F0), 1.),
        ));
    let chart = counts;
    let plot = canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| paint_histogram(bounds, &chart, window),
    )
    .size_full();
    well.child(plot).into_any_element()
}

/// Paint the grid, luminance silhouette and colour channels into `bounds`.
fn paint_histogram(bounds: Bounds<Pixels>, counts: &HistogramChart, window: &mut Window) {
    let left = bounds.origin.x.as_f32() + HISTOGRAM_PAD_X;
    let right = bounds.origin.x.as_f32() + bounds.size.width.as_f32() - HISTOGRAM_PAD_X;
    let top = bounds.origin.y.as_f32() + HISTOGRAM_PAD_Y;
    let baseline = bounds.origin.y.as_f32() + bounds.size.height.as_f32() - HISTOGRAM_PAD_Y;
    let plot_width = (right - left).max(1.0);
    let plot_height = (baseline - top).max(1.0);

    // Subtle quarter grid and baseline.
    let mut grid = PathBuilder::stroke(px(1.));
    for step in 1..4 {
        let fraction = step as f32 / 4.0;
        let x = left + plot_width * fraction;
        grid.move_to(point(px(x), px(top)));
        grid.line_to(point(px(x), px(baseline)));
        let y = top + plot_height * fraction;
        grid.move_to(point(px(left), px(y)));
        grid.line_to(point(px(right), px(y)));
    }
    if let Ok(path) = grid.build() {
        window.paint_path(path, rgba(0xFFFFFF14));
    }
    let mut base = PathBuilder::stroke(px(1.));
    base.move_to(point(px(left), px(baseline)));
    base.line_to(point(px(right), px(baseline)));
    if let Ok(path) = base.build() {
        window.paint_path(path, rgba(0xFFFFFF2E));
    }

    // Luminance silhouette first, then the channels from cool to warm so the
    // overlap reads like an additive RGB mix.
    let plot = HistogramPlot {
        left,
        baseline,
        width: plot_width,
        height: plot_height,
    };
    paint_series(
        window,
        &counts.luma,
        counts.peak,
        plot,
        (0xFFFFFF38, 0xFFFFFF08),
        Some(0xFFFFFF47),
    );
    for (columns, fill, line) in [
        (&counts.blue, (0x4FA8FF59, 0x4FA8FF0A), 0x8CC4FFF2),
        (&counts.green, (0x35D07F59, 0x35D07F0A), 0x7DE8ABF2),
        (&counts.red, (0xFF636359, 0xFF63630A), 0xFF8E8EF2),
    ] {
        paint_series(window, columns, counts.peak, plot, fill, Some(line));
    }
}

/// Geometry of the histogram plot area inside the chart card.
#[derive(Clone, Copy)]
struct HistogramPlot {
    left: f32,
    baseline: f32,
    width: f32,
    height: f32,
}

/// Paint one histogram series as a smooth area (quadratic midpoint curves
/// through the folded columns) with a vertical gradient, plus an optional
/// hairline along the top.
fn paint_series(
    window: &mut Window,
    columns: &[u32],
    peak: f32,
    plot: HistogramPlot,
    fill: (u32, u32),
    line: Option<u32>,
) {
    if columns.len() < 2 || columns.iter().all(|count| *count == 0) {
        return;
    }
    let step = plot.width / (columns.len() - 1) as f32;
    let point_at = |index: usize| -> (f32, f32) {
        let x = plot.left + index as f32 * step;
        let count = columns[index];
        if count == 0 {
            return (x, plot.baseline);
        }
        let fraction = (count as f32 / peak).clamp(0.0, 1.0);
        (
            x,
            (plot.baseline - fraction * plot.height).min(plot.baseline - 1.0),
        )
    };
    let last = columns.len() - 1;
    let (first_x, first_y) = point_at(0);

    let mut area = PathBuilder::fill();
    area.move_to(point(px(first_x), px(plot.baseline)));
    area.line_to(point(px(first_x), px(first_y)));
    for index in 1..last {
        let (x, y) = point_at(index);
        let (next_x, next_y) = point_at(index + 1);
        area.curve_to(
            point(px((x + next_x) / 2.0), px((y + next_y) / 2.0)),
            point(px(x), px(y)),
        );
    }
    let (last_x, last_y) = point_at(last);
    area.line_to(point(px(last_x), px(last_y)));
    area.line_to(point(px(last_x), px(plot.baseline)));
    area.close();
    if let Ok(path) = area.build() {
        window.paint_path(
            path,
            linear_gradient(
                180.,
                linear_color_stop(rgba(fill.0), 0.),
                linear_color_stop(rgba(fill.1), 1.),
            ),
        );
    }

    if let Some(color) = line {
        let mut stroke = PathBuilder::stroke(px(1.25));
        stroke.move_to(point(px(first_x), px(first_y)));
        for index in 1..last {
            let (x, y) = point_at(index);
            let (next_x, next_y) = point_at(index + 1);
            stroke.curve_to(
                point(px((x + next_x) / 2.0), px((y + next_y) / 2.0)),
                point(px(x), px(y)),
            );
        }
        stroke.line_to(point(px(last_x), px(last_y)));
        if let Ok(path) = stroke.build() {
            window.paint_path(path, rgba(color));
        }
    }
}

fn inspector_row(label: &'static str, value: SharedString, text: u32) -> AnyElement {
    div()
        .flex()
        .items_center()
        .w_full()
        .h(px(ROW_HEIGHT))
        .child(
            div()
                .flex_none()
                .text_size(px(TEXT_SIZE))
                .text_color(rgb(text))
                .child(crate::i18n::t(label)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .pl(px(10.))
                .flex()
                .justify_end()
                .overflow_hidden()
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(TEXT_SIZE))
                        .text_color(rgb(text))
                        .child(value),
                ),
        )
        .into_any_element()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string()
}

fn file_extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_string()
}

fn format_time(time: SystemTime) -> String {
    // qView formats with QLocale; ask the platform for that when possible.
    if let Some(text) = crate::platform::current().format_datetime(time) {
        return text;
    }
    let datetime: DateTime<Local> = time.into();
    if crate::i18n::language().starts_with("zh") {
        datetime.format("%Y年%m月%d日 %H:%M:%S").to_string()
    } else {
        datetime.format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

/// EXIF timestamps carry no zone; show the wall clock the camera recorded.
fn date_taken_text(raw: &str) -> String {
    let raw = raw.trim();
    let Ok(time) = NaiveDateTime::parse_from_str(raw, "%Y:%m:%d %H:%M:%S") else {
        return raw.to_string();
    };
    if crate::i18n::language().starts_with("zh") {
        time.format("%Y年%m月%d日 %H:%M:%S").to_string()
    } else {
        time.format("%Y/%m/%d %H:%M:%S").to_string()
    }
}

fn trim_decimal(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() {
        "0".to_string()
    } else {
        text.to_string()
    }
}

fn exposure_text(time: crate::image_document::Rational) -> String {
    let value = time.value();
    if value <= 0.0 {
        "—".to_string()
    } else if value >= 1.0 {
        trim_decimal(value, 1)
    } else {
        format!("1/{}", (1.0 / value).round() as u64)
    }
}

fn metering_mode_text(mode: u16) -> String {
    match mode {
        0 => "unknown",
        1 => "average",
        2 => "centerWeightedAverage",
        3 => "spot",
        4 => "multiSpot",
        5 => "pattern",
        6 => "partial",
        255 => "other",
        _ => return mode.to_string(),
    }
    .to_string()
}

fn exposure_program_text(program: u16) -> String {
    match program {
        0 => "notDefined",
        1 => "manual",
        2 => "normalProgram",
        3 => "aperturePriority",
        4 => "shutterPriority",
        5 => "creativeProgram",
        6 => "actionProgram",
        7 => "portraitMode",
        8 => "landscapeMode",
        _ => return program.to_string(),
    }
    .to_string()
}

fn flash_text(flash: u16) -> String {
    match flash {
        0 => "didNotFire",
        1 => "fired",
        5 => "firedReturnNotDetected",
        7 => "firedReturnDetected",
        8 => "onDidNotFire",
        9 => "onFired",
        16 => "offDidNotFire",
        24 => "autoDidNotFire",
        25 => "autoFired",
        32 => "noFlashFunction",
        65 => "firedRedEyeReduction",
        89 => "firedRedEyeReductionReturnNotDetected",
        93 => "firedRedEyeReductionReturnDetected",
        _ => return flash.to_string(),
    }
    .to_string()
}

fn white_balance_text(balance: u16) -> String {
    match balance {
        0 => "auto",
        1 => "manual",
        _ => return balance.to_string(),
    }
    .to_string()
}

fn exposure_mode_text(mode: u16) -> String {
    match mode {
        0 => "auto",
        1 => "manual",
        2 => "autoBracket",
        _ => return mode.to_string(),
    }
    .to_string()
}

fn format_with_commas(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_document::{Rational, SignedRational};

    #[test]
    fn document_info_uses_stem_extension_and_photo_metadata() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let document = crate::image_document::ImageDocument::load(&path).unwrap();
        let info = FileInfo::from_document(&document);
        assert_eq!(info.name, "demo");
        assert_eq!(info.format, "jpg");
        // demo.jpg is untagged; the app treats it as sRGB, like Picview does.
        assert_eq!(info.photo.color_space.as_deref(), Some("RGB"));
        assert_eq!(
            info.photo.color_profile.as_deref(),
            Some("sRGB IEC61966-2.1")
        );
    }

    #[test]
    fn rows_follow_picview_order_and_formatting() {
        let info = FileInfo {
            name: "DSCF1612".to_string(),
            format: "JPG".to_string(),
            width: 5152,
            height: 7728,
            photo: PhotoMeta {
                date_taken: Some("2023:07:01 16:18:17".to_string()),
                make: Some("FUJIFILM".to_string()),
                model: Some("X-T5".to_string()),
                lens: Some("XF18-55mmF2.8-4 R LM OIS".to_string()),
                focal_length: Some(Rational {
                    numerator: 1800,
                    denominator: 100,
                }),
                focal_length_35mm: Some(27),
                iso: Some(500),
                aperture: Some(Rational {
                    numerator: 280,
                    denominator: 100,
                }),
                exposure_time: Some(Rational {
                    numerator: 10,
                    denominator: 5000,
                }),
                metering_mode: Some(5),
                exposure_program: Some(3),
                flash: Some(0),
                white_balance: Some(0),
                exposure_mode: Some(0),
                exposure_bias: Some(SignedRational {
                    numerator: 0,
                    denominator: 100,
                }),
                color_space: Some("RGB".to_string()),
                color_profile: Some("sRGB IEC61966-2.1".to_string()),
            },
            ..Default::default()
        };
        let labels: Vec<&str> = info.rows().iter().map(|(label, _)| *label).collect();
        assert_eq!(
            &labels[..7],
            &[
                "Name",
                "Format",
                "Size",
                "Created",
                "Modified",
                "Dimensions",
                "Megapixels",
            ]
        );
        assert_eq!(labels[7], "Date Taken");
        assert_eq!(labels[8], "Color Space");
        assert_eq!(labels[9], "Color Profile");
        assert_eq!(labels.last(), Some(&"Exposure Bias"));

        let rows: std::collections::HashMap<_, _> = info.rows().into_iter().collect();
        assert_eq!(rows["Dimensions"], "5152 x 7728");
        assert_eq!(rows["Megapixels"], "39.8");
        assert_eq!(rows["Focal Length"], "18.0mm");
        assert_eq!(rows["35mm Equivalent"], "27.0");
        assert_eq!(rows["ISO Speed"], "500");
        assert_eq!(rows["Aperture"], "f/2.8");
        assert_eq!(rows["Exposure Time"], "1/500");
        assert_eq!(rows["Metering Mode"], "pattern");
        assert_eq!(rows["Exposure Program"], "aperturePriority");
        assert_eq!(rows["Flash"], "didNotFire");
        assert_eq!(rows["White Balance"], "auto");
        assert_eq!(rows["Exposure Mode"], "auto");
        assert_eq!(rows["Exposure Bias"], "0.0");
    }

    #[test]
    fn an_unapplied_profile_is_marked_in_the_row() {
        let mut info = FileInfo {
            name: "scan".to_string(),
            ..Default::default()
        };
        info.photo.color_profile = Some("Nikon LS-5000".to_string());
        let plain = info
            .rows()
            .into_iter()
            .find(|(label, _)| *label == "Color Profile")
            .expect("the profile row")
            .1;
        assert_eq!(plain, "Nikon LS-5000");

        info.color_profile_unapplied = true;
        let marked = info
            .rows()
            .into_iter()
            .find(|(label, _)| *label == "Color Profile")
            .expect("the profile row")
            .1;
        assert!(marked.starts_with("Nikon LS-5000 ("), "got {marked}");
        assert!(
            marked.contains(&crate::i18n::t("not applied").to_string()),
            "the marker must be translated, got {marked}"
        );

        info.photo.color_profile = None;
        let unnamed = info
            .rows()
            .into_iter()
            .find(|(label, _)| *label == "Color Profile")
            .expect("a nameless unapplied profile still gets a row")
            .1;
        assert_eq!(unnamed, crate::i18n::t("not applied").to_string());
    }

    #[test]
    fn set_info_caches_rows_until_the_snapshot_changes() {
        let mut inspector = Inspector::default();
        assert!(inspector.rows().is_empty());

        inspector.set_info(FileInfo {
            name: "photo".to_string(),
            width: 640,
            height: 480,
            ..Default::default()
        });
        let rows = inspector.rows();
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].0, "Name");
        assert_eq!(rows[0].1.to_string(), "photo");
        assert_eq!(rows[5].0, "Dimensions");
        assert_eq!(rows[5].1.to_string(), "640 x 480");

        // A new snapshot replaces the cached list.
        inspector.set_info(FileInfo {
            name: "other".to_string(),
            ..Default::default()
        });
        assert_eq!(inspector.rows()[0].1.to_string(), "other");
    }

    #[test]
    fn set_histogram_folds_chart_columns_once() {
        let mut counts = Histogram::default();
        counts.red[0] = 1;
        counts.red[3] = 2;
        counts.red[255] = 5;
        counts.blue[128] = 4;
        counts.luma[200] = 6;
        counts.sampled = 12;

        let mut inspector = Inspector::default();
        inspector.set_histogram(Some(counts));
        let chart = inspector.chart.as_ref().expect("chart stored");
        assert_eq!(chart.red.len(), HISTOGRAM_BUCKETS);
        // 64 chart columns over 256 bins: bins 0..=3 fold into column 0 and
        // bin 255 lands in the last column.
        assert_eq!(chart.red[0], 3);
        assert_eq!(chart.red[HISTOGRAM_BUCKETS - 1], 5);
        assert_eq!(chart.blue[128 * HISTOGRAM_BUCKETS / histogram::BINS], 4);
        assert_eq!(chart.luma[200 * HISTOGRAM_BUCKETS / histogram::BINS], 6);
        // The luminance silhouette takes part in the shared normalisation.
        assert_eq!(chart.peak, 6.0);

        inspector.set_histogram(None);
        assert!(inspector.chart.is_none());
    }

    #[test]
    fn begin_histogram_refresh_drops_the_previous_chart_and_bumps_the_generation() {
        let mut counts = Histogram::default();
        counts.red[0] = 2;
        counts.sampled = 2;

        let mut inspector = Inspector::default();
        inspector.set_histogram(Some(counts));
        assert!(inspector.chart.is_some());

        let first = inspector.begin_histogram_refresh();
        assert!(inspector.chart.is_none());
        let second = inspector.begin_histogram_refresh();
        assert_eq!(second, first.wrapping_add(1));
        assert!(inspector.chart.is_none());
    }
}
