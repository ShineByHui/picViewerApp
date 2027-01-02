//! File and filesystem actions: deleting, restoring, renaming, reloading,
//! revealing in the file manager, Open With and the File Info snapshot.

use super::{DeletedFile, FileInfo, MainWindow};
use crate::action_scope::ActionClass;
use crate::app_state;
use crate::errors::FileOpErrorKind;
use crate::image_document::ImageMeta;
use gpui_kit::{Context, Priority};
use std::path::PathBuf;

impl MainWindow {
    fn report_file_error(cx: &mut Context<Self>, error: crate::errors::FileOpError) {
        crate::log_warn!("file operation failed ({:?}): {error}", error.kind());
        crate::windows::open_alert(cx, crate::ui::error_text::file_op_message(&error));
    }

    pub(super) fn delete_file(&mut self, permanent: bool, cx: &mut Context<Self>) {
        // Path-level target: the viewer's current file, or the gallery's
        // highlighted tile while the grid is open; culling blocks the command.
        let Some(path) = self.path_action_target() else {
            return;
        };
        if let Err(error) = crate::platform::current().check_deletable(&path) {
            let error = error.or_kind(FileOpErrorKind::DeleteBlocked);
            Self::report_file_error(cx, error);
            return;
        }
        if !permanent && !app_state::state(cx).settings().ask_delete {
            self.perform_delete(path, false, cx);
            return;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        crate::windows::open_delete_confirmation(cx, path, file_name, permanent);
    }

    pub fn perform_delete(&mut self, path: PathBuf, permanent: bool, cx: &mut Context<Self>) {
        // A confirmed delete is only valid for the path that path-level
        // commands target right now (viewer current or the gallery selection);
        // anything else is a stale request from before the target changed.
        if self.path_action_target().as_deref() != Some(path.as_path()) {
            return;
        }
        let is_current = self.session.file_path() == Some(path.as_path());
        let platform = crate::platform::current();
        if let Err(error) = platform.check_deletable(&path) {
            let error = error.or_kind(FileOpErrorKind::DeleteBlocked);
            Self::report_file_error(cx, error);
            return;
        }

        let trash_path = if permanent {
            if let Err(error) = platform.delete_permanently(&path) {
                let error = error.or_kind(FileOpErrorKind::Io);
                Self::report_file_error(cx, error);
                self.refresh_after_failed_delete(&path, cx);
                return;
            }
            None
        } else {
            match platform.move_to_trash(&path) {
                Ok(trash_path) => Some(trash_path),
                Err(error) => {
                    let error = error.or_kind(FileOpErrorKind::Trash);
                    Self::report_file_error(cx, error);
                    self.refresh_after_failed_delete(&path, cx);
                    return;
                }
            }
        };

        if let Some(trash_path) = trash_path {
            self.session.deleted_files.push(DeletedFile {
                trash_path,
                original_path: path.clone(),
                was_current: is_current,
            });
        }
        self.service.remove_cached(&path);

        if !is_current {
            // Deleting another tile leaves the viewer's current image alone:
            // drop the entry from the listing in place (the folder cursor
            // keeps pointing at the same file) and let the grid refresh.
            if let Some(folder) = self.session.folder.as_mut() {
                folder.remove_path(&path);
            }
            self.session.folder_scan.revision = self.session.folder_scan.revision.wrapping_add(1);
            self.publish_menu_state(cx);
            cx.notify();
            return;
        }

        let settings = app_state::state(cx).settings().clone();
        let next_path = self.session.folder.as_mut().and_then(|folder| {
            if folder.current() == Some(&path) {
                folder.remove_current(settings.after_delete, settings.loop_folders_enabled)
            } else {
                None
            }
        });
        self.clear_current_image(cx);
        if let Some(next_path) = next_path {
            self.open_path(next_path, false, cx);
        }
    }

    /// qView reopens the image when deletion fails so the viewer never sits on
    /// a half-cleared document.
    pub(super) fn refresh_after_failed_delete(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        self.service.remove_cached(path);
        self.open_path(path.to_path_buf(), true, cx);
    }

    pub fn open_path_from_dialog(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        self.open_path(path, true, cx);
    }

    pub fn perform_rename(&mut self, old_path: PathBuf, new_path: PathBuf, cx: &mut Context<Self>) {
        let affects_viewer = self.session.file_path() == Some(old_path.as_path());
        // Renaming the gallery's highlighted tile (not the viewer's current
        // file) replaces that entry in the listing in place.
        let affects_gallery = !affects_viewer
            && self.gallery.active
            && self.gallery_selected_path().as_deref() == Some(old_path.as_path());
        if !affects_viewer && !affects_gallery {
            return;
        }
        self.stop_slideshow(cx);
        self.service.remove_cached(&old_path);
        if affects_viewer {
            self.open_path(new_path, true, cx);
            return;
        }
        if let Some(folder) = self.session.folder.as_mut() {
            folder.rename_path(&old_path, &new_path);
        }
        self.session.folder_scan.revision = self.session.folder_scan.revision.wrapping_add(1);
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(super) fn undo_delete(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::TrashHistory) {
            return;
        }
        let Some(entry) = self.session.deleted_files.pop() else {
            self.refresh_undo_state(cx);
            return;
        };
        if let Err(error) =
            crate::platform::current().restore_from_trash(&entry.trash_path, &entry.original_path)
        {
            let error = error.or_kind(FileOpErrorKind::Restore);
            self.session.deleted_files.push(entry);
            Self::report_file_error(cx, error);
            self.refresh_undo_state(cx);
            return;
        }
        if entry.was_current {
            // Undoing a delete of the viewer's current file returns the
            // viewer to the restored image, as before.
            self.open_path(entry.original_path.clone(), true, cx);
        } else {
            // The delete left the viewer on its current image (gallery tile
            // action): restore the entry into the folder listing in place and
            // do not navigate the viewer away from what it is showing.
            let in_current_folder = entry.original_path.parent().is_some_and(|parent| {
                self.session
                    .folder
                    .as_ref()
                    .is_some_and(|folder| folder.dir.as_path() == parent)
            });
            if in_current_folder {
                if self.gallery.active {
                    // Highlight and scroll the restored tile into view once
                    // the rescan installs it; the viewer stays put.
                    self.gallery.pending_reveal = Some(entry.original_path.clone());
                }
                self.request_folder_scan(&entry.original_path, true, cx);
            } else {
                // The restored file belongs to another folder, so the viewer
                // stays on today's image; tell the user where it came back.
                let name = entry
                    .original_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let folder = entry
                    .original_path
                    .parent()
                    .map(|parent| {
                        parent
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| parent.display().to_string())
                    })
                    .unwrap_or_default();
                let message = crate::i18n::tf("Restored {} to {}", &[&name, &folder]);
                self.show_toast(message, cx);
            }
        }
        self.refresh_undo_state(cx);
    }

    pub(super) fn clear_current_image(&mut self, cx: &mut Context<Self>) {
        self.session.pending_path = None;
        self.session.origin = None;
        // Keep watching the folder after the last image is removed, so a file
        // restored from the system trash brings it back.
        self.auto_reload.clear_file();
        self.auto_reload.set_dir(
            self.session
                .folder
                .as_ref()
                .map(|folder| folder.dir.clone()),
        );
        self.teardown_displayed_document(cx);
        if self.playback.active {
            self.stop_slideshow(cx);
        }
        self.session.image_error = None;
        self.session.title_text = crate::theme::APP_DISPLAY_NAME.into();
        self.session.image_width = 0;
        self.session.image_height = 0;
        self.session.image_size_bytes = 0;
        self.viewport.reset_view();
        self.session.finish_load();
        self.session.reset_proxy();
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }

    pub(super) fn refresh_undo_state(&mut self, cx: &mut Context<Self>) {
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Re-read the current file from disk and rebuild the folder listing.
    pub(super) fn reload_file(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        let Some(path) = self.session.file_path_owned() else {
            return;
        };
        self.service.remove_cached(&path);
        // Reload is the user's "refresh from disk" action: ignore the
        // directory-mtime reuse fast path.
        self.session.folder_scan.force = true;
        self.open_path(path, true, cx);
    }

    /// Re-read the current file after it changed on disk. Unlike the manual
    /// Reload action the folder listing keeps its mtime fast path: an in-place
    /// overwrite did not change the directory, so there is no reason to walk
    /// it again.
    pub(super) fn auto_reload_file(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        self.service.remove_cached(path);
        self.open_path(path.to_path_buf(), true, cx);
    }

    /// Reveal the current file in the system file manager.
    ///
    /// The platform call opens (or selects in) an Explorer window and can take
    /// a while, so it runs on a dedicated thread; see
    /// [`crate::windows::reveal_in_file_manager`].
    pub(super) fn reveal_in_finder(&mut self) {
        let Some(path) = self.path_action_target() else {
            return;
        };
        crate::windows::reveal_in_file_manager(path);
    }

    pub(super) fn rename_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path_action_target() else {
            return;
        };
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        crate::windows::open_rename_window(cx, path, name);
    }

    pub(super) fn open_with(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path_action_target() else {
            return;
        };
        crate::windows::open_open_with_window(cx, path);
    }

    pub(super) fn open_with_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.path_action_target() else {
            return;
        };
        let apps = crate::platform::current().list_open_with_apps(&path, None);
        let Some(app) = apps.get(index) else {
            self.open_with(cx);
            return;
        };
        if let Err(error) = crate::platform::current().open_with(&path, &app.path) {
            let error = error.or_kind(FileOpErrorKind::OpenWith);
            crate::log_warn!("could not open with app ({:?}): {error}", error.kind());
            crate::windows::open_alert(cx, crate::ui::error_text::file_op_message(&error));
        }
    }

    /// Toggle the File Info panel and refresh its metadata.
    pub(super) fn show_file_info(&mut self, cx: &mut Context<Self>) {
        if !self.action_allowed(ActionClass::Document) {
            return;
        }
        if self.inspector.open {
            self.inspector.open = false;
        } else if self.session.file_path().is_some() || self.session.document.is_some() {
            // Paint the panel immediately from the decoded document; the
            // filesystem snapshot arrives from `refresh_file_info`, so opening
            // the panel never blocks on a slow volume.
            self.inspector.set_info(self.file_info_without_stat());
            self.inspector.open = true;
            self.refresh_file_info(cx);
        }
        cx.notify();
    }

    /// Metadata known without touching the filesystem.
    fn file_info_without_stat(&self) -> FileInfo {
        match self.session.document.as_ref() {
            Some(document) => FileInfo::from_document(document),
            None => self
                .session
                .file_path()
                .map(FileInfo::from_path_name)
                .unwrap_or_default(),
        }
    }

    pub(super) fn current_file_info(&self) -> FileInfo {
        let mut info = match self.session.file_path() {
            Some(path) => FileInfo::from_path(path),
            None => self
                .session
                .document
                .as_ref()
                .map(FileInfo::from_document)
                .unwrap_or_else(|| FileInfo {
                    name: self.session.display_name().unwrap_or("").to_string(),
                    ..Default::default()
                }),
        };
        if self.session.file_path().is_some()
            && let Some(document) = &self.session.document
        {
            info.apply_document(document);
        }
        if self.session.document.is_none()
            && let Some(path) = self.session.file_path()
            && let Ok(meta) = ImageMeta::read(path)
        {
            // Decode failed, but the header still tells us the dimensions. This
            // only runs while the inspector is open, never while browsing.
            info.apply_meta(&meta);
        }
        info
    }

    /// Refresh the File Info panel from the filesystem, off the UI thread.
    pub(super) fn refresh_file_info(&mut self, cx: &mut Context<Self>) {
        if !self.inspector.open {
            return;
        }
        // The chart follows the decoded pixels, so a switch, rotation or reload
        // refreshes it together with the metadata rows; sampling runs on the
        // background executor and repaints the panel when it lands.
        self.refresh_histogram(cx);
        let Some(path) = self.session.file_path_owned() else {
            // Memory-backed images have no filesystem snapshot to read.
            self.inspector.set_info(self.current_file_info());
            cx.notify();
            return;
        };
        self.inspector.generation = self.inspector.generation.wrapping_add(1);
        let generation = self.inspector.generation;
        // Decoded pixels already carry the dimensions and photo metadata; a
        // header read is only needed when the load failed.
        let need_header = self.session.document.is_none();
        let background_path = path.clone();
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let metadata = std::fs::metadata(&background_path).ok();
                let header = need_header
                    .then(|| ImageMeta::read(&background_path).ok())
                    .flatten();
                (metadata, header)
            });
        cx.spawn(async move |this, cx| {
            let (metadata, header) = task.await;
            this.update(cx, |this, cx| {
                if !this.inspector.open
                    || this.inspector.generation != generation
                    || this.session.file_path() != Some(path.as_path())
                {
                    return;
                }
                let mut info = match this.session.document.as_ref() {
                    Some(document) => FileInfo::from_document(document),
                    None => FileInfo::from_path_name(&path),
                };
                if let Some(metadata) = &metadata {
                    info.apply_stat(metadata);
                }
                if let Some(header) = header {
                    info.apply_meta(&header);
                }
                this.inspector.set_info(info);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
