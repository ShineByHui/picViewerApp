//! Reusable dialog windows and their show/reuse lifecycle.

use crate::app_state;
use crate::app_state::{AppState, DialogSlot};
use crate::dialogs::about::AboutDialog;
use crate::dialogs::crop::CropWindow;
use crate::dialogs::export::ExportDialog;
use crate::dialogs::message::MessageDialog;
use crate::dialogs::open_with::OpenWithDialog;
use crate::dialogs::options::OptionsDialog;
use crate::dialogs::progress::ProgressDialog;
use crate::dialogs::prompt::PromptDialog;
use crate::dialogs::welcome::WelcomeDialog;
use crate::main_window::MainWindow;
use gpui_kit::TaskExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, TitlebarOptions, WindowBounds, WindowKind,
    WindowOptions, px, size,
};
use std::path::PathBuf;

/// Take the live window/view pair out of a dialog slot, clearing dead handles.
///
/// macOS hides dialogs with `orderOut:` so the handle stays valid; Windows and
/// Linux destroy the window, which leaves a dangling handle and view behind.
/// Every opener goes through this check so a dismissed dialog is rebuilt instead
/// of silently failing to show.
pub(super) fn take_live_dialog<T: 'static>(
    cx: &mut App,
    slot: impl Fn(&mut AppState) -> &mut DialogSlot<T>,
) -> Option<(AnyWindowHandle, Entity<T>)> {
    let (window, view) = {
        let state = cx.global_mut::<AppState>();
        let slot = slot(state);
        (slot.window, slot.view.clone())
    };
    let window = window.filter(|window| dialog_window_alive(*window, cx));
    if window.is_none() || view.is_none() {
        let state = cx.global_mut::<AppState>();
        let slot = slot(state);
        slot.window = None;
        slot.view = None;
        return None;
    }
    Some((window?, view?))
}

fn remember_dialog<T: 'static>(
    cx: &mut App,
    slot: impl Fn(&mut AppState) -> &mut DialogSlot<T>,
    window: AnyWindowHandle,
    view: Option<Entity<T>>,
) {
    let state = cx.global_mut::<AppState>();
    let slot = slot(state);
    slot.window = Some(window);
    slot.view = view;
}

/// A cached dialog window that is still alive, plus whether it is on screen.
struct LiveDialog<T> {
    window: AnyWindowHandle,
    view: Entity<T>,
    visible: bool,
}

impl<T: 'static> LiveDialog<T> {
    fn block(&self, cx: &mut App) {
        crate::windows::mark_dialog_blocker(cx, self.window.window_id(), true);
    }
}

fn reuse_dialog<T: 'static>(
    cx: &mut App,
    slot: impl Fn(&mut AppState) -> &mut DialogSlot<T>,
) -> Option<LiveDialog<T>> {
    let (window, view) = take_live_dialog(cx, slot)?;
    let visible = window
        .update(cx, |_, window, _| window.is_visible())
        .unwrap_or(false);
    Some(LiveDialog {
        window,
        view,
        visible,
    })
}

/// Open a new dialog window, remember it for reuse, and show it.
///
/// Dismissed dialogs are rebuilt through this path on Windows/Linux, where
/// closing really destroys the window; on macOS the same slot is re-shown by
/// [`reuse_dialog`] because the window is only hidden.
fn open_dialog<T: 'static + gpui_kit::Render>(
    cx: &mut App,
    slot: fn(&mut AppState) -> &mut DialogSlot<T>,
    options: WindowOptions,
    label: &'static str,
    block: bool,
    maximize: bool,
    build: impl FnOnce(&mut gpui_kit::Window, &mut App) -> Entity<T> + 'static,
) {
    // Window creation is a task since gpui-kit 0.13, so the slot stays empty
    // until the task runs. Mark it pending first: a second request in the same
    // tick would otherwise pass `reuse_dialog` and open a duplicate window.
    {
        let state = cx.global_mut::<AppState>();
        let dialog = slot(state);
        if dialog.pending {
            return;
        }
        dialog.pending = true;
    }
    let opened = gpui_kit::open_window(options, cx, build);
    let task = cx.spawn(async move |cx| -> anyhow::Result<()> {
        let opened = opened.await;
        cx.update(|cx| {
            let state = cx.global_mut::<AppState>();
            slot(state).pending = false;
        });
        let (handle, view) =
            opened.map_err(|error| anyhow::anyhow!("could not open {label} window: {error:?}"))?;
        cx.update(|cx| {
            remember_dialog(cx, slot, handle, Some(view.clone()));
            if block {
                crate::windows::mark_dialog_blocker(cx, handle.window_id(), true);
            }
            if maximize {
                defer_show_maximized(handle, cx);
            } else {
                defer_show(handle, cx);
            }
        });
        Ok(())
    });
    task.detach_and_log_err(cx);
}

pub fn open_options_window(cx: &mut App) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.options) {
        if !dialog.visible {
            dialog.view.update(cx, |this, cx| this.reload(cx));
        }
        defer_show(dialog.window, cx);
        return;
    }

    let options = dialog_options("Settings", 680., 640., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.options,
        options,
        "Settings",
        false,
        false,
        |_, cx| cx.new(OptionsDialog::new),
    );
}
/// Show the "Save Image As" options dialog for `document`.
///
/// `after_export` runs once the file is on disk, letting the crop window adopt
/// the cropped document only after a successful save.
#[allow(clippy::too_many_arguments)]
pub fn open_export_window(
    cx: &mut App,
    document: crate::image_document::ImageDocument,
    source: Option<PathBuf>,
    frame: usize,
    source_replay: crate::windows::SourceReplay,
    name_suffix: Option<&'static str>,
    after_export: Option<crate::windows::ExportCompletion>,
) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.export) {
        // A crop window's Save As is waiting on this dialog; resetting it for
        // another document would drop the callback and never install the crop.
        if dialog.visible && dialog.view.read(cx).has_pending_completion() {
            defer_show(dialog.window, cx);
            return;
        }
        dialog.view.update(cx, |this, cx| {
            this.reset(
                document,
                source,
                frame,
                source_replay,
                name_suffix,
                after_export,
                cx,
            )
        });
        dialog.block(cx);
        defer_show(dialog.window, cx);
        return;
    }

    let options = dialog_options("Export Image", 480., 300., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.export,
        options,
        "Export Image",
        true,
        false,
        move |_, cx| {
            cx.new(move |cx| {
                let mut dialog = ExportDialog::new(cx);
                dialog.reset(
                    document,
                    source,
                    frame,
                    source_replay,
                    name_suffix,
                    after_export,
                    cx,
                );
                dialog
            })
        },
    );
}

pub(super) fn dialog_options(
    title: &'static str,
    width: f32,
    height: f32,
    cx: &mut App,
) -> WindowOptions {
    // The title bar is drawn inside the window, so grow it to keep the content
    // area the size the dialog was designed for.
    let height = if crate::ui::title_bar::enabled() {
        height + crate::ui::title_bar::HEIGHT
    } else {
        height
    };
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx));
    dialog_window_options(title, bounds, false, cx)
}

/// Like [`dialog_options`], but opens zoomed to the available screen area.
/// The size passed in is the restore size used when the window is unzoomed.
pub(super) fn maximized_dialog_options(
    title: &'static str,
    width: f32,
    height: f32,
    cx: &mut App,
) -> WindowOptions {
    let height = if crate::ui::title_bar::enabled() {
        height + crate::ui::title_bar::HEIGHT
    } else {
        height
    };
    let restore = Bounds::centered(None, size(px(width), px(height)), cx);
    // AppKit ignores/races the zoom performed during window creation, so on
    // macOS create at the restore size and zoom once after the window is shown
    // (`defer_show_maximized`). Other platforms let the window manager maximize.
    // The gpui-pre test platform leaves `zoom()` unimplemented, so a
    // `Maximized` window would panic inside `Window::new`; tests run windowed
    // and still exercise the same `maximize_window` call sites.
    let bounds = if cfg!(target_os = "macos") || cx.is_test() {
        WindowBounds::Windowed(restore)
    } else {
        WindowBounds::Maximized(restore)
    };
    dialog_window_options(title, bounds, true, cx)
}

fn dialog_window_options(
    title: &'static str,
    bounds: WindowBounds,
    resizable: bool,
    _cx: &mut App,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(crate::i18n::t(title)),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        kind: WindowKind::Normal,
        focus: true,
        is_resizable: resizable,
        is_minimizable: false,
        window_decorations: crate::ui::title_bar::decorations(),
        app_id: Some(crate::theme::APP_ID.into()),
        ..Default::default()
    }
}
fn defer_show_maximized(handle: gpui_kit::AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        crate::windows::set_crop_active(cx, true);
        let _ = handle.update(cx, |_, window, cx| {
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::show_window(window);
            crate::ui::window::maximize_window(window, cx);
            crate::ui::window::configure_dialog_window(window);
            window.activate_window();
        });
    });
}
fn defer_show(handle: gpui_kit::AnyWindowHandle, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| {
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::show_window(window);
            crate::ui::window::configure_dialog_window(window);
            window.activate_window();
        });
    });
}
pub(super) fn show_progress_when_ready(
    window: AnyWindowHandle,
    view: Entity<ProgressDialog>,
    generation: u64,
    cx: &mut App,
) {
    cx.defer(move |cx| {
        let active = view.read_with(cx, |dialog, _| {
            dialog.owns(generation) && !dialog.is_finished()
        });
        if !active {
            return;
        }
        let _ = window.update(cx, |_, window, _| {
            crate::ui::window::configure_dialog_window(window);
            crate::ui::window::show_window(window);
            crate::ui::window::configure_dialog_window(window);
            window.activate_window();
        });
    });
}
/// Whether a cached dialog window can still be shown.
///
/// macOS hides dialogs with `orderOut:` instead of closing them, so the stored
/// handle stays valid and can be re-shown. Windows and Linux really destroy the
/// window when a dialog is dismissed, which leaves the cached handle — and the
/// view inside it — dangling; those have to be replaced by a fresh window
/// rather than "shown" again (which used to make the dialog vanish for good).
fn dialog_window_alive(handle: gpui_kit::AnyWindowHandle, cx: &mut App) -> bool {
    handle.update(cx, |_, _, _| {}).is_ok()
}
pub fn open_welcome_window(cx: &mut App) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.welcome) {
        defer_show(dialog.window, cx);
        return;
    }
    // Taller than qView's 261 because the restyled page adds the identity row
    // and a primary action, and because the hint rows wrap to two lines in a
    // few translations.
    let options = dialog_options("Welcome", 432., 360., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.welcome,
        options,
        "Welcome",
        false,
        false,
        |_, cx| cx.new(WelcomeDialog::new),
    );
}
pub fn open_about_window(cx: &mut App) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.about) {
        defer_show(dialog.window, cx);
        return;
    }
    let options = dialog_options("About", 420., 352., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.about,
        options,
        "About",
        false,
        false,
        |_, cx| cx.new(AboutDialog::new),
    );
}
pub fn open_crop_window(
    cx: &mut App,
    main: gpui_kit::WeakEntity<MainWindow>,
    document: crate::image_document::ImageDocument,
    token: u64,
    orientation: crate::image_document::ImageOrientation,
    scale_factor: f32,
) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.crop) {
        // A visible crop window belongs to the main window the user is
        // editing in; opening Crop elsewhere must not discard that session.
        if dialog.visible && !dialog.view.read(cx).is_bound_to(&main) {
            defer_show_maximized(dialog.window, cx);
            let message_window = cx.global::<AppState>().ui.dialogs.alert.window;
            let message_visible = message_window
                .and_then(|handle| handle.update(cx, |_, window, _| window.is_visible()).ok())
                .unwrap_or(false);
            if !message_visible {
                let message = crate::i18n::t("Crop is already open in another window.").to_string();
                cx.defer(move |cx| open_alert(cx, message));
            }
            return;
        }
        dialog.view.update(cx, |this, cx| {
            this.reset(main, document, token, orientation, scale_factor, cx)
        });
        defer_show_maximized(dialog.window, cx);
        return;
    }
    let (width, height) = crate::dialogs::crop::crop_window_size(&document);
    let options = maximized_dialog_options("Crop", width, height, cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.crop,
        options,
        "Crop",
        false,
        true,
        move |_, cx| {
            cx.new(move |cx| CropWindow::new(main, document, token, orientation, scale_factor, cx))
        },
    );
}

pub fn open_rename_window(cx: &mut App, path: PathBuf, file_name: String) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.prompt) {
        let already_targeting = dialog.visible && dialog.view.read(cx).is_rename_for(&path);
        if !already_targeting {
            let file_name = file_name.clone();
            let path = path.clone();
            dialog
                .view
                .update(cx, |this, cx| this.reset_rename(path, file_name, cx));
        }
        defer_show(dialog.window, cx);
        return;
    }
    let options = dialog_options("Rename...", 380., 140., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.prompt,
        options,
        "Rename",
        false,
        false,
        |_, cx| cx.new(move |cx| PromptDialog::rename(path, file_name, cx)),
    );
}
pub fn open_open_url_window(cx: &mut App) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.prompt) {
        let already_open_url = dialog.visible && dialog.view.read(cx).is_open_url();
        if !already_open_url {
            dialog.view.update(cx, |this, cx| this.reset_open_url(cx));
        }
        defer_show(dialog.window, cx);
        return;
    }
    let options = dialog_options("Open URL...", 430., 140., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.prompt,
        options,
        "Open URL",
        false,
        false,
        |_, cx| cx.new(PromptDialog::open_url),
    );
}
pub fn open_open_with_window(cx: &mut App, path: PathBuf) {
    let apps = crate::platform::current().list_open_with_apps(&path, None);
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.open_with) {
        let already_targeting = dialog.visible && dialog.view.read(cx).is_for_path(&path);
        if !already_targeting {
            let apps = apps.clone();
            let path = path.clone();
            dialog
                .view
                .update(cx, |this, cx| this.reset(apps, path, cx));
        }
        defer_show(dialog.window, cx);
        return;
    }
    let options = dialog_options("Open With", 460., 380., cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.open_with,
        options,
        "Open With",
        false,
        false,
        move |_, cx| cx.new(move |cx| OpenWithDialog::new(apps.clone(), path.clone(), cx)),
    );
}
pub fn open_delete_confirmation(cx: &mut App, path: PathBuf, file_name: String, permanent: bool) {
    let platform = crate::platform::current();
    let show_checkbox = !permanent && app_state::state(cx).settings().ask_delete;
    let message = if permanent {
        crate::i18n::tf(
            "Are you sure you want to delete {} permanently? This can't be undone.",
            &[&file_name],
        )
    } else {
        crate::i18n::tf(
            "Are you sure you want to move {} to the {}?",
            &[&file_name, &crate::i18n::t(platform.trash_name())],
        )
    };
    let checkbox = show_checkbox.then(|| "Do not ask again".to_string());
    let confirm = if permanent {
        "Delete"
    } else {
        platform.move_to_trash_label()
    };

    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.message) {
        let already_targeting =
            dialog.visible && dialog.view.read(cx).is_delete_for(&path, permanent);
        if already_targeting {
            defer_show(dialog.window, cx);
            return;
        }
        let message = message.clone();
        let checkbox = checkbox.clone();
        let path = path.clone();
        // The dialog is reused across files, so its height has to follow the
        // new file name instead of keeping the size of whatever was shown last.
        let extra = if checkbox.is_some() { 24. } else { 0. };
        let window_height = message_window_height(&message, 430.) + extra;
        let _ = dialog.window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Delete"));
            window.resize(size(px(430.), px(window_height)));
        });
        dialog.view.update(cx, |this, cx| {
            this.reset(message, checkbox, confirm, cx);
            this.set_delete_action(path, permanent);
        });
        defer_show(dialog.window, cx);
        return;
    }

    let extra = if checkbox.is_some() { 24. } else { 0. };
    let options = dialog_options(
        "Delete",
        430.,
        message_dialog_height(&message, 430.) + extra,
        cx,
    );
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.message,
        options,
        "Delete",
        false,
        false,
        move |_, cx| {
            cx.new(move |cx| {
                let mut dialog = MessageDialog::new(message, checkbox, confirm, cx);
                dialog.set_delete_action(path, permanent);
                dialog
            })
        },
    );
}
/// Ask whether an existing file may be overwritten, then run `action` on Yes.
pub fn open_replace_confirmation(
    cx: &mut App,
    path: PathBuf,
    action: impl FnOnce(&mut App) + 'static,
) {
    let file_name = file_name_of(&path);
    let message = crate::i18n::tf(
        "{} already exists. Do you want to replace it?",
        &[&file_name],
    );
    open_confirm(cx, "Replace File", message, "Replace", action);
}

/// Stronger confirmation used when cropping would rewrite the source file.
/// `original_size`/`new_size` drive the re-encode size hint,
/// `jpeg_quality` is shown for JPEG targets, `changed_on_disk` warns when the
/// file was modified or removed after it was opened, and `is_symlink` notes
/// that the link's target is what gets rewritten.
#[allow(clippy::too_many_arguments)]
pub fn open_overwrite_confirmation(
    cx: &mut App,
    path: PathBuf,
    original_size: Option<u64>,
    new_size: u64,
    jpeg_quality: Option<u8>,
    changed_on_disk: bool,
    is_symlink: bool,
    action: impl FnOnce(&mut App) + 'static,
) {
    let file_name = file_name_of(&path);
    let mut message = crate::i18n::tf(
        "Overwrite {}? The image will be re-encoded (EXIF metadata is not kept) and this can't be undone.",
        &[&file_name],
    );
    if changed_on_disk {
        message.push(' ');
        message.push_str(&crate::i18n::t(
            "The file has changed on disk or no longer exists.",
        ));
    }
    if is_symlink {
        message.push(' ');
        message.push_str(&crate::i18n::t(
            "The symlink's target file will be rewritten.",
        ));
    }
    if let Some(original_size) = original_size {
        message.push(' ');
        message.push_str(&crate::i18n::tf(
            "Size: {} → {}.",
            &[
                &crate::ui::format::format_bytes(original_size),
                &crate::ui::format::format_bytes(new_size),
            ],
        ));
        if new_size > original_size.saturating_mul(2) {
            message.push(' ');
            message.push_str(&crate::i18n::t(
                "The new file is much larger than the original.",
            ));
        }
    }
    if let Some(quality) = jpeg_quality {
        message.push(' ');
        message.push_str(&crate::i18n::tf(
            "JPEG quality: {}.",
            &[&quality.to_string()],
        ));
    }
    open_confirm(cx, "Overwrite File", message, "Overwrite", action);
}

fn file_name_of(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn open_confirm(
    cx: &mut App,
    title: &'static str,
    message: String,
    confirm: &'static str,
    action: impl FnOnce(&mut App) + 'static,
) {
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.message) {
        if dialog.visible {
            dialog.block(cx);
            defer_show(dialog.window, cx);
            return;
        }
        let window_height = message_window_height(&message, 430.);
        let _ = dialog.window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t(title));
            window.resize(size(px(430.), px(window_height)));
        });
        dialog.view.update(cx, |this, cx| {
            this.reset(message, None, confirm, cx);
            this.set_confirm_action(action);
            this.set_title_key(title);
        });
        dialog.block(cx);
        defer_show(dialog.window, cx);
        return;
    }

    let options = dialog_options(title, 430., message_dialog_height(&message, 430.), cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.message,
        options,
        title,
        true,
        false,
        move |_, cx| {
            cx.new(move |cx| {
                let mut dialog = MessageDialog::new(message, None, confirm, cx);
                dialog.set_confirm_action(action);
                dialog.set_title_key(title);
                dialog
            })
        },
    );
}

/// Show a simple OK-only error dialog, reusing the alert window slot.
///
/// Alerts own a slot separate from confirmations: an error must never replace a
/// shown "Delete?"/"Overwrite?" prompt, because resetting that dialog drops the
/// action the user is about to confirm.
pub fn open_alert(cx: &mut App, message: impl ToString) {
    let message = message.to_string();
    if let Some(dialog) = reuse_dialog(cx, |state| &mut state.ui.dialogs.alert) {
        let window_height = message_window_height(&message, 460.);
        let _ = dialog.window.update(cx, |_, window, _| {
            window.set_window_title(&crate::i18n::t("Error"));
            window.resize(size(px(460.), px(window_height)));
        });
        dialog
            .view
            .update(cx, |this, cx| this.reset_alert(message.clone(), cx));
        defer_show(dialog.window, cx);
        return;
    }

    let options = dialog_options("Error", 460., message_dialog_height(&message, 460.), cx);
    open_dialog(
        cx,
        |state| &mut state.ui.dialogs.alert,
        options,
        "Error",
        false,
        false,
        |_, cx| cx.new(move |cx| MessageDialog::new_alert(message, cx)),
    );
}

/// Estimated content height for a wrapped message at `width`, before the
/// in-window title bar is added.
fn message_dialog_height(message: &str, width: f32) -> f32 {
    const LINE_HEIGHT: f32 = 19.0;
    const CHROME: f32 = 88.0; // padding, gap and footer buttons
    let usable = (width - 40.0).max(160.0);
    let mut line_width = 0.0;
    let mut lines = 1.0;
    for ch in message.chars() {
        if ch == '\n' {
            lines += 1.0;
            line_width = 0.0;
            continue;
        }
        let advance = if ch.is_ascii() { 7.0 } else { 14.0 };
        if line_width + advance > usable {
            lines += 1.0;
            line_width = 0.0;
        }
        line_width += advance;
    }
    (lines * LINE_HEIGHT + CHROME).clamp(162.0, 420.0)
}

fn message_window_height(message: &str, width: f32) -> f32 {
    let height = message_dialog_height(message, width);
    if crate::ui::title_bar::enabled() {
        height + crate::ui::title_bar::HEIGHT
    } else {
        height
    }
}

#[cfg(test)]
mod tests {
    use super::message_dialog_height;

    #[test]
    fn message_height_grows_with_long_messages() {
        assert_eq!(message_dialog_height("Short.", 430.0), 162.0);
        let long = "x".repeat(600);
        assert!(message_dialog_height(&long, 430.0) > 200.0);
        let cjk = "文件".repeat(100);
        assert!(message_dialog_height(&cjk, 430.0) > 162.0);
        assert!(message_dialog_height(&"x".repeat(5000), 430.0) <= 420.0);
    }
}
