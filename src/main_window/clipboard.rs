//! Copying the current image and pasting images/URLs.

use super::*;

impl MainWindow {
    pub(super) fn copy_current(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let path = self.session.file_path_owned();
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        let rotation = self.session.rotation;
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
            document
                .full_resolution(rotation)
                .ok()
                .and_then(|document| document.frame_png_bytes(frame))
        });
        cx.spawn(async move |this, cx| {
            let png = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.session.clipboard_generation != generation {
                    return;
                }
                let Some(png) = png else {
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
            });
        })
        .detach();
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
                        if candidate.is_file() {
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
