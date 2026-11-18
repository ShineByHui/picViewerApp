use super::*;
use crate::image_document::DocumentOrigin;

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
    /// Full-resolution decode/prescale is in flight for `token`/`rotation`.
    Upgrading { token: u64, rotation: u16 },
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
    pub(super) folder: Option<Folder>,
    /// Key of the installed folder or the scan currently running.
    pub(super) folder_scan_key: Option<FolderScanKey>,
    pub(super) folder_scan_generation: u64,
    pub(super) folder_scan_inflight: bool,
    /// Cancellation flag of the scan currently running.
    pub(super) folder_scan_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// `(done, total)` candidates reported by the running scan.
    pub(super) folder_scan_progress: Option<(usize, usize)>,
    /// Set by Reload so the next folder scan ignores the mtime-reuse fast path.
    pub(super) force_folder_rescan: bool,
    /// Proxy ↔ full-resolution migration; replaces the old upgrade/downgrade
    /// booleans and failure latch.
    pub(super) proxy: ProxyMigration,
    /// Proxy document kept while the full-resolution version is displayed, so
    /// zooming back out can release the full pixels without another decode.
    pub(super) proxy_backup: Option<ImageDocument>,
    /// Last directory whose scan failed, so the error dialog is shown once.
    pub(super) folder_read_error_dir: Option<PathBuf>,
    pub(super) load: LoadPhase,
    pub(super) load_token: u64,
    pub(super) load_task: Option<Task<()>>,
    /// Background resize that prepares the incoming document's display-sized
    /// texture before it is installed. Dropped when a newer load starts.
    pub(super) prescale_task: Option<Task<()>>,
    pub(super) record_recents: bool,
    pub(super) deleted_files: Vec<DeletedFile>,
    pub(super) recents_dirty: bool,
    pub(super) recents_save_task: Option<Task<()>>,
    /// Bumped on every copy so a slow background PNG encode cannot overwrite a
    /// newer clipboard entry.
    pub(super) clipboard_generation: u64,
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
            folder: None,
            folder_scan_key: None,
            folder_scan_generation: 0,
            folder_scan_inflight: false,
            folder_scan_cancel: None,
            folder_scan_progress: None,
            proxy: ProxyMigration::Idle,
            proxy_backup: None,
            force_folder_rescan: false,
            folder_read_error_dir: None,
            load: LoadPhase::Idle,
            load_token: 0,
            load_task: None,
            prescale_task: None,
            record_recents: true,
            deleted_files: Vec::new(),
            recents_dirty: false,
            recents_save_task: None,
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

    pub(super) fn begin_proxy_upgrade(&mut self, token: u64, rotation: u16) {
        self.proxy = ProxyMigration::Upgrading { token, rotation };
    }

    /// Clear the upgrading state only when `token`/`rotation` still own it.
    pub(super) fn finish_proxy_upgrade(&mut self, token: u64, rotation: u16) -> bool {
        if self.proxy == (ProxyMigration::Upgrading { token, rotation }) {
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
        session.begin_proxy_upgrade(7, 90);
        assert!(session.proxy.is_upgrading());
        assert!(!session.finish_proxy_upgrade(6, 90));
        assert!(session.proxy.is_upgrading());
        assert!(session.finish_proxy_upgrade(7, 90));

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
