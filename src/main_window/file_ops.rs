//! Deleting, restoring, renaming and temporary-file cleanup.

use super::*;

impl MainWindow {
    fn report_file_error(cx: &mut Context<Self>, error: crate::errors::FileOpError) {
        crate::log_warn!("file operation failed ({:?}): {error}", error.kind());
        crate::windows::open_alert(cx, error);
    }

    pub(super) fn delete_file(&mut self, permanent: bool, cx: &mut Context<Self>) {
        let Some(path) = self.session.image_path.clone() else {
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
        crate::windows::open_delete_confirmation(cx, path, self.file_name(), permanent);
    }

    pub fn perform_delete(&mut self, path: PathBuf, permanent: bool, cx: &mut Context<Self>) {
        if self.session.image_path.as_ref() != Some(&path) {
            return;
        }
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
            });
        }
        self.service.remove_cached(&path);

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
        self.service.remove_cached(&path.to_path_buf());
        self.open_path(path.to_path_buf(), true, cx);
    }

    pub fn open_path_from_dialog(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        self.open_path(path, true, cx);
    }

    pub fn perform_rename(&mut self, old_path: PathBuf, new_path: PathBuf, cx: &mut Context<Self>) {
        if self.session.image_path.as_ref() != Some(&old_path) {
            return;
        }
        self.stop_slideshow(cx);
        self.service.remove_cached(&old_path);
        self.open_path(new_path, true, cx);
    }

    pub(super) fn undo_delete(&mut self, cx: &mut Context<Self>) {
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
        self.open_path(entry.original_path.clone(), true, cx);
        self.refresh_undo_state(cx);
    }

    pub(super) fn clear_current_image(&mut self, cx: &mut Context<Self>) {
        self.resample.resampled = None;
        self.resample.generation = self.resample.generation.wrapping_add(1);
        self.session.pending_path = None;
        self.session.image_path = None;
        self.session.document = None;
        self.stop_animation();
        if self.playback.active {
            self.stop_slideshow(cx);
        }
        self.session.image_error = None;
        self.session.title_text = crate::theme::APP_NAME.into();
        self.session.image_width = 0;
        self.session.image_height = 0;
        self.session.image_size_bytes = 0;
        self.viewport.view = ViewState::default();
        self.viewport.drag = None;
        self.session.loading = false;
        self.chrome.pending_window_resize = false;
        self.publish_menu_state(cx);
        self.refresh_file_info(cx);
        cx.notify();
    }

    pub(super) fn refresh_undo_state(&mut self, cx: &mut Context<Self>) {
        self.publish_menu_state(cx);
        cx.notify();
    }

    pub(super) fn cleanup_temporary_files(&mut self, keep: &std::path::Path) {
        let stale: Vec<PathBuf> = self
            .session
            .temporary_files
            .iter()
            .filter(|path| path.as_path() != keep)
            .cloned()
            .collect();
        for path in stale {
            self.session.temporary_files.remove(&path);
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn open_temporary_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.stop_slideshow(cx);
        self.open_path(path, true, cx);
    }
}
