//! Automatic reload when the current image file changes on disk.
//!
//! Rather than relying on OS file-watch notifications (which behave
//! differently across editors that write in place vs. rename a temporary file,
//! and often do not fire on network volumes), a single background poll reads
//! the current file's size and mtime twice per second. A change only triggers
//! a reload once the same new stamp has been observed on two consecutive
//! polls, so a half-written file is not decoded while the writer is still
//! busy.

use super::MainWindow;
use crate::image_document::DocumentOrigin;
use gpui_kit::Context;
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Size + mtime identity of a file on disk.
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

/// Per-window bookkeeping for automatic reload.
#[derive(Default)]
pub(super) struct AutoReloadState {
    path: Option<PathBuf>,
    baseline: Option<FileStamp>,
    pending: Option<FileStamp>,
}

impl AutoReloadState {
    /// Record the file version that was just loaded (or failed to load), so
    /// the poll loop only reacts to future external changes.
    pub(super) fn anchor_document(
        &mut self,
        origin: &DocumentOrigin,
        size: u64,
        modified: Option<SystemTime>,
    ) {
        match origin {
            DocumentOrigin::File(path) => {
                if self.path.as_deref() != Some(path.as_path()) {
                    self.path = Some(path.clone());
                    self.pending = None;
                }
                self.baseline = Some(FileStamp::from_meta(size, modified));
            }
            DocumentOrigin::Memory { .. } => self.forget(),
        }
    }

    pub(super) fn forget(&mut self) {
        self.path = None;
        self.baseline = None;
        self.pending = None;
    }

    /// Feed one background metadata observation for the current file.
    pub(super) fn observe(&mut self, path: &Path, stamp: Option<FileStamp>) -> Observation {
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

enum Query {
    Skip,
    Forget,
    Watch(PathBuf),
}

/// Start the per-window polling loop. It exits when the window is dropped.
pub(super) fn spawn(cx: &mut Context<MainWindow>) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;
            let query = this.update(cx, |main, _cx| {
                // While loading another file, or while the window is hidden,
                // do not stat or reload anything.
                if main.session.is_loading() || !main.playback.window_visible {
                    return Query::Skip;
                }
                match main.session.file_path_owned() {
                    Some(path) => Query::Watch(path),
                    None => Query::Forget,
                }
            });
            let Ok(query) = query else {
                return;
            };
            let path = match query {
                Query::Skip => continue,
                Query::Forget => {
                    let _ = this.update(cx, |main, _cx| main.auto_reload.forget());
                    continue;
                }
                Query::Watch(path) => path,
            };
            let stat_path = path.clone();
            let stamp = cx
                .background_executor()
                .spawn(async move { FileStamp::read(&stat_path) })
                .await;
            this.update(cx, |main, cx| {
                if main.session.is_loading() || !main.playback.window_visible {
                    return;
                }
                if main.session.file_path() != Some(path.as_path()) {
                    return;
                }
                if main.auto_reload.observe(&path, stamp) == Observation::Reload {
                    main.auto_reload_file(cx);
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
        let mut state = AutoReloadState::default();
        state.observe(path, Some(stamp(10, 1)));
        assert_eq!(state.observe(path, Some(stamp(10, 1))), Observation::Idle);

        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Reload);
        // The reloaded version becomes the new baseline.
        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Idle);
    }

    #[test]
    fn continuing_writes_reset_the_pending_stamp() {
        let path = Path::new("a.png");
        let mut state = AutoReloadState::default();
        state.observe(path, Some(stamp(10, 1)));

        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(12, 3))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(13, 4))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(13, 4))), Observation::Reload);
    }

    #[test]
    fn a_missing_file_does_not_reload_and_recovers() {
        let path = Path::new("a.png");
        let mut state = AutoReloadState::default();
        state.observe(path, Some(stamp(10, 1)));

        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(state.observe(path, None), Observation::Idle);
        // After a transient disappearance the new version still needs to
        // settle before it is reloaded.
        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(11, 2))), Observation::Reload);
    }

    #[test]
    fn switching_files_reanchors_without_reloading() {
        let first = Path::new("a.png");
        let second = Path::new("b.png");
        let mut state = AutoReloadState::default();
        state.observe(first, Some(stamp(10, 1)));

        assert_eq!(state.observe(second, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(state.observe(second, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(state.observe(second, Some(stamp(21, 3))), Observation::Idle);
        assert_eq!(
            state.observe(second, Some(stamp(21, 3))),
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
        assert_eq!(state.observe(path, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(state.observe(path, Some(stamp(20, 2))), Observation::Idle);
    }
}
