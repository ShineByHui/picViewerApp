//! Application-level file selection and routing into windows.

use super::dialogs::open_alert;
use super::main_windows::{
    active_main_view, dialog_directory, open_main_window, remember_dialog_directory,
    reveal_main_window_if_needed, view_for_image_path,
};
use crate::app_state::AppState;
use gpui_kit::{App, PathPromptOptions};
use std::path::PathBuf;

/// Split selected paths into images and everything else (directories included).
fn filter_selected_images(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut images = Vec::new();
    let mut skipped = Vec::new();
    for path in paths {
        if path.is_dir() || crate::image_document::is_image_path(&path) {
            images.push(path);
        } else {
            skipped.push(path);
        }
    }
    (images, skipped)
}

/// Route an Open selection into windows (shared by the native and GPUI paths).
fn open_selected_images(cx: &mut App, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    if let Some(chosen) = paths.first().cloned() {
        remember_dialog_directory(cx, &chosen);
    }
    // The native panel filters by extension; the GPUI prompt cannot, so apply
    // qView's extension filter after the fact and tell the user what was skipped.
    let (paths, skipped) = filter_selected_images(paths);
    if !skipped.is_empty() {
        open_alert(
            cx,
            crate::i18n::tf(
                "Skipped {} unsupported file(s).",
                &[&skipped.len().to_string()],
            ),
        );
    }
    let mut paths = paths.into_iter();
    let Some(first) = paths.next() else {
        return;
    };
    reveal_main_window_if_needed(cx);
    if let Some(view) = active_main_view(cx) {
        view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
    } else {
        open_main_window(cx, Some(first));
    }
    for path in paths {
        open_main_window(cx, Some(path));
    }
}
/// Pick an arbitrary application bundle for "Other…".
pub fn choose_open_with_app(cx: &mut App, target: PathBuf) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: true,
        multiple: false,
        prompt: Some(crate::i18n::t("Choose an application")),
    });
    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            let Some(app) = paths.first() else {
                return;
            };
            let app = app.clone();
            let target = target.clone();
            cx.update(move |cx| {
                if let Err(error) = crate::platform::current().open_with(&target, &app) {
                    open_alert(cx, crate::ui::error_text::file_op_message(&error));
                }
            });
        }
        Ok(Err(error)) => {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not open app picker: {}", &[&error.to_string()]),
                )
            });
        }
        _ => {}
    })
    .detach();
}
/// Execute a confirmed delete against the current main window.
pub fn perform_delete(cx: &mut App, path: PathBuf, permanent: bool, remember: bool) {
    if remember && !permanent {
        let state = cx.global_mut::<AppState>();
        state.prefs.options.ask_delete = false;
        state.save();
    }
    if let Some(view) = view_for_image_path(cx, &path).or_else(|| active_main_view(cx)) {
        view.update(cx, |main, cx| main.perform_delete(path, permanent, cx));
    }
}
/// Rename the current file and update the viewer.
pub fn perform_rename(cx: &mut App, path: PathBuf, new_name: String) {
    let Some(parent) = path.parent() else {
        open_alert(
            cx,
            crate::i18n::t("Could not determine the file's folder.").to_string(),
        );
        return;
    };
    if !crate::platform::current().is_valid_file_name(&new_name) {
        open_alert(
            cx,
            crate::i18n::t("The file name is not valid on this platform.").to_string(),
        );
        return;
    }
    let target = parent.join(&new_name);
    if target == path {
        return;
    }
    if target.exists() && !same_file(&path, &target) {
        open_alert(
            cx,
            crate::i18n::tf(
                "A file named {} already exists.",
                &[&target.display().to_string()],
            ),
        );
        return;
    }
    if let Err(error) = crate::platform::current().rename(&path, &target) {
        let error = error.or_kind(crate::errors::FileOpErrorKind::Rename);
        crate::log_warn!("rename failed ({:?}): {error}", error.kind());
        open_alert(cx, crate::ui::error_text::file_op_message(&error));
        return;
    }
    if let Some(view) = view_for_image_path(cx, &path).or_else(|| active_main_view(cx)) {
        view.update(cx, |main, cx| main.perform_rename(path, target, cx));
    }
}
fn same_file(left: &std::path::Path, right: &std::path::Path) -> bool {
    match (
        std::fs::canonicalize(left).ok(),
        std::fs::canonicalize(right).ok(),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Reveal `path` in the system file manager without blocking the caller.
///
/// Runs on a short-lived dedicated thread rather than the background executor:
/// the reveal must not queue behind the executor's long blocking decodes and
/// resamples, and a fresh thread starts in the COM apartment state the
/// Windows shell handoff initializes (STA) instead of inheriting whatever a
/// pooled worker last left behind.
pub fn reveal_in_file_manager(path: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("picviewer-reveal".into())
        .spawn(move || {
            if let Err(error) = crate::platform::current().reveal_in_file_manager(&path) {
                crate::log_warn!("{error}");
            }
        });
    if let Err(error) = spawned {
        crate::log_warn!("could not start the reveal thread: {error}");
    }
}
/// Show the native multi-file picker and route the selection into windows.
pub fn open_file_dialog(cx: &mut App) {
    // macOS gets an NSOpenPanel restricted to image extensions; other platforms
    // return None and keep using GPUI's unfiltered prompt.
    let directory = dialog_directory(cx, None);
    if let Some(receiver) = crate::platform::current().pick_image_files(true, Some(&directory)) {
        cx.spawn(async move |cx| {
            if let Ok(Some(paths)) = receiver.await {
                cx.update(|cx| open_selected_images(cx, paths));
            }
        })
        .detach();
        return;
    }

    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(crate::i18n::t("Open Images")),
    });

    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            cx.update(|cx| open_selected_images(cx, paths));
        }
        Ok(Ok(None)) => {}
        Ok(Err(error)) => {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not open file dialog: {}", &[&error.to_string()]),
                )
            });
        }
        Err(_) => {}
    })
    .detach();
}
