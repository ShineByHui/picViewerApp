//! file ops for windows.

use super::*;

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
                    open_alert(cx, error);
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
        open_alert(cx, "Could not determine the file's folder.".to_string());
        return;
    };
    if !crate::platform::current().is_valid_file_name(&new_name) {
        open_alert(
            cx,
            "The file name is not valid on this platform.".to_string(),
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
        open_alert(cx, error);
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
/// Show the native multi-file picker and route the selection into windows.
pub fn open_file_dialog(cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(crate::i18n::t("Open Images")),
    });

    cx.spawn(async move |cx| match receiver.await {
        Ok(Ok(Some(paths))) => {
            if paths.is_empty() {
                return;
            }
            if let Some(chosen) = paths.first().cloned() {
                cx.update(|cx| remember_dialog_directory(cx, &chosen));
            }
            // GPUI's prompt has no name filters, so apply qView's extension
            // filter after the fact and tell the user what was skipped.
            let (paths, skipped) = filter_selected_images(paths);
            if !skipped.is_empty() {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf(
                            "Skipped {} unsupported file(s).",
                            &[&skipped.len().to_string()],
                        ),
                    );
                });
            }
            let mut paths = paths.into_iter();
            let Some(first) = paths.next() else {
                return;
            };
            let main_view = cx.update(|cx| crate::windows::active_main_view(cx));
            if let Some(view) = main_view {
                view.update(cx, |main, cx| main.open_path_from_dialog(first, cx));
            } else {
                cx.update(|cx| {
                    open_main_window(cx, Some(first));
                });
            }
            for path in paths {
                cx.update(|cx| {
                    open_main_window(cx, Some(path));
                });
            }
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
