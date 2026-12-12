//! Open URL downloads and progress reporting.

use super::dialogs::{open_alert, take_live_dialog};

use super::main_windows::{aim_main_view, open_main_window_task, reveal_main_window_if_needed};
use super::{dialog_options, show_progress_when_ready};
use crate::app_state::AppState;
use crate::dialogs::progress::ProgressDialog;
use crate::errors::PlatformError;
use gpui_kit::http_client::AsyncBody;
use gpui_kit::{AnyWindowHandle, App, AppContext, Entity};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Download an image URL into memory and open it.
///
/// Mirrors qView's Open URL flow: a cancellable progress window, a size cap, and
/// validation of the downloaded bytes before they reach the viewer.
pub fn open_url(cx: &mut App, url: String) {
    const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
    const CHUNK: usize = 64 * 1024;

    if !url.starts_with("http://") && !url.starts_with("https://") {
        open_alert(
            cx,
            crate::i18n::t("Only http:// and https:// URLs are supported.").to_string(),
        );
        return;
    }

    let request = cx.http_client().get(&url, AsyncBody::empty(), true);
    cx.spawn(async move |cx| {
        use futures::AsyncReadExt;

        let (progress_window, progress_view, cancelled, generation) =
            open_download_progress(cx).await;

        let outcome: Result<Option<(String, Vec<u8>)>, PlatformError> = async {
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
                    crate::i18n::t("Image download exceeded 64 MB.").to_string(),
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
                        crate::i18n::t("Image download exceeded 64 MB.").to_string(),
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
            let mime = crate::image_document::sniff_image(&bytes).ok_or_else(|| {
                crate::i18n::t("Downloaded data is not a supported image.").to_string()
            })?;
            let extension = image_extension_from(mime, &content_type, &url);
            let name = download_name(&url, &extension);
            if cancelled.load(Ordering::SeqCst) {
                return Ok(None);
            }
            Ok(Some((name, bytes)))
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
            Ok(Some((name, bytes))) => {
                cx.update(reveal_main_window_if_needed);
                let target = match cx.update(|cx| aim_main_view(cx)) {
                    Some(view) => Some(view),
                    None => cx.update(|cx| open_main_window_task(cx, None)).await,
                };
                if let Some(target) = target {
                    cx.update(move |cx| {
                        target.update(cx, |main, cx| {
                            main.open_memory(
                                name,
                                bytes,
                                crate::image_document::MemorySource::Download,
                                cx,
                            )
                        });
                    });
                }
            }
            Ok(None) => {}
            Err(error) => {
                crate::log_warn!("download failed ({:?}): {error}", error.kind());
                cx.update(|cx| open_alert(cx, crate::ui::error_text::platform_message(&error)));
            }
        }
    })
    .detach();
}
/// Show (or reuse) the download progress window and return its cancel flag.
async fn open_download_progress(
    cx: &mut gpui_kit::AsyncApp,
) -> (
    Option<AnyWindowHandle>,
    Option<Entity<ProgressDialog>>,
    Arc<AtomicBool>,
    u64,
) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let generation = cx.update(|cx| {
        let state = cx.global_mut::<AppState>();
        state.ui.dialogs.progress.generation = state.ui.dialogs.progress.generation.wrapping_add(1);
        state.ui.dialogs.progress.generation
    });
    // Abort whatever the window was showing before it is reused.
    if let Some(previous) =
        cx.update(|cx| cx.global::<AppState>().ui.dialogs.progress.cancel.clone())
    {
        previous.store(true, Ordering::SeqCst);
    }
    // Reuse the progress window only while it still exists. Windows and Linux
    // destroy it on Cancel, so a cached handle would otherwise be reused for the
    // next download and never shown.
    let existing = cx.update(|cx| {
        let (window, view) = take_live_dialog(cx, |state| &mut state.ui.dialogs.progress.slot)?;
        let _ = window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Open URL..."));
        });
        view.update(cx, |dialog, cx| {
            dialog.reset(cancelled.clone(), generation, "Downloading image...");
            cx.notify();
        });
        cx.global_mut::<AppState>().ui.dialogs.progress.cancel = Some(cancelled.clone());
        show_progress_when_ready(window, view.clone(), generation, cx);
        Some((Some(window), Some(view), cancelled.clone(), generation))
    });
    if let Some(existing) = existing {
        return existing;
    }

    let opened = cx.update(|cx| {
        let options = dialog_options("Open URL...", 440., 168., cx);
        gpui_kit::open_window(options, cx, {
            let cancelled = cancelled.clone();
            move |_, cx| {
                cx.new(move |cx| {
                    ProgressDialog::new("Downloading image...", cancelled.clone(), generation, cx)
                })
            }
        })
    });
    match opened.await {
        Ok((window, view)) => {
            cx.update(|cx| {
                {
                    let state = cx.global_mut::<AppState>();
                    state.ui.dialogs.progress.slot.window = Some(window);
                    state.ui.dialogs.progress.slot.view = Some(view.clone());
                    state.ui.dialogs.progress.cancel = Some(cancelled.clone());
                }
                show_progress_when_ready(window, view.clone(), generation, cx);
            });
            (Some(window), Some(view), cancelled, generation)
        }
        Err(_) => (None, None, cancelled, generation),
    }
}
/// Display name for a downloaded image, derived from the URL's last segment.
fn download_name(url: &str, extension: &str) -> String {
    let candidate = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .unwrap_or("");
    let stem = std::path::Path::new(candidate)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("download");
    let stem: String = stem
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':') {
                '_'
            } else {
                ch
            }
        })
        .take(80)
        .collect();
    format!("{stem}.{extension}")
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
