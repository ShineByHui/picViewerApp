//! The File Info window, matching qView's QVInfoDialog rows.

use std::{path::Path, time::SystemTime};

use chrono::{DateTime, Local};
use gpui_kit::{Context, FocusHandle, KeyDownEvent, Window, div, prelude::*, px, rgb};

use crate::theme::Palette;

#[derive(Debug, Clone, Default)]
pub struct FileInfo {
    pub name: String,
    pub mime: String,
    pub location: String,
    pub size_bytes: u64,
    pub modified: Option<SystemTime>,
    pub width: u32,
    pub height: u32,
    pub frames: Option<u32>,
}

impl FileInfo {
    /// Filesystem-only snapshot: name, location, size and modification time.
    /// Dimensions and the decoded MIME come from [`FileInfo::apply_document`],
    /// which avoids probing (and, for HEIC/AVIF/JXL, re-reading) the file on
    /// the UI thread every time the user switches images.
    pub fn from_path(path: &Path) -> Self {
        let mut info = Self {
            name: path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("")
                .to_string(),
            location: path
                .parent()
                .map(|parent| parent.display().to_string())
                .unwrap_or_default(),
            mime: mime_guess::from_path(path)
                .first_or_octet_stream()
                .essence_str()
                .to_string(),
            ..Default::default()
        };
        if let Ok(metadata) = std::fs::metadata(path) {
            info.size_bytes = metadata.len();
            info.modified = metadata.modified().ok();
        }
        info
    }

    /// Snapshot for a memory-backed image: the name and size are known, and the
    /// location row shows where the bytes came from instead of a path.
    pub fn from_document(document: &crate::image_document::ImageDocument) -> Self {
        let mut info = Self {
            name: document.name.clone(),
            size_bytes: document.meta.file_size,
            location: match &document.origin {
                crate::image_document::DocumentOrigin::Memory { source, .. } => {
                    crate::i18n::t(source.label()).to_string()
                }
                crate::image_document::DocumentOrigin::File(path) => path
                    .parent()
                    .map(|parent| parent.display().to_string())
                    .unwrap_or_default(),
            },
            ..Default::default()
        };
        info.apply_document(document);
        info
    }

    /// Fill in the values that are already known from the decoded document.
    pub fn apply_document(&mut self, document: &crate::image_document::ImageDocument) {
        self.apply_meta(&document.meta);
        self.frames = document.frame_count();
    }

    /// Fill in dimensions and the decoded MIME from header metadata. Used as a
    /// fallback when the image failed to decode, so no pixels are involved.
    pub fn apply_meta(&mut self, meta: &crate::image_document::ImageMeta) {
        self.width = meta.width;
        self.height = meta.height;
        if meta.frames > 1 {
            self.frames = Some(meta.frames);
        }
        if let Some(mime) = meta
            .mime_override
            .or_else(|| crate::image_document::format_mime(meta.format))
        {
            self.mime = mime.to_string();
        }
    }

    fn dimensions_text(&self) -> String {
        if self.width == 0 || self.height == 0 {
            "—".to_string()
        } else {
            let megapixels =
                ((self.width as f64 * self.height as f64) / 1_000_000.0 * 10.0).round() / 10.0;
            format!("{} x {} ({} MP)", self.width, self.height, megapixels)
        }
    }

    fn aspect_text(&self) -> String {
        if self.width == 0 || self.height == 0 {
            return "—".to_string();
        }
        let gcd = gcd(self.width, self.height);
        format!("{}:{}", self.width / gcd, self.height / gcd)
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

    fn modified_text(&self) -> String {
        let Some(modified) = self.modified else {
            return "—".to_string();
        };
        // qView formats with QLocale; ask the platform for that when possible.
        if let Some(text) = crate::platform::current().format_datetime(modified) {
            return text;
        }
        let datetime: DateTime<Local> = modified.into();
        if crate::i18n::language().starts_with("zh") {
            datetime.format("%Y年%m月%d日 %H:%M:%S").to_string()
        } else {
            datetime.format("%Y-%m-%d %H:%M:%S").to_string()
        }
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let temp = b;
        b = a % b;
        a = temp;
    }
    a.max(1)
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

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1000.0;
    const MB: f64 = KB * 1000.0;
    const GB: f64 = MB * 1000.0;
    let bytes_f = bytes as f64;
    if bytes_f < KB {
        format!("{bytes} B")
    } else if bytes_f < MB {
        format!("{:.1} kB", bytes_f / KB)
    } else if bytes_f < GB {
        format!("{:.1} MB", bytes_f / MB)
    } else {
        format!("{:.2} GB", bytes_f / GB)
    }
}

pub struct InfoDialog {
    info: FileInfo,
    focus_handle: FocusHandle,
    first_frame: bool,
    applied_language: String,
}

impl InfoDialog {
    pub fn new(info: FileInfo, cx: &mut Context<Self>) -> Self {
        Self {
            info,
            focus_handle: cx.focus_handle(),
            first_frame: true,
            applied_language: crate::i18n::language(),
        }
    }

    pub fn set_info(&mut self, info: FileInfo, cx: &mut Context<Self>) {
        self.info = info;
        cx.notify();
    }
}

impl gpui_kit::Render for InfoDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::language();
        if self.applied_language != language {
            self.applied_language = language;
            window.set_window_title(&crate::i18n::t("File Info"));
        }
        if self.first_frame {
            self.first_frame = false;
            crate::ui::window::install_hide_on_close(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.focus(&self.focus_handle, cx);
        }
        let palette = Palette::for_window(window);
        let rows: [(&str, String); 7] = [
            ("Name:", self.info.name.clone()),
            ("Type:", self.info.mime.clone()),
            ("Location:", self.info.location.clone()),
            ("Size:", self.info.size_text()),
            ("Modified:", self.info.modified_text()),
            ("Dimensions:", self.info.dimensions_text()),
            ("Aspect Ratio:", self.info.aspect_text()),
        ];

        let mut form = div().flex().flex_col().gap(px(3.));
        for (label, value) in rows {
            form = form.child(info_row(label, value, palette));
        }
        if let Some(frames) = self.info.frames {
            form = form.child(info_row("Frames:", frames.to_string(), palette));
        }

        crate::ui::title_bar::wrap(
            window,
            div()
                .id("info-window")
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(palette.window_bg))
                .text_color(rgb(palette.text))
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(|_this, event: &KeyDownEvent, window, _cx| {
                    if event.keystroke.key == "escape" {
                        crate::ui::window::hide_window(window);
                    }
                }))
                .p(px(16.))
                .child(form)
                .into_any_element(),
            crate::i18n::t("File Info"),
            palette,
            palette.window_bg,
            crate::ui::title_bar::DIALOG_CONTROLS,
        )
    }
}

fn info_row(label: &'static str, value: String, palette: Palette) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .w_full()
        .min_h(px(21.))
        .child(
            div()
                .w(px(86.))
                .flex_none()
                .flex()
                .justify_end()
                .pr(px(7.))
                .text_size(px(13.))
                .text_color(rgb(palette.text))
                .child(crate::i18n::t(label)),
        )
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(13.))
                .text_color(rgb(palette.text))
                .cursor_text()
                .child(value),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_info_fills_file_location_from_the_path() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let document = crate::image_document::ImageDocument::load(&path).unwrap();
        let info = FileInfo::from_document(&document);
        assert_eq!(info.name, "demo.jpg");
        assert_eq!(info.location, path.parent().unwrap().display().to_string());
    }
}
