use super::*;
use crate::image_document::DocumentOrigin;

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
    /// Bumped on every rotation/mirror/flip. The crop window compares it so a
    /// 180° rotation or a mirror cannot slip past the token/size guard.
    pub(super) transform_generation: u64,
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
    /// Pending full-resolution upgrade for a proxied document:
    /// `(load_token, rotation)`.
    pub(super) proxy_upgrade: Option<(u64, u16)>,
    /// A proxy downgrade is scaling the backup before the swap, so the full
    /// image stays on screen until the smaller texture is ready.
    pub(super) proxy_downgrade: bool,
    /// Set after a failed upgrade so the next frame does not retry forever.
    pub(super) proxy_upgrade_failed: bool,
    /// Proxy document kept while the full-resolution version is displayed, so
    /// zooming back out can release the full pixels without another decode.
    pub(super) proxy_backup: Option<ImageDocument>,
    /// Last directory whose scan failed, so the error dialog is shown once.
    pub(super) folder_read_error_dir: Option<PathBuf>,
    pub(super) loading: bool,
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
            transform_generation: 0,
            folder: None,
            folder_scan_key: None,
            folder_scan_generation: 0,
            folder_scan_inflight: false,
            folder_scan_cancel: None,
            folder_scan_progress: None,
            proxy_upgrade: None,
            proxy_downgrade: false,
            proxy_upgrade_failed: false,
            proxy_backup: None,
            force_folder_rescan: false,
            folder_read_error_dir: None,
            loading: false,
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
        assert!(!session.loading);
        assert!(session.document.is_none());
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
