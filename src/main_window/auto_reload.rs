//! Automatic reload when the current image file (or its folder) changes on disk.
//!
//! A per-window background thread owns a `notify` watcher for the current
//! folder (non-recursive). File-system events are debounced and then checked
//! against the file's and folder's size/mtime, so half-written files are not
//! decoded while the writer is still busy and repeated events only cause one
//! reload. Network volumes (where native events are unreliable) and watcher
//! creation failures fall back to a periodic stat poll.
//!
//! The thread never touches GPUI state: confirmed changes are sent to the UI
//! over a channel and applied by the window's task.

use super::MainWindow;
use crate::image_document::DocumentOrigin;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::Context;
use notify::{Config, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// Quiet period after an event before the file/folder stamps are sampled.
const DEBOUNCE: Duration = Duration::from_millis(200);
/// A changed stamp must be seen twice this far apart before it is acted on.
const CONFIRM_DELAY: Duration = Duration::from_millis(250);
/// Fallback poll interval for network volumes / when no native watcher exists.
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Observation {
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
        self.path = Some(path.to_path_buf());
        self.baseline = Some(stamp);
        self.pending = None;
    }

    fn anchor_optional(&mut self, path: &Path, stamp: Option<FileStamp>) {
        self.path = Some(path.to_path_buf());
        self.baseline = stamp;
        self.pending = None;
    }

    fn forget(&mut self) {
        self.path = None;
        self.baseline = None;
        self.pending = None;
    }

    fn has_pending(&self) -> bool {
        self.pending.is_some()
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

/// Confirmed change handed to the UI thread.
#[derive(Debug)]
pub(super) enum Action {
    ReloadFile(PathBuf),
    RescanFolder(PathBuf),
}

struct AnchoredFile {
    path: PathBuf,
    stamp: FileStamp,
}

enum Message {
    SetFile(Option<AnchoredFile>),
    SetFileFromDisk(Option<PathBuf>),
    SetDir(Option<PathBuf>),
    SetVisible(bool),
    Notify(notify::Result<notify::Event>),
    Shutdown,
}

/// Per-window handle to the watcher thread.
pub(super) struct AutoReloadState {
    control: Option<Sender<Message>>,
}

impl AutoReloadState {
    /// Start the watcher thread and return the window handle plus the channel
    /// of confirmed actions. `enabled = false` (deterministic test scheduler)
    /// skips the OS thread entirely: events from another thread would be
    /// flagged as non-deterministic activity by GPUI's test scheduler.
    pub(super) fn start(enabled: bool) -> (Self, UnboundedReceiver<Action>) {
        let (action_tx, action_rx) = unbounded();
        if !enabled {
            drop(action_tx);
            return (Self { control: None }, action_rx);
        }
        let (control_tx, control_rx) = mpsc::channel();
        let event_tx = control_tx.clone();
        let spawned = thread::Builder::new()
            .name("picviewer-watch".into())
            .spawn(move || watcher_thread(control_rx, event_tx, action_tx));
        let control = match spawned {
            Ok(_) => Some(control_tx),
            Err(error) => {
                crate::log_warn!("could not start file watcher thread: {error}");
                None
            }
        };
        (Self { control }, action_rx)
    }

    fn send(&self, message: Message) {
        if let Some(control) = &self.control {
            let _ = control.send(message);
        }
    }

    /// Record the file version that was just loaded (or that there is no
    /// file-backed document), so the watcher only reacts to later changes.
    pub(super) fn set_file_for_origin(
        &mut self,
        origin: &DocumentOrigin,
        size: u64,
        modified: Option<SystemTime>,
    ) {
        let file = match origin {
            DocumentOrigin::File(path) => Some(AnchoredFile {
                path: path.clone(),
                stamp: FileStamp::from_meta(size, modified),
            }),
            DocumentOrigin::Memory { .. } => None,
        };
        self.send(Message::SetFile(file));
    }

    pub(super) fn clear_file(&mut self) {
        self.send(Message::SetFile(None));
    }

    /// Anchor a file that could not be loaded, sampling its stamp on the
    /// watcher thread so the UI thread never stats a slow volume.
    pub(super) fn set_file_path_from_disk(&mut self, path: &Path) {
        self.send(Message::SetFileFromDisk(Some(path.to_path_buf())));
    }

    pub(super) fn set_dir(&mut self, dir: Option<PathBuf>) {
        self.send(Message::SetDir(dir));
    }

    pub(super) fn set_visible(&mut self, visible: bool) {
        self.send(Message::SetVisible(visible));
    }
}

impl Drop for AutoReloadState {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.send(Message::Shutdown);
        }
    }
}

#[derive(Default)]
struct WatchState {
    file_path: Option<PathBuf>,
    file: ChangeWatch,
    dir_path: Option<PathBuf>,
    dir: ChangeWatch,
    /// Native events are unavailable (network volume or watcher failure):
    /// poll instead.
    polling: bool,
    /// Hidden windows do not reload or rescan until they are shown again.
    visible: bool,
}

impl WatchState {
    fn polling_active(&self) -> bool {
        self.polling && (self.file_path.is_some() || self.dir_path.is_some())
    }

    fn needs_confirmation(&self) -> bool {
        self.file.has_pending() || self.dir.has_pending()
    }

    fn sample(&mut self, action_tx: &UnboundedSender<Action>) {
        if let Some(path) = &self.file_path {
            let stamp = FileStamp::read(path);
            if self.file.observe(path, stamp) == Observation::Reload {
                let _ = action_tx.unbounded_send(Action::ReloadFile(path.clone()));
            }
        }
        if let Some(path) = &self.dir_path {
            let stamp = FileStamp::read(path);
            if self.dir.observe(path, stamp) == Observation::Reload {
                let _ = action_tx.unbounded_send(Action::RescanFolder(path.clone()));
            }
        }
    }
}

fn watcher_thread(
    control: Receiver<Message>,
    event_tx: Sender<Message>,
    action_tx: UnboundedSender<Action>,
) {
    let config = Config::default().with_event_kinds(EventKindMask::CORE);
    let mut watcher = match RecommendedWatcher::new(
        move |event| {
            let _ = event_tx.send(Message::Notify(event));
        },
        config,
    ) {
        Ok(watcher) => Some(watcher),
        Err(error) => {
            crate::log_warn!("could not create file watcher, falling back to polling: {error}");
            None
        }
    };
    let mut state = WatchState {
        polling: watcher.is_none(),
        visible: true,
        ..WatchState::default()
    };
    // Deadline for the next debounced or confirmation sample (native mode).
    let mut deadline: Option<Instant> = None;

    loop {
        let timeout = if !state.visible {
            None
        } else if state.polling_active() {
            Some(POLL_INTERVAL)
        } else {
            deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
        };
        let message = match timeout {
            Some(timeout) => match control.recv_timeout(timeout) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match control.recv() {
                Ok(message) => Some(message),
                Err(_) => break,
            },
        };
        let Some(message) = message else {
            state.sample(&action_tx);
            if !state.polling_active() {
                deadline = state
                    .needs_confirmation()
                    .then(|| Instant::now() + CONFIRM_DELAY);
            }
            continue;
        };
        match message {
            Message::Shutdown => break,
            Message::Notify(Ok(_)) => {
                if state.visible && !state.polling_active() {
                    deadline = Some(Instant::now() + DEBOUNCE);
                }
            }
            Message::Notify(Err(error)) => {
                crate::log_warn!("file watcher error: {error}");
                // Some backends stop delivering events after an error; fall
                // back to polling so changes are still noticed.
                state.polling = true;
                drop(watcher.take());
            }
            Message::SetVisible(visible) => {
                if state.visible != visible {
                    state.visible = visible;
                    if visible {
                        // Catch up on anything that changed while hidden.
                        state.sample(&action_tx);
                        deadline = (!state.polling_active() && state.needs_confirmation())
                            .then(|| Instant::now() + CONFIRM_DELAY);
                    } else {
                        deadline = None;
                    }
                }
            }
            Message::SetFile(file) => match file {
                Some(AnchoredFile { path, stamp }) => {
                    state.file.anchor(&path, stamp);
                    state.file_path = Some(path);
                }
                None => {
                    state.file.forget();
                    state.file_path = None;
                }
            },
            Message::SetFileFromDisk(path) => match path {
                Some(path) => {
                    let stamp = FileStamp::read(&path);
                    state.file.anchor_optional(&path, stamp);
                    state.file_path = Some(path);
                }
                None => {
                    state.file.forget();
                    state.file_path = None;
                }
            },
            Message::SetDir(dir) => {
                if state.dir_path != dir {
                    if let (Some(watcher), Some(old)) =
                        (watcher.as_mut(), state.dir_path.as_deref())
                    {
                        let _ = watcher.unwatch(old);
                    }
                    state.dir_path = dir.clone();
                    state.dir.forget();
                    if let Some(dir) = &dir {
                        state.dir.anchor_optional(dir, FileStamp::read(dir));
                        if let Some(watcher) = watcher.as_mut() {
                            if crate::platform::current().is_network_path(dir) {
                                state.polling = true;
                            } else {
                                match watcher.watch(dir, RecursiveMode::NonRecursive) {
                                    Ok(()) => state.polling = false,
                                    Err(error) => {
                                        crate::log_warn!(
                                            "could not watch {} for changes, falling back to polling: {error}",
                                            dir.display()
                                        );
                                        state.polling = true;
                                    }
                                }
                            }
                        } else {
                            state.polling = true;
                        }
                    } else if watcher.is_some() {
                        state.polling = false;
                    }
                    deadline = None;
                }
            }
        }
    }
}

impl MainWindow {
    pub(super) fn handle_auto_reload_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::ReloadFile(path) => {
                if self.session.file_path() != Some(path.as_path()) {
                    return;
                }
                if self.session.is_loading() {
                    // The watcher already advanced its baseline; replay the
                    // reload once the in-flight load finishes instead of
                    // leaving the viewer on stale content.
                    self.session.pending_auto_reload = Some(path);
                    return;
                }
                self.auto_reload_file(&path, cx);
            }
            Action::RescanFolder(dir) => {
                let current_dir = self
                    .session
                    .folder
                    .as_ref()
                    .map(|folder| folder.dir.as_path())
                    .or_else(|| self.session.file_path().and_then(Path::parent));
                if current_dir == Some(dir.as_path()) {
                    // `request_folder_scan` keys the directory off its parent,
                    // and a probe name that cannot exist in the listing forces
                    // a real walk instead of the unchanged-directory reuse path.
                    let probe = dir.join(".picviewer-auto-reload-probe");
                    self.request_folder_scan(&probe, true, cx);
                }
            }
        }
    }

    /// Run an auto-reload that arrived during the previous load, now that the
    /// new document is installed (or the load failed).
    pub(super) fn drain_pending_auto_reload(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.session.pending_auto_reload.take() else {
            return;
        };
        if self.session.file_path() == Some(path.as_path()) && !self.session.is_loading() {
            self.auto_reload_file(&path, cx);
        }
    }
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
        let mut watch = ChangeWatch::default();
        watch.anchor(path, stamp(20, 2));
        assert_eq!(watch.observe(path, Some(stamp(20, 2))), Observation::Idle);
        assert_eq!(watch.observe(path, Some(stamp(20, 2))), Observation::Idle);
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
