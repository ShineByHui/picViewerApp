use super::{DeletedFile, FolderScanKey};
use crate::errors::ImageError;
use crate::folder::Folder;
use crate::image_document::{DocumentOrigin, ImageDocument, ImageOrientation, ImageTransform};
use gpui_kit::{SharedString, Task};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where a file/memory load is in its decode → prescale → install pipeline.
///
/// `Decoding` and `Preparing` both count as "loading": the viewer keeps the
/// previous document on screen and waits for the replacement to be paintable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LoadPhase {
    #[default]
    Idle,
    /// A decode job is in flight; the previous document stays visible.
    Decoding,
    /// Pixels are ready and the display-sized texture is being built before
    /// the document is installed.
    Preparing,
}

impl LoadPhase {
    pub(super) fn is_loading(self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Proxy ↔ full-resolution migration for a document that started as a proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProxyMigration {
    #[default]
    Idle,
    /// Full-resolution decode/prescale is in flight for `token`/`orientation`.
    Upgrading {
        token: u64,
        orientation: ImageOrientation,
    },
    /// The proxy texture is being scaled before swapping back.
    Downgrading { token: u64 },
    /// Full-resolution reload failed; do not retry until another image opens.
    Failed,
}

impl ProxyMigration {
    pub(super) fn is_upgrading(self) -> bool {
        matches!(self, Self::Upgrading { .. })
    }

    pub(super) fn is_downgrading(self) -> bool {
        matches!(self, Self::Downgrading { .. })
    }
}

/// Folder scan bookkeeping: key of the installed/running scan, its generation,
/// a one-shot force flag and the current phase.
#[derive(Default)]
pub(super) struct FolderScanState {
    pub(super) key: Option<FolderScanKey>,
    pub(super) generation: u64,
    /// Set by Reload so the next scan ignores the directory-mtime fast path.
    pub(super) force: bool,
    /// A rescan requested while one was already running; replayed on finish.
    pub(super) pending_rescan: Option<PathBuf>,
    /// Directory whose read failed, so the error dialog is shown once.
    pub(super) read_error_dir: Option<PathBuf>,
    phase: FolderScanPhase,
}

#[derive(Default)]
enum FolderScanPhase {
    #[default]
    Idle,
    Scanning {
        cancel: Arc<std::sync::atomic::AtomicBool>,
        progress: Option<(usize, usize)>,
    },
}

impl FolderScanState {
    pub(super) fn is_scanning(&self) -> bool {
        matches!(self.phase, FolderScanPhase::Scanning { .. })
    }

    pub(super) fn progress(&self) -> Option<(usize, usize)> {
        match &self.phase {
            FolderScanPhase::Scanning { progress, .. } => *progress,
            FolderScanPhase::Idle => None,
        }
    }

    /// Start a new generation and return its cancellation flag.
    pub(super) fn begin(&mut self) -> Arc<std::sync::atomic::AtomicBool> {
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.phase = FolderScanPhase::Scanning {
            cancel: cancel.clone(),
            progress: None,
        };
        cancel
    }

    pub(super) fn set_progress(&mut self, done: usize, total: usize) {
        if let FolderScanPhase::Scanning { progress, .. } = &mut self.phase {
            *progress = Some((done, total));
        }
    }

    /// Stop the running generation and invalidate its callbacks.
    pub(super) fn cancel(&mut self) {
        if let FolderScanPhase::Scanning { cancel, .. } = &self.phase {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.discard();
    }

    /// Invalidate the current generation without keeping a cancel flag.
    pub(super) fn discard(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.phase = FolderScanPhase::Idle;
    }

    pub(super) fn finish(&mut self) {
        self.phase = FolderScanPhase::Idle;
    }

    pub(super) fn take_force(&mut self) -> bool {
        std::mem::take(&mut self.force)
    }
}

/// Per-window document, folder and file-operation state.
pub(super) struct DocumentSession {
    /// File or memory origin of the current image.
    pub(super) origin: Option<DocumentOrigin>,
    /// File currently being decoded. The viewer keeps drawing the previous
    /// document until this one is ready, like qView's `waitingOnLoad`.
    pub(super) pending_path: Option<PathBuf>,
    pub(super) title_text: SharedString,
    pub(super) image_width: u32,
    pub(super) image_height: u32,
    pub(super) image_size_bytes: u64,
    pub(super) image_error: Option<ImageError>,
    pub(super) document: Option<ImageDocument>,
    /// Accumulated rotation in degrees, applied to every newly loaded image so
    /// the orientation carries over while browsing (qView's `currentRotation`).
    pub(super) rotation: u16,
    /// Orientation of the displayed image relative to its raw file (rotation
    /// plus per-image mirror). Disk reloads replay this so mirror/flip and the
    /// rotations after them survive proxy upgrades, export and cropping.
    pub(super) orientation: ImageOrientation,
    /// Orientation a same-file reload restores from the live session state
    /// (including transforms applied while the reload was decoding).
    pub(super) same_file_reload: bool,
    /// Orientation recorded by `finish_load` for the next `commit_document`.
    pub(super) pending_orientation: ImageOrientation,
    pub(super) folder: Option<Folder>,
    /// Key, generation and phase of the installed/running folder scan.
    pub(super) folder_scan: FolderScanState,
    /// Proxy ↔ full-resolution migration; replaces the old upgrade/downgrade
    /// booleans and failure latch.
    pub(super) proxy: ProxyMigration,
    /// Proxy document kept while the full-resolution version is displayed, so
    /// zooming back out can release the full pixels without another decode.
    pub(super) proxy_backup: Option<ImageDocument>,
    pub(super) load: LoadPhase,
    pub(super) load_token: u64,
    pub(super) load_task: Option<Task<()>>,
    /// Background resize that prepares the incoming document's display-sized
    /// texture before it is installed. Dropped when a newer load starts.
    pub(super) prescale_task: Option<Task<()>>,
    /// Bumped whenever the displayed document is replaced or cleared. Async
    /// work (transforms, proxy swaps) compares it to discard results that
    /// finished against a document that is no longer on screen.
    pub(super) document_generation: u64,
    /// Rotate/mirror/flip requests waiting for the background transform task.
    pub(super) pending_transforms: VecDeque<ImageTransform>,
    pub(super) transform_task: Option<Task<()>>,
    /// Auto-reload event that arrived while a load was already in flight.
    pub(super) pending_auto_reload: Option<PathBuf>,
    pub(super) record_recents: bool,
    pub(super) deleted_files: Vec<DeletedFile>,
    /// Pending `Preferences` write. Recents and window geometry share one
    /// debounce: both land in the same settings file, and the background
    /// writer coalesces snapshots process-wide.
    pub(super) persist: PersistDebounce,
    /// Bumped on every copy so a slow background PNG encode cannot overwrite a
    /// newer clipboard entry.
    pub(super) clipboard_generation: u64,
}

#[derive(Default)]
pub(super) struct PersistDebounce {
    pub(super) dirty: bool,
    /// Bumped on every change; the save task waits for it to stop moving so
    /// steady events (window drags, slideshow steps) do not rewrite the file.
    pub(super) version: u64,
    pub(super) task: Option<Task<()>>,
}

impl Default for DocumentSession {
    fn default() -> Self {
        Self {
            origin: None,
            pending_path: None,
            title_text: crate::theme::APP_DISPLAY_NAME.into(),
            image_width: 0,
            image_height: 0,
            image_size_bytes: 0,
            image_error: None,
            document: None,
            rotation: 0,
            orientation: ImageOrientation::default(),
            same_file_reload: false,
            pending_orientation: ImageOrientation::default(),
            folder: None,
            folder_scan: FolderScanState::default(),
            proxy: ProxyMigration::Idle,
            proxy_backup: None,
            load: LoadPhase::Idle,
            load_token: 0,
            load_task: None,
            prescale_task: None,
            document_generation: 0,
            pending_transforms: VecDeque::new(),
            transform_task: None,
            pending_auto_reload: None,
            record_recents: true,
            deleted_files: Vec::new(),
            persist: PersistDebounce::default(),
            clipboard_generation: 0,
        }
    }
}

impl DocumentSession {
    pub(super) fn is_loading(&self) -> bool {
        self.load.is_loading()
    }

    /// Start a foreground load and return its token.
    pub(super) fn begin_load(&mut self) -> u64 {
        self.load_token = self.load_token.wrapping_add(1);
        self.load = LoadPhase::Decoding;
        self.load_token
    }

    /// Decode finished; the display-sized texture is being prepared before
    /// the document is installed. Loading stays true until [`Self::finish_load`].
    pub(super) fn begin_install(&mut self) {
        if self.load == LoadPhase::Decoding {
            self.load = LoadPhase::Preparing;
        }
    }

    pub(super) fn finish_load(&mut self) {
        self.load = LoadPhase::Idle;
    }

    pub(super) fn reset_proxy(&mut self) {
        self.proxy = ProxyMigration::Idle;
    }

    pub(super) fn begin_proxy_upgrade(&mut self, token: u64, orientation: ImageOrientation) {
        self.proxy = ProxyMigration::Upgrading { token, orientation };
    }

    /// Clear the upgrading state only when `token`/`orientation` still own it.
    pub(super) fn finish_proxy_upgrade(
        &mut self,
        token: u64,
        orientation: ImageOrientation,
    ) -> bool {
        if self.proxy == (ProxyMigration::Upgrading { token, orientation }) {
            self.proxy = ProxyMigration::Idle;
            true
        } else {
            false
        }
    }

    pub(super) fn proxy_upgrade_failed(&mut self) {
        self.proxy = ProxyMigration::Failed;
    }

    pub(super) fn begin_proxy_downgrade(&mut self, token: u64) {
        self.proxy = ProxyMigration::Downgrading { token };
    }

    /// Clear the downgrading state only when `token` still owns it.
    pub(super) fn finish_proxy_downgrade(&mut self, token: u64) -> bool {
        if self.proxy == (ProxyMigration::Downgrading { token }) {
            self.proxy = ProxyMigration::Idle;
            true
        } else {
            false
        }
    }

    pub(super) fn file_path(&self) -> Option<&Path> {
        self.origin.as_ref().and_then(DocumentOrigin::file_path)
    }

    pub(super) fn file_path_owned(&self) -> Option<PathBuf> {
        self.file_path().map(Path::to_path_buf)
    }

    pub(super) fn display_name(&self) -> Option<&str> {
        self.origin.as_ref().map(DocumentOrigin::name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_starts_with_app_name_and_recents_enabled() {
        let session = DocumentSession::default();
        assert_eq!(&*session.title_text, crate::theme::APP_DISPLAY_NAME);
        assert!(session.recording_recents());
        assert!(!session.is_loading());
        assert_eq!(session.proxy, ProxyMigration::Idle);
        assert!(session.document.is_none());
    }

    #[test]
    fn folder_scan_phase_tracks_progress_and_cancellation() {
        let mut scan = FolderScanState::default();
        assert!(!scan.is_scanning());
        assert_eq!(scan.progress(), None);

        let cancel = scan.begin();
        let generation = scan.generation;
        assert!(scan.is_scanning());
        scan.set_progress(3, 10);
        assert_eq!(scan.progress(), Some((3, 10)));
        assert!(!cancel.load(std::sync::atomic::Ordering::Relaxed));

        scan.cancel();
        assert!(!scan.is_scanning());
        assert_eq!(scan.progress(), None);
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert_ne!(scan.generation, generation);
    }

    #[test]
    fn folder_scan_force_is_one_shot() {
        let mut scan = FolderScanState {
            force: true,
            ..Default::default()
        };
        assert!(scan.take_force());
        assert!(!scan.take_force());
    }

    #[test]
    fn load_phase_keeps_loading_through_prescale() {
        let mut session = DocumentSession::default();
        let token = session.begin_load();
        assert_eq!(session.load, LoadPhase::Decoding);
        assert!(session.is_loading());

        session.begin_install();
        assert_eq!(session.load, LoadPhase::Preparing);
        assert!(session.is_loading());

        session.finish_load();
        assert_eq!(session.load, LoadPhase::Idle);
        assert!(!session.is_loading());
        assert_eq!(session.load_token, token);
    }

    #[test]
    fn stale_proxy_callbacks_do_not_clear_a_newer_migration() {
        let mut session = DocumentSession::default();
        let orientation = ImageOrientation::from_rotation(90);
        session.begin_proxy_upgrade(7, orientation);
        assert!(session.proxy.is_upgrading());
        assert!(!session.finish_proxy_upgrade(6, orientation));
        assert!(session.proxy.is_upgrading());
        assert!(session.finish_proxy_upgrade(7, orientation));

        session.begin_proxy_downgrade(8);
        assert!(session.proxy.is_downgrading());
        assert!(!session.finish_proxy_downgrade(7));
        assert!(session.proxy.is_downgrading());
        assert!(session.finish_proxy_downgrade(8));
        assert_eq!(session.proxy, ProxyMigration::Idle);
    }

    #[test]
    fn failed_upgrade_blocks_until_reset() {
        let mut session = DocumentSession::default();
        session.proxy_upgrade_failed();
        assert_eq!(session.proxy, ProxyMigration::Failed);
        session.reset_proxy();
        assert_eq!(session.proxy, ProxyMigration::Idle);
    }

    #[test]
    fn origin_accessors_distinguish_files_and_memory() {
        let mut session = DocumentSession {
            origin: Some(DocumentOrigin::File(PathBuf::from("/tmp/photo.png"))),
            ..Default::default()
        };
        assert_eq!(session.file_path(), Some(Path::new("/tmp/photo.png")));
        assert_eq!(session.display_name(), Some("photo.png"));

        session.origin = Some(DocumentOrigin::Memory {
            name: "clipboard.png".to_string(),
            source: crate::image_document::MemorySource::Clipboard,
        });
        assert_eq!(session.file_path(), None);
        assert_eq!(session.display_name(), Some("clipboard.png"));
    }

    impl DocumentSession {
        fn recording_recents(&self) -> bool {
            self.record_recents
        }
    }
}
