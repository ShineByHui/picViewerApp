//! Background folder scanning and the navigation state derived from it.

use super::{FolderScanKey, MainWindow};
use crate::app_state;
use crate::folder::{Folder, FolderReadError};
use crate::settings::Settings;
use futures::channel::mpsc::unbounded;
use gpui_kit::{Context, Priority};
use std::path::Path;
use std::time::Instant;

/// Result of a folder-scan task. Reusing the installed folder skips the walk
/// when the directory mtime has not changed since the previous scan.
enum ScanWork {
    Reuse,
    Scanned(Option<Folder>),
}

/// Messages the background scan sends to the window. Progress and the optional
/// preview list arrive before `Done`; every message is ignored once the scan
/// generation is superseded.
enum ScanEvent {
    Progress(usize, usize),
    /// Name-sorted preview folder while a slow network scan continues.
    Preview(Option<Folder>),
    Done(ScanWork),
}

/// Whether a network scan is slow enough that showing a name-sorted preview
/// list while it runs is worth the extra directory walk.
///
/// Only network volumes use the preview: local scans finish quickly enough
/// that splitting them would only add a second directory walk. On a share,
/// metadata sorts pay one `stat` round trip per entry, Date Taken reads
/// headers, and Type with MIME content detection probes headers — all slow
/// enough for the preview to matter.
fn needs_preview(sort_mode: i32, detect_content: bool, network: bool) -> bool {
    if !network {
        return false;
    }
    match sort_mode {
        1..=3 | 6 => true,
        4 => detect_content,
        _ => false,
    }
}

impl MainWindow {
    /// Start (or coalesce) a background scan for the folder containing `path`.
    ///
    /// Scanning can touch every entry in a directory and, with MIME detection
    /// enabled, read file contents — never do that on the UI thread. While a
    /// scan for a *different* directory is running the old folder is dropped so
    /// navigation cannot wander through the previous folder; when the scan
    /// finishes it is re-selected on the image that is on screen now.
    ///
    /// On network volumes a slow scan first installs a name-sorted preview
    /// folder so the list and navigation are usable immediately; the title
    /// keeps showing "Scanning…" until the final order replaces it.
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

        // Remember whether the folder was empty/missing before this scan for
        // the "restore first image" path, since a preview may fill it first.
        let same_directory = self
            .session
            .folder
            .as_ref()
            .map(|folder| folder.dir.as_path())
            == Some(key.dir.as_path());
        let started_empty = !same_directory
            || self
                .session
                .folder
                .as_ref()
                .is_none_or(|folder| folder.is_empty());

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
        if !same_directory {
            self.session.folder = None;
        }

        self.session.folder_scan.key = Some(key);
        let cancel = self.session.folder_scan.begin();
        let generation = self.session.folder_scan.generation;
        self.session.folder_scan.started_empty = started_empty;
        self.publish_menu_state(cx);
        let scan_path = path.to_path_buf();
        let scan_dir = self
            .session
            .folder_scan
            .key
            .as_ref()
            .map(|key| key.dir.clone());

        // Directory walks can be long on network folders; keep them below the
        // foreground decode/resample work that the user is waiting on.
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let (event_tx, mut event_rx) = unbounded::<ScanEvent>();
            let scan = cx
                .background_executor()
                .spawn_with_priority(Priority::Low, async move {
                    let started = Instant::now();
                    let run_scan = |settings: &Settings, report_progress: bool| -> Option<Folder> {
                        let mut report = |done: usize, total: usize| {
                            if report_progress {
                                let _ = event_tx.unbounded_send(ScanEvent::Progress(done, total));
                            }
                        };
                        Folder::scan_with_progress(
                            &scan_path,
                            settings,
                            cancel.as_ref(),
                            &mut report,
                        )
                    };
                    let scan_full = || -> ScanWork {
                        let directory = Folder::directory_for(&scan_path);
                        let network = crate::platform::current().is_network_path(&directory);
                        if needs_preview(
                            settings.sort_mode,
                            settings.allow_mime_content_detection,
                            network,
                        ) {
                            // Fast pass first: same filters, name order, no
                            // per-file key reads on the share. It reports no
                            // progress: the final pass owns the displayed
                            // counter so it starts at 0/N and climbs once.
                            let quick_settings = Settings {
                                sort_mode: 0,
                                sort_descending: false,
                                ..settings.clone()
                            };
                            let preview = run_scan(&quick_settings, false);
                            let _ = event_tx.unbounded_send(ScanEvent::Preview(preview));
                        }
                        ScanWork::Scanned(run_scan(&settings, true))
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
                                scan_full()
                            }
                        }
                        None => scan_full(),
                    };
                    crate::log_debug!(
                        "folder scan {} took {:?} (reuse={})",
                        scan_path.display(),
                        started.elapsed(),
                        matches!(work, ScanWork::Reuse)
                    );
                    let _ = event_tx.unbounded_send(ScanEvent::Done(work));
                });
            while let Some(event) = event_rx.next().await {
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.session.folder_scan.generation != generation
                            || !this.session.folder_scan.is_scanning()
                        {
                            return false;
                        }
                        match event {
                            ScanEvent::Progress(done, total) => {
                                this.session.folder_scan.set_progress(done, total);
                                cx.notify();
                                true
                            }
                            ScanEvent::Preview(folder) => {
                                if let Some(folder) = folder {
                                    this.install_preview_folder(folder, cx);
                                }
                                true
                            }
                            ScanEvent::Done(work) => {
                                this.finish_folder_scan(work, cx);
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            let _ = scan.await;
        })
        .detach();
    }

    /// Show a quick name-sorted folder while the full scan computes its sort
    /// keys. The current image stays selected; `publish_menu_state` enables
    /// navigation immediately and the title keeps showing "Scanning…".
    fn install_preview_folder(&mut self, mut folder: Folder, cx: &mut Context<Self>) {
        if let Some(current) = self
            .session
            .pending_path
            .as_deref()
            .or_else(|| self.session.file_path())
        {
            folder.select(current);
        }
        self.session.folder = Some(folder);
        self.session.folder_scan.revision = self.session.folder_scan.revision.wrapping_add(1);
        self.publish_menu_state(cx);
        self.schedule_preload(cx);
        cx.notify();
    }

    /// Install the final scan result (or finish a reuse fast path).
    fn finish_folder_scan(&mut self, work: ScanWork, cx: &mut Context<Self>) {
        self.session.folder_scan.finish();
        match work {
            ScanWork::Reuse => {
                let current = self
                    .session
                    .pending_path
                    .clone()
                    .or_else(|| self.session.file_path_owned());
                if let Some(current) = current
                    && let Some(folder) = self.session.folder.as_mut()
                {
                    folder.select(&current);
                }
            }
            ScanWork::Scanned(Some(mut folder)) => {
                let was_empty = self.session.folder_scan.started_empty;
                let viewer_empty =
                    self.session.origin.is_none() && self.session.pending_path.is_none();
                // The user may have navigated while the scan ran.
                if let Some(current) = self
                    .session
                    .pending_path
                    .as_deref()
                    .or_else(|| self.session.file_path())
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
                self.session.folder = Some(folder);
                self.session.folder_scan.revision =
                    self.session.folder_scan.revision.wrapping_add(1);
                self.auto_reload.set_dir(Some(dir.clone()));
                match read_error {
                    Some(error) => self.report_folder_read_error(&dir, &error, cx),
                    None => self.session.folder_scan.read_error_dir = None,
                }
                // The last image was deleted in-app and later restored from the
                // system trash: open it again instead of leaving the guide page
                // up over a non-empty folder.
                if let Some(first) = restored {
                    self.open_path(first, true, cx);
                }
            }
            ScanWork::Scanned(None) => {
                self.session.folder = None;
                self.session.folder_scan.revision =
                    self.session.folder_scan.revision.wrapping_add(1);
            }
        }
        self.publish_menu_state(cx);
        self.schedule_preload(cx);
        cx.notify();
        if let Some(path) = self.session.folder_scan.pending_rescan.take() {
            self.request_folder_scan(&path, true, cx);
        }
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

#[cfg(test)]
mod tests {
    use super::needs_preview;

    #[test]
    fn preview_is_only_used_for_slow_network_sorts() {
        // Network metadata sorts pay per-entry round trips.
        assert!(needs_preview(1, false, true));
        assert!(needs_preview(2, false, true));
        assert!(needs_preview(3, false, true));
        // Network content sorts read headers.
        assert!(needs_preview(6, false, true));
        assert!(needs_preview(4, true, true));
        // Network scans with no per-file key work stay single-pass.
        assert!(!needs_preview(0, false, true));
        assert!(!needs_preview(4, false, true));
        assert!(!needs_preview(5, false, true));
        // The preview strategy is network-only; local scans never split.
        assert!(!needs_preview(0, false, false));
        assert!(!needs_preview(1, false, false));
        assert!(!needs_preview(4, false, false));
        assert!(!needs_preview(4, true, false));
        assert!(!needs_preview(5, false, false));
        assert!(!needs_preview(6, false, false));
    }

    #[test]
    fn scan_progress_never_moves_backwards_within_a_generation() {
        use super::super::session::FolderScanState;

        let mut state = FolderScanState::default();
        let _ = state.begin();
        state.set_progress(0, 100);
        state.set_progress(40, 100);
        // The filtering pass after the metadata read restarts from a smaller
        // count; the displayed value stays at the high-water mark.
        state.set_progress(10, 100);
        assert_eq!(state.progress(), Some((40, 100)));
        state.set_progress(100, 100);
        assert_eq!(state.progress(), Some((100, 100)));
        state.set_progress(0, 100);
        assert_eq!(state.progress(), Some((100, 100)));
        // A different total starts over instead of clamping.
        state.set_progress(5, 80);
        assert_eq!(state.progress(), Some((5, 80)));
    }
}
