//! downloads for windows.

use super::*;

/// Download an image URL to a temporary file and open it.
///
/// Mirrors qView's Open URL flow: a cancellable progress window, a size cap, and
/// validation of the downloaded bytes before they reach the viewer.
pub fn open_url(cx: &mut App, url: String) {
    const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
    const CHUNK: usize = 64 * 1024;

    if !url.starts_with("http://") && !url.starts_with("https://") {
        open_alert(
            cx,
            "Only http:// and https:// URLs are supported.".to_string(),
        );
        return;
    }

    let (progress_window, progress_view, cancelled, generation) = open_download_progress(cx);
    let request = cx.http_client().get(&url, AsyncBody::empty(), true);
    cx.spawn(async move |cx| {
        use futures::AsyncReadExt;

        let outcome: Result<Option<PathBuf>, PlatformError> = async {
            let mut response = request.await.map_err(|error| {
                PlatformError::new(
                    crate::errors::PlatformErrorKind::Http,
                    crate::i18n::tf("Could not download image: {}", &[&error.to_string()]),
                )
            })?;
            if !response.status().is_success() {
                return Err(PlatformError::new(
                    crate::errors::PlatformErrorKind::Http,
                    crate::i18n::tf(
                        "Download failed with HTTP {}.",
                        &[&response.status().to_string()],
                    ),
                ));
            }
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            let total = response
                .headers()
                .get("content-length")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            // Fail before downloading anything when the server already says the
            // body is too large.
            if total.is_some_and(|total| total > MAX_DOWNLOAD) {
                return Err(PlatformError::new(
                    crate::errors::PlatformErrorKind::Http,
                    "Image download exceeded 64 MB.",
                ));
            }

            let body = response.body_mut();
            let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(MAX_DOWNLOAD) as usize);
            let mut buffer = vec![0u8; CHUNK];
            let mut received = 0u64;
            loop {
                if cancelled.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                let read = body.read(&mut buffer).await.map_err(|error| {
                    crate::i18n::tf("Could not read image: {}", &[&error.to_string()])
                })?;
                if read == 0 {
                    break;
                }
                received = received.saturating_add(read as u64);
                if received > MAX_DOWNLOAD {
                    return Err(PlatformError::new(
                        crate::errors::PlatformErrorKind::Http,
                        "Image download exceeded 64 MB.",
                    ));
                }
                bytes.extend_from_slice(&buffer[..read]);
                if let Some(view) = &progress_view {
                    view.update(cx, |dialog, cx| {
                        dialog.set_progress(generation, received, total, cx);
                    });
                }
            }
            if cancelled.load(Ordering::SeqCst) {
                return Ok(None);
            }

            // Trust the bytes, not the server's Content-Type.
            let mime = crate::image_document::sniff_image(&bytes)
                .ok_or_else(|| "Downloaded data is not a supported image.".to_string())?;
            let extension = image_extension_from(mime, &content_type, &url);
            let path = std::env::temp_dir().join(format!(
                "picviewer-url-{}.{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0),
                extension
            ));
            std::fs::write(&path, &bytes).map_err(|error| {
                crate::i18n::tf("Could not save downloaded image: {}", &[&error.to_string()])
            })?;
            // Keep downloaded images private to the current user.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            if cancelled.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&path);
                return Ok(None);
            }
            Ok(Some(path))
        }
        .await;

        // Only the transfer that still owns the window may finish and hide it.
        let owns_window = progress_view
            .as_ref()
            .map(|view| view.read_with(cx, |dialog, _| dialog.owns(generation)))
            .unwrap_or(true);
        if owns_window {
            if let Some(view) = &progress_view {
                view.update(cx, |dialog, _cx| dialog.finish());
            }
            if let Some(window) = progress_window {
                let _ = window.update(cx, |_, window, _| crate::ui::window::hide_window(window));
            }
        }
        match outcome {
            Ok(Some(path)) => {
                cx.update(move |cx| {
                    if let Some(view) = aim_main_view(cx) {
                        let path = path.clone();
                        view.update(cx, |main, cx| main.open_temporary_path(path, cx));
                    } else {
                        open_main_window(cx, Some(path));
                    }
                });
            }
            Ok(None) => {}
            Err(message) => {
                cx.update(|cx| open_alert(cx, message));
            }
        }
    })
    .detach();
}
/// Show (or reuse) the download progress window and return its cancel flag.
fn open_download_progress(
    cx: &mut App,
) -> (
    Option<AnyWindowHandle>,
    Option<Entity<ProgressDialog>>,
    Arc<AtomicBool>,
    u64,
) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let generation = {
        let state = cx.global_mut::<AppState>();
        state.dialogs.progress.generation = state.dialogs.progress.generation.wrapping_add(1);
        state.dialogs.progress.generation
    };
    // Abort whatever the window was showing before it is reused.
    if let Some(previous) = cx.global::<AppState>().dialogs.progress.cancel.clone() {
        previous.store(true, Ordering::SeqCst);
    }
    let existing = {
        let state = cx.global::<AppState>();
        match (
            state.dialogs.progress.slot.window,
            state.dialogs.progress.slot.view.clone(),
        ) {
            (Some(window), Some(view)) => Some((window, view)),
            _ => None,
        }
    };
    if let Some((window, view)) = existing {
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Open URL..."));
        });
        view.update(cx, |dialog, cx| {
            dialog.reset(cancelled.clone(), generation, "Downloading image...");
            cx.notify();
        });
        cx.global_mut::<AppState>().dialogs.progress.cancel = Some(cancelled.clone());
        show_progress_when_ready(window, view.clone(), generation, cx);
        return (Some(window), Some(view), cancelled, generation);
    }

    let options = dialog_options("Open URL...", 440., 168., cx);
    let opened = gpui_kit::open_window(options, cx, {
        let cancelled = cancelled.clone();
        move |_, cx| {
            cx.new(move |cx| {
                ProgressDialog::new("Downloading image...", cancelled.clone(), generation, cx)
            })
        }
    });
    match opened {
        Ok((window, view)) => {
            let state = cx.global_mut::<AppState>();
            state.dialogs.progress.slot.window = Some(window);
            state.dialogs.progress.slot.view = Some(view.clone());
            state.dialogs.progress.cancel = Some(cancelled.clone());
            show_progress_when_ready(window, view.clone(), generation, cx);
            (Some(window), Some(view), cancelled, generation)
        }
        Err(_) => (None, None, cancelled, generation),
    }
}
fn image_extension_from(mime: &str, content_type: &str, url: &str) -> String {
    if let Some(extension) = extension_for_mime(mime) {
        return extension.to_string();
    }
    let content_type = content_type.split(';').next().unwrap_or("").trim();
    if let Some(extension) = extension_for_mime(content_type) {
        return extension.to_string();
    }
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    std::path::Path::new(without_query)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .unwrap_or_else(|| "img".to_string())
}
fn extension_for_mime(mime: &str) -> Option<&'static str> {
    Some(match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/heic" => "heic",
        "image/jp2" => "jp2",
        "image/jxl" => "jxl",
        "image/x-icon" => "ico",
        "image/x-portable-anymap" => "pnm",
        "image/vnd-ms.dds" => "dds",
        "image/qoi" => "qoi",
        "image/vnd.radiance" => "hdr",
        "image/x-exr" => "exr",
        "image/x-farbfeld" => "ff",
        "image/x-tga" => "tga",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_extensions_prefer_sniffed_mime() {
        assert_eq!(
            image_extension_from("image/png", "image/jpeg; charset=binary", ""),
            "png"
        );
        assert_eq!(
            image_extension_from("image/x-unknown", "image/jpeg; charset=binary", ""),
            "jpg"
        );
        assert_eq!(
            image_extension_from("", "", "https://example.com/a.PNG?x=1"),
            "png"
        );
        assert_eq!(
            image_extension_from("image/x-unknown", "", "https://example.com/image"),
            "img"
        );
    }
}
