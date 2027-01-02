//! Copying the current image and pasting images/URLs.

use super::MainWindow;
use crate::action_scope::ActionClass;
use crate::image_document::MemorySource;
use gpui_kit::{ClipboardEntry, ClipboardItem, ClipboardString, Context, ExternalPaths};
use std::path::PathBuf;

impl MainWindow {
    pub(super) fn copy_current(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let path = self.session.file_path_owned();
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        let orientation = self.session.orientation;
        // Put the path on the clipboard immediately so paste-as-file works
        // before the PNG finishes encoding; the bitmap is added afterwards.
        // Memory images have no file path, so only the bitmap is written.
        if let Some(path) = &path {
            cx.write_to_clipboard(ClipboardItem {
                entries: clipboard_path_entries(path),
            });
        }

        // The generation counter keeps a late bitmap from clobbering a newer copy.
        self.session.clipboard_generation = self.session.clipboard_generation.wrapping_add(1);
        let generation = self.session.clipboard_generation;
        let task = cx.background_executor().spawn(async move {
            let document = document.full_resolution(orientation).ok()?;
            // One RGBA copy feeds both representations: encoding PNG from the
            // same buffer avoids decoding (and copying) the frame twice, which
            // matters at 40 MP.
            let rgba = document.frame_rgba(frame)?;
            let dib = crate::platform::clipboard_dib(&rgba);
            // The pixels are in the working space (Display P3 on macOS), so the
            // clipboard PNG must carry the matching ICC or the receiving app
            // reads P3 numbers as sRGB and every colour shifts. Reuse the
            // export encoder for exactly the same tagging as "Save Image As";
            // on Windows/Linux the working space is sRGB and no profile is
            // written.
            let png = crate::exporter::encode_rgba(
                &rgba,
                crate::exporter::ExportOptions {
                    format: image::ImageFormat::Png,
                    icc: crate::image_document::working_space_icc(),
                    ..Default::default()
                },
            )
            .ok()?;
            Some((png, dib))
        });
        cx.spawn(async move |this, cx| {
            let encoded = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.session.clipboard_generation != generation {
                    return;
                }
                let Some((png, dib)) = encoded else {
                    return;
                };
                let mut entries = path
                    .as_ref()
                    .map(|path| clipboard_path_entries(path))
                    .unwrap_or_default();
                entries.push(ClipboardEntry::Image(gpui_kit::Image::from_bytes(
                    gpui_kit::ImageFormat::Png,
                    png,
                )));
                cx.write_to_clipboard(ClipboardItem { entries });
                // Win32: add CF_DIB and CF_HDROP, which the toolkit's own
                // clipboard write leaves out. Must follow the write above,
                // because that one empties the clipboard first.
                crate::platform::amend_image_clipboard(path.as_deref(), dib.as_deref());
            });
        })
        .detach();
    }

    /// Path actions for the title bar menu.
    pub(super) fn copy_current_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::String(ClipboardString::new(
                path.display().to_string(),
            ))],
        });
    }

    pub(super) fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut external_paths = Vec::new();
        let mut images: Vec<(String, Vec<u8>)> = Vec::new();
        let mut text_paths = Vec::new();
        let mut urls = Vec::new();

        for entry in item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    external_paths.extend(external.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => {
                    images.push((
                        format!("clipboard.{}", image.format.extension()),
                        image.bytes,
                    ));
                }
                ClipboardEntry::String(text) => {
                    let text = text.text.trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    if text.starts_with("http://") || text.starts_with("https://") {
                        urls.push(text);
                    } else {
                        let candidate = PathBuf::from(&text);
                        // A dropped folder is opened as "its first image", so
                        // clipboard text pointing at one takes the same path.
                        if candidate.is_file() || candidate.is_dir() {
                            text_paths.push(candidate);
                        }
                    }
                }
            }
        }

        // A copied image normally carries both the original path and pixels.
        // Prefer the path so we do not open the same image twice.
        if !external_paths.is_empty() {
            self.open_dropped_files(external_paths, cx);
        } else if !images.is_empty() {
            if images.len() > 1 {
                crate::log_warn!(
                    "clipboard contained {} images; opening the first one",
                    images.len()
                );
                crate::windows::open_alert(
                    cx,
                    crate::i18n::t("Only the first image on the clipboard was opened.").to_string(),
                );
            }
            let (name, bytes) = images.remove(0);
            self.open_memory(name, bytes, MemorySource::Clipboard, cx);
        } else if !text_paths.is_empty() {
            self.open_dropped_files(text_paths, cx);
        }
        for url in urls {
            crate::windows::open_url(cx, url);
        }
    }
}

/// Clipboard entries that let other applications paste the file itself.
fn clipboard_path_entries(path: &std::path::Path) -> Vec<ClipboardEntry> {
    vec![
        ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![path.to_path_buf()])),
        ClipboardEntry::String(ClipboardString::new(path.display().to_string())),
    ]
}
