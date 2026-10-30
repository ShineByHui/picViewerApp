//! Copying the current image and pasting images/URLs.

use super::*;

impl MainWindow {
    pub(super) fn copy_current(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.session.document.clone() else {
            return;
        };
        let Some(path) = self.session.image_path.clone() else {
            return;
        };
        let frame = if document.is_animated() {
            self.playback.animation_frame % document.meta.frames.max(1) as usize
        } else {
            0
        };
        // Put the path on the clipboard immediately so paste-as-file works
        // before the PNG finishes encoding; the bitmap is added afterwards.
        cx.write_to_clipboard(ClipboardItem {
            entries: clipboard_path_entries(&path),
        });

        // The generation counter keeps a late bitmap from clobbering a newer copy.
        self.session.clipboard_generation = self.session.clipboard_generation.wrapping_add(1);
        let generation = self.session.clipboard_generation;
        let task = cx
            .background_executor()
            .spawn(async move { document.frame_png_bytes(frame) });
        cx.spawn(async move |this, cx| {
            let png = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.session.clipboard_generation != generation {
                    return;
                }
                let Some(png) = png else {
                    return;
                };
                let mut entries = clipboard_path_entries(&path);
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
        let mut image_paths = Vec::new();
        let mut text_paths = Vec::new();
        let mut urls = Vec::new();

        for entry in item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(external) => {
                    external_paths.extend(external.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => {
                    let extension = image.format.extension();
                    let path = std::env::temp_dir().join(format!(
                        "picviewer-clipboard-{}.{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|duration| duration.as_nanos())
                            .unwrap_or(0),
                        extension
                    ));
                    if std::fs::write(&path, &image.bytes).is_ok() {
                        image_paths.push(path);
                    }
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
        let paths = if !external_paths.is_empty() {
            external_paths
        } else if !image_paths.is_empty() {
            image_paths
        } else {
            text_paths
        };
        if !paths.is_empty() {
            self.open_dropped_files(paths, cx);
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
