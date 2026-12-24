//! Automatic reload when the current image file changes on disk.
//!
//! Rather than relying on OS file-watch notifications (which behave
//! differently across editors that write in place vs. rename a temporary file,
//! and often do not fire on network volumes), a single background poll reads
//! the current file's and its folder's size/mtime twice per second. A change
//! only triggers a reload (or a folder rescan) once the same new stamp has been
//! observed on two consecutive polls, so a half-written file is not decoded
//! while the writer is still busy.

use super::MainWindow;
use crate::image_document::DocumentOrigin;
use gpui_kit::Context;
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Size + mtime identity of a file or folder on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    fn from_meta(size: u64, modified: Option<SystemTime>) -> Self {
        Self {
            len: size,
            modified,
        }
    }

    fn read(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

/// What the polling loop should do after observing the current file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Observation {
    Idle,
    Reload,
}

/// Watch one path and report a stable change.
#[derive(Default)]
struct ChangeWatch {
    path: Option<PathBuf>,
    baseline: Option<FileStamp>,
    pending: Option<FileStamp>,
}

impl ChangeWatch {
    fn anchor(&mut self, path: &Path, stamp: FileStamp) {
        if self.path.as_deref() != Some(path) {
            self.path = Some(path.to_path_buf());
            self.pending = None;
        }
        self.baseline = Some(stamp);
    }

    fn forget(&mut self) {
        self.path = None;
        self.baseline = None;
        self.pending = None;
    }

    fn observe(&mut self, path: &Path, stamp: Option<FileStamp>) -> Observation {
        if self.path.as_deref() != Some(path) {
            self.path = Some(path.to_path_buf());
            self.baseline = stamp;
            self.pending = None;
            return Observation::Idle;
        }
        let Some(stamp) = stamp else {
            // Missing or unreadable (for example in the middle of an atomic
            // replace); wait for it to come back instead of reloading.
            self.pending = None;
            return Observation::Idle;
        };
        let Some(baseline) = self.baseline else {
            self.baseline = Some(stamp);
            return Observation::Idle;
        };
        if stamp == baseline {
            self.pending = None;
            return Observation::Idle;
        }
        if self.pending == Some(stamp) {
            self.baseline = Some(stamp);
            self.pending = None;
            Observation::Reload
        } else {
            // A writer is probably still busy; wait until the stamp stops
            // moving before reloading.
            self.pending = Some(stamp);
            Observation::Idle
        }
    }
}

/// Per-window bookkeeping for automatic reload and folder refresh.
#[derive(Default)]
pub(super) struct AutoReloadState {
    file: ChangeWatch,
    dir: ChangeWatch,
}

impl AutoReloadState {
    /// Record the file version that was just loaded, so the poll loop only
    /// reacts to future external changes.
    pub(super) fn anchor_document(
        &mut self,
        origin: &DocumentOrigin,
        size: u64,
        modified: Option<SystemTime>,
    ) {
        match origin {
            DocumentOrigin::File(path) => {
                self.file.anchor(path, FileStamp::from_meta(size, modified));
            }
            DocumentOrigin::Memory { .. } => self.forget_file(),
        }
    }

    pub(super) fn forget_file(&mut self) {
        self.file.forget();
    }

    pub(super) fn observe_file(&mut self, path: &Path, stamp: Option<FileStamp>) -> Observation {
        self.file.observe(path, stamp)
    }

    pub(super) fn observe_dir(&mut self, path: &Path, stamp: Option<FileStamp>) -> Observation {
        self.dir.observe(path, stamp)
    }
}

/// Where to look this tick; `None` means the window was busy or hidden.
struct Targets {
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
}

impl MainWindow {
    /// Rescan the folder currently being browsed (even when no image is open,
    /// e.g. after deleting the last image) and pick up externally added files.
    fn auto_reload_folder(&mut self, dir: &Path, cx: &mut Context<Self>) {
        // `request_folder_scan` keys the directory off its parent, and a probe
        // name that cannot exist in the listing forces a real walk instead of
        // the unchanged-directory reuse fast path.
        let probe = dir.join(".picviewer-auto-reload-probe");
        self.request_folder_scan(&probe, true, cx);
    }
}

/// Start the per-window polling loop. It exits when the window is dropped.
pub(super) fn spawn(cx: &mut Context<MainWindow>) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            let targets = this.update(cx, |main, _cx| {
                // While loading another file, or while the window is hidden,
                // do not stat or reload anything.
                if main.session.is_loading() || !main.playback.window_visible {
                    return None;
                }
                let file = main.session.file_path_owned();
                let dir = main
                    .session
                    .folder
                    .as_ref()
                    .map(|folder| folder.dir.clone())
                    .or_else(|| {
                        file.as_deref()
                            .and_then(Path::parent)
                            .map(Path::to_path_buf)
                    });
                Some(Targets { file, dir })
            });
            let Ok(targets) = targets else {
                return;
            };
            let Some(Targets { file, dir }) = targets else {
                continue;
            };
            let file_path = file.clone();
            let dir_path = dir.clone();
            let (file_stamp, dir_stamp) = cx
                .background_executor()
                .spawn(async move {
                    (
                        file_path.as_deref().and_then(FileStamp::read),
                        dir_path.as_deref().and_then(FileStamp::read),
                    )
                })
                .await;
            this.update(cx, |main, cx| {
                if main.session.is_loading() || !main.playback.window_visible {
                    return;
                }
                let file_changed = match &file {
                    Some(path) if main.session.file_path() == Some(path.as_path()) => {
                        main.auto_reload.observe_file(path, file_stamp) == Observation::Reload
                    }
                    Some(_) => false,
                    None => {
                        main.auto_reload.forget_file();
                        false
                    }
                };
                // The directory is watched even with no open image, so a file
                // restored from the Recycle Bin (or dropped in externally)
                // brings the folder listing back. A file reload already runs
                // its own folder scan, so the directory tick is skipped then.
                let dir_changed = if file_changed {
                    false
                } else if let Some(path) = &dir {
                    main.auto_reload.observe_dir(path, dir_stamp) == Observation::Reload
                } else {
                    false
                };
                if file_changed && let Some(path) = file {
                    main.auto_reload_file(&path, cx);
                } else if dir_changed && let Some(path) = dir {
                    main.auto_reload_folder(&path, cx);
                }
            })
            .ok();
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(len: u64, seconds: u64) -> FileStamp {
        FileStamp {
            len,
            modified: Some(std::time::UNIX_EPOCH + Duration::from_secs(seconds)),
        }
    }

    #[test]
    fn a_stable_new_stamp_triggers_one_reload() {
        let path = Path::new("a.png");
        let mut watch = ChangeWatch::default();
        watch.observe(path, Some(stamp(10, 1)));
        assert_eq!(watch.observe(path, Some(stamp(10, 1))), Observation::Idle);

        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Reload);
        // The reloaded version becomes the new baseline.
        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Idle);
    }

    #[test]
    fn continuing_writes_reset_the_pending_stamp() {
        let path = Path::new("a.png");
        let mut watch = ChangeWatch::default();
        watch.observe(path, Some(stamp(10, 1)));

        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(12, 3))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(13, 4))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(13, 4))), Observation::Reload);
    }

    #[test]
    fn a_missing_file_does_not_reload_and_recovers() {
        let path = Path::new("a.png");
        let mut watch = ChangeWatch::default();
        watch.observe(path, Some(stamp(10, 1)));

        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(watch.observe(path, None), Observation::Idle);
        // After a transient disappearance the new version still needs to
        // settle before it is reloaded.
        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(11, 2))), Observation::Reload);
    }

    #[test]
    fn switching_files_reanchors_without_reloading() {
        let first = Path::new("a.png");
        let second = Path::new("b.png");
        let mut watch = ChangeWatch::default();
        watch.observe(first, Some(stamp(10, 1)));

        assert_eq!(watch.observe(second, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(watch.observe(second, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(watch.observe(second, Some(stamp(21, 3))), Observation::Idle);
        assert_eq!(
            watch.observe(second, Some(stamp(21, 3))),
            Observation::Reload
        );
    }

    #[test]
    fn anchoring_a_loaded_document_suppresses_its_own_write() {
        let path = Path::new("a.png");
        let mut state = AutoReloadState::default();
        state.anchor_document(
            &DocumentOrigin::File(path.to_path_buf()),
            20,
            Some(std::time::UNIX_EPOCH + Duration::from_secs(2)),
        );
        assert_eq!(
            state.observe_file(path, Some(stamp(20, 2))),
            Observation::Idle
        );
        assert_eq!(
            state.observe_file(path, Some(stamp(20, 2))),
            Observation::Idle
        );
    }

    #[test]
    fn a_deleted_and_restored_file_restamps_the_folder() {
        let dir = Path::new("folder");
        let mut watch = ChangeWatch::default();
        watch.observe(dir, Some(stamp(4096, 10)));

        // Deleting the file changes the directory stamp.
        assert_eq!(watch.observe(dir, Some(stamp(4096, 11))), Observation::Idle);
        assert_eq!(
            watch.observe(dir, Some(stamp(4096, 11))),
            Observation::Reload
        );
        // Restoring it from the Recycle Bin changes it again.
        assert_eq!(watch.observe(dir, Some(stamp(4096, 12))), Observation::Idle);
        assert_eq!(
            watch.observe(dir, Some(stamp(4096, 12))),
            Observation::Reload
        );
    }
}
