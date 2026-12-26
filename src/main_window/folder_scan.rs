//! Background folder scanning and the navigation state derived from it.

use super::{FolderScanKey, MainWindow};
use crate::app_state;
use crate::folder::{Folder, FolderReadError};
use gpui_kit::{Context, Priority};
use std::path::Path;
use std::time::Instant;

/// Result of a folder-scan task. Reusing the installed folder skips the walk
/// when the directory mtime has not changed since the previous scan.
enum ScanWork {
    Reuse,
    Scanned(Option<Folder>),
}

impl MainWindow {
    /// Start (or coalesce) a background scan for the folder containing `path`.
    ///
    /// Scanning can touch every entry in a directory and, with MIME detection
    /// enabled, read file contents — never do that on the UI thread. While a
    /// scan for a *different* directory is running the old folder is dropped so
    /// navigation cannot wander through the previous folder; when the scan
    /// finishes it is re-selected on the image that is on screen now.
    pub(super) fn request_folder_scan(
        &mut self,
        path: &Path,
        rescan: bool,
        cx: &mut Context<Self>,
    ) {
        let settings = app_state::state(cx).settings().clone();
        let key = FolderScanKey::new(path, &settings);
        let same_key = self.session.folder_scan.key.as_ref() == Some(&key);

        if same_key && self.session.folder_scan.is_scanning() {
            if rescan {
                // The watcher has already advanced its stamp; replay the
                // rescan after this walk finishes instead of dropping it.
                self.session.folder_scan.pending_rescan = Some(path.to_path_buf());
            }
            return;
        }
        if same_key && !rescan && self.session.folder.is_some() {
            return;
        }

        // A new scan supersedes the previous one; let it stop early.
        self.session.folder_scan.pending_rescan = None;
        self.session.folder_scan.cancel();

        // Opening another file in the same directory should not re-walk a large
        // folder when nothing changed. Revalidation only needs one stat; a
        // folder that failed to read is never reused, so granting permission
        // and reopening retries the scan.
        let force = self.session.folder_scan.take_force();
        let reuse = if rescan && same_key && !force {
            self.session.folder.as_ref().and_then(|folder| {
                if folder.read_error().is_some()
                    || folder.dir.as_path() != key.dir.as_path()
                    || !folder.contains(path)
                {
                    return None;
                }
                folder.dir_modified()
            })
        } else {
            None
        };

        // Keep the old folder only while rescanning the same directory; it is
        // still valid for navigation until the new entries arrive.
        if self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.dir.as_path())
            != Some(key.dir.as_path())
        {
            self.session.folder = None;
        }

        self.session.folder_scan.key = Some(key);
        let cancel = self.session.folder_scan.begin();
        let generation = self.session.folder_scan.generation;
        self.publish_menu_state(cx);
        let (progress_tx, mut progress_rx) = futures::channel::mpsc::unbounded::<(usize, usize)>();
        let scan_path = path.to_path_buf();
        let scan_dir = self
            .session
            .folder_scan
            .key
            .as_ref()
            .map(|key| key.dir.clone());
        // Directory walks can be long on network folders; keep them below the
        // foreground decode/resample work that the user is waiting on.
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let started = Instant::now();
                let mut report = |done: usize, total: usize| {
                    let _ = progress_tx.unbounded_send((done, total));
                };
                let work = match reuse {
                    Some(previous) => {
                        let unchanged = scan_dir
                            .and_then(|dir| std::fs::metadata(dir).ok())
                            .and_then(|meta| meta.modified().ok())
                            == Some(previous);
                        if unchanged {
                            ScanWork::Reuse
                        } else {
                            ScanWork::Scanned(Folder::scan_with_progress(
                                &scan_path,
                                &settings,
                                cancel.as_ref(),
                                &mut report,
                            ))
                        }
                    }
                    None => ScanWork::Scanned(Folder::scan_with_progress(
                        &scan_path,
                        &settings,
                        cancel.as_ref(),
                        &mut report,
                    )),
                };
                crate::log_debug!(
                    "folder scan {} took {:?} (reuse={})",
                    scan_path.display(),
                    started.elapsed(),
                    matches!(work, ScanWork::Reuse)
                );
                work
            });

        // The scan reports coarse progress from its thread; mirror it into the
        // title while this generation is still current.
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((done, total)) = progress_rx.next().await {
                let current = this
                    .update(cx, |this, cx| {
                        if this.session.folder_scan.generation != generation
                            || !this.session.folder_scan.is_scanning()
                        {
                            return false;
                        }
                        this.session.folder_scan.set_progress(done, total);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let work = task.await;
            this.update(cx, |this, cx| {
                if this.session.folder_scan.generation != generation {
                    return;
                }
                this.session.folder_scan.finish();
                match work {
                    ScanWork::Reuse => {
                        let current = this
                            .session
                            .pending_path
                            .clone()
                            .or_else(|| this.session.file_path_owned());
                        if let Some(current) = current
                            && let Some(folder) = this.session.folder.as_mut()
                        {
                            folder.select(&current);
                        }
                    }
                    ScanWork::Scanned(Some(mut folder)) => {
                        let was_empty = this
                            .session
                            .folder
                            .as_ref()
                            .is_none_or(|old| old.is_empty());
                        let viewer_empty =
                            this.session.origin.is_none() && this.session.pending_path.is_none();
                        // The user may have navigated while the scan ran.
                        if let Some(current) = this
                            .session
                            .pending_path
                            .as_deref()
                            .or(this.session.file_path())
                        {
                            folder.select(current);
                        }
                        crate::log_debug!(
                            "folder scan {}: {} entries (read error: {:?})",
                            folder.dir.display(),
                            folder.len(),
                            folder.read_error()
                        );
                        let restored = (viewer_empty && was_empty)
                            .then(|| folder.entries().first().cloned())
                            .flatten();
                        let read_error = folder.read_error().cloned();
                        let dir = folder.dir.clone();
                        this.session.folder = Some(folder);
                        this.auto_reload.set_dir(Some(dir.clone()));
                        match read_error {
                            Some(error) => this.report_folder_read_error(&dir, &error, cx),
                            None => this.session.folder_scan.read_error_dir = None,
                        }
                        // The last image was deleted in-app and later restored
                        // from the system trash: open it again instead of
                        // leaving the guide page up over a non-empty folder.
                        if let Some(first) = restored {
                            this.open_path(first, true, cx);
                        }
                    }
                    ScanWork::Scanned(None) => this.session.folder = None,
                }
                this.publish_menu_state(cx);
                this.schedule_preload(cx);
                cx.notify();
                if let Some(path) = this.session.folder_scan.pending_rescan.take() {
                    this.request_folder_scan(&path, true, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Stop the folder scan in flight. Superseding scans cancel their
    /// predecessor automatically; Esc lets the user do it while the title
    /// shows "Scanning…".
    pub(super) fn cancel_folder_scan(&mut self, cx: &mut Context<Self>) {
        if !self.session.folder_scan.is_scanning() {
            return;
        }
        crate::log_debug!("folder scan cancelled");
        self.session.folder_scan.pending_rescan = None;
        self.session.folder_scan.cancel();
        self.publish_menu_state(cx);
        cx.notify();
    }

    /// Tell the user why the folder only contains the opened file. Repeated
    /// scans of the same directory (every Finder open) report the error once.
    fn report_folder_read_error(
        &mut self,
        dir: &Path,
        error: &FolderReadError,
        cx: &mut Context<Self>,
    ) {
        crate::log_warn!("could not read folder {}: {}", dir.display(), error.message);
        if self.session.folder_scan.read_error_dir.as_deref() == Some(dir) {
            return;
        }
        self.session.folder_scan.read_error_dir = Some(dir.to_path_buf());
        let mut message = crate::i18n::tf(
            "Could not read the folder {}: {}",
            &[&dir.display().to_string(), &error.message],
        );
        if error.kind == std::io::ErrorKind::PermissionDenied
            && let Some(hint) = crate::platform::current().folder_access_hint()
        {
            message.push_str("\n\n");
            message.push_str(&crate::i18n::t(hint));
        }
        crate::windows::open_alert(cx, message);
    }
}
