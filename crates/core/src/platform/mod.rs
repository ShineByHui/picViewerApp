//! Cross-platform services used by the viewer.
//!
//! UI and viewer code should call this module instead of branching on
//! `cfg(target_os)` for filesystem/desktop integration. macOS is the reference
//! implementation; Windows/Linux provide the same interface with native or
//! best-effort implementations so the rest of the application stays portable.

mod common;
#[cfg(any(not(target_os = "windows"), test))]
mod mountinfo;
pub mod single_instance;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux_dialogs;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux_open_with;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_dialogs;
#[cfg(target_os = "windows")]
mod windows_open_with;

/// Only release builds on Windows have no console to print CLI text to, so the
/// dialog fallback (and this re-export) is compiled for that case only.
#[cfg(all(target_os = "windows", not(debug_assertions)))]
pub use windows::message_box;

use crate::errors::FileOpError;

use futures::channel::oneshot;

/// Extensions accepted by the native open dialogs, shared with the runtime
/// path check and the Windows installer through one table.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = crate::image_document::SUPPORTED_EXTENSIONS;

use std::{
    cmp::Ordering,
    fs::Metadata,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub use common::{
    fallback_natural_cmp, is_valid_file_name as common_is_valid_file_name,
    natural_cmp as common_natural_cmp,
};

/// File metadata a platform directory enumeration can supply without a
/// separate `stat` round trip.
#[derive(Clone, Debug)]
pub struct DirMeta {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Complete hidden answer for this entry on the platform (dot-name rule
    /// plus any hidden attribute), matching `is_hidden_with_metadata`.
    pub hidden: bool,
}

/// One entry from a directory enumeration.
#[derive(Clone, Debug)]
pub struct DirEntryInfo {
    pub path: PathBuf,
    pub is_file: bool,
    /// Present when the platform's directory API returned metadata with the
    /// listing (Windows `FindNextFile`); `None` means callers may need `stat`.
    pub meta: Option<DirMeta>,
}

/// Result of [`FileManager::read_directory`]: the entries that could be read
/// plus the first error encountered, mirroring partial `read_dir` iteration.
#[derive(Debug, Default)]
pub struct DirectoryListing {
    pub entries: Vec<DirEntryInfo>,
    pub read_error: Option<std::io::Error>,
}

/// Default directory enumeration for platforms whose listing API carries no
/// file metadata (`std::fs::read_dir` plus symlink-following `is_file`).
pub fn default_read_directory(dir: &Path) -> DirectoryListing {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) => {
            return DirectoryListing {
                entries: Vec::new(),
                read_error: Some(error),
            };
        }
    };
    let mut entries = Vec::new();
    let mut read_error = None;
    for entry in read_dir {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                read_error.get_or_insert(error);
                continue;
            }
        };
        let path = entry.path();
        let file_type = entry.file_type().ok();
        let is_file = match &file_type {
            Some(file_type) if !file_type.is_symlink() => file_type.is_file(),
            _ => path.is_file(),
        };
        entries.push(DirEntryInfo {
            path,
            is_file,
            meta: None,
        });
    }
    DirectoryListing {
        entries,
        read_error,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWithApp {
    pub name: String,
    pub path: PathBuf,
    pub subtitle: String,
}

/// A file name prepared for repeated comparisons while sorting.
///
/// macOS keeps a `CFString` per name so the O(n log n) sort does not create and
/// release two strings per comparison. Other platforms keep the name as-is.
#[derive(Debug)]
pub struct SortName {
    pub(crate) text: String,
    #[cfg(target_os = "macos")]
    pub(crate) cf: Option<core_foundation_sys::string::CFStringRef>,
}

impl SortName {
    pub(crate) fn text(name: &str) -> Self {
        Self {
            text: name.to_string(),
            #[cfg(target_os = "macos")]
            cf: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn with_cf_string(name: &str, cf: core_foundation_sys::string::CFStringRef) -> Self {
        Self {
            text: name.to_string(),
            cf: Some(cf),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn cf_string(&self) -> Option<core_foundation_sys::string::CFStringRef> {
        self.cf
    }
}

#[cfg(target_os = "macos")]
impl Drop for SortName {
    fn drop(&mut self) {
        if let Some(cf) = self.cf {
            unsafe { core_foundation_sys::base::CFRelease(cf as _) };
        }
    }
}

/// File inspection and mutation.
pub trait FileManager: Send + Sync {
    /// Move a file to the system trash and return its resulting path, which is
    /// needed to undo the deletion.
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, FileOpError>;

    /// Reject deletion for read-only files / missing write permission.
    fn check_deletable(&self, path: &Path) -> Result<(), FileOpError> {
        common::check_deletable(path)
    }

    /// Permanently delete a file.
    fn delete_permanently(&self, path: &Path) -> Result<(), FileOpError> {
        common::delete_permanently(path)
    }

    /// Rename/move a file within the same filesystem.
    fn rename(&self, from: &Path, to: &Path) -> Result<(), FileOpError> {
        common::rename(from, to)
    }

    /// Restore a previously trashed file.
    fn restore_from_trash(
        &self,
        trash_path: &Path,
        original_path: &Path,
    ) -> Result<(), FileOpError> {
        common::restore_from_trash(trash_path, original_path)
    }

    /// Reveal/open the containing folder for a file.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), FileOpError>;

    /// Open a folder itself in the system file manager (showing its contents
    /// rather than selecting it inside its parent).
    fn open_directory(&self, path: &Path) -> Result<(), FileOpError> {
        self.reveal_in_file_manager(path)
    }

    /// Apply `accessed`, `modified` and, where the platform allows setting it,
    /// `created` to `path`. Used to give a copied file the source's timestamps;
    /// the default sets the access and modification times only (Linux cannot
    /// set birth time).
    fn set_file_times(
        &self,
        path: &Path,
        accessed: Option<SystemTime>,
        modified: SystemTime,
        created: Option<SystemTime>,
    ) -> Result<(), FileOpError> {
        let _ = created;
        // Prefer a read-only descriptor: `File::set_times` works for a file
        // owner on a read-only file (`futimens` only checks write permission
        // for non-owners), while `write(true)` rejected it with EACCES. Fall
        // back to write access for write-only files that cannot be read.
        let file = std::fs::File::options()
            .read(true)
            .open(path)
            .or_else(|_| std::fs::File::options().write(true).open(path))
            .map_err(|error| {
                FileOpError::from(format!("could not open {}: {error}", path.display()))
            })?;
        let mut times = std::fs::FileTimes::new().set_modified(modified);
        if let Some(accessed) = accessed {
            times = times.set_accessed(accessed);
        }
        file.set_times(times).map_err(|error| {
            FileOpError::from(format!(
                "could not set the times of {}: {error}",
                path.display()
            ))
        })
    }

    /// Directory where the operating system writes native crash reports for
    /// this application.
    ///
    /// Rust panics are covered by `crash`, but a segfault or an abort inside
    /// native code only leaves a system report. `None` means the platform
    /// keeps them somewhere the app cannot name (or does not write them).
    fn crash_reports_dir(&self) -> Option<PathBuf> {
        None
    }

    /// True for dotfiles and files marked hidden by the platform.
    fn is_hidden(&self, path: &Path) -> bool;

    /// Hidden check that reuses metadata the caller already read.
    ///
    /// Folder scanning needs `stat` for date/size sorting anyway; platforms
    /// where the hidden flag lives in that metadata override this to avoid a
    /// second syscall per entry.
    fn is_hidden_with_metadata(&self, path: &Path, metadata: Option<&Metadata>) -> bool {
        let _ = metadata;
        self.is_hidden(path)
    }

    /// Whether [`FileManager::is_hidden_with_metadata`] reads the metadata.
    fn hidden_needs_metadata(&self) -> bool {
        false
    }

    /// Enumerate a directory. Platforms whose native API carries sizes and
    /// timestamps in the listing (Windows) fill `meta` so folder scanning can
    /// sort by date/size and read the hidden flag without a per-entry `stat`;
    /// others leave `meta` as `None` and the default `read_dir` path applies.
    fn read_directory(&self, dir: &Path) -> DirectoryListing {
        default_read_directory(dir)
    }

    /// True when `path` lives on a network share (SMB/CIFS, AFP, NFS, ...).
    ///
    /// Folder scanning skips the per-entry `stat` that hidden-file detection
    /// otherwise needs: on a cold network share each round-trip costs
    /// milliseconds, adding up to seconds for a large photo folder.
    fn is_network_path(&self, _path: &Path) -> bool {
        false
    }

    /// Extra guidance when a folder cannot be read because of a permission
    /// denial, or `None` when the platform has nothing specific to suggest.
    fn folder_access_hint(&self) -> Option<&'static str> {
        None
    }

    /// Total physical memory in bytes, when the platform exposes it. Used to
    /// bound a single image decode so a huge file cannot exhaust RAM.
    fn total_memory(&self) -> Option<u64> {
        None
    }

    /// Resident set size of this process in bytes, when the platform exposes
    /// it. Memory diagnostics compare it against the tracked image bytes to
    /// tell allocator retention apart from a genuine leak.
    fn process_resident_bytes(&self) -> Option<u64> {
        None
    }

    /// Drop the physical pages of a large buffer that will never be read again
    /// (decoded image frames whose last owner is being dropped). Unlike
    /// returning already-freed pages, this runs before the allocation is
    /// released, so the allocator cannot keep the pixels resident: macOS uses
    /// `MADV_FREE_REUSABLE` (libmalloc's large cache), Linux uses
    /// `MADV_DONTNEED` (glibc keeps freed chunks in its arenas). Windows already
    /// returns freed pages, so the default no-op is right there.
    ///
    /// # Safety
    /// `ptr`/`len` must describe a live allocation owned by the caller, and no
    /// code may read that range after this call.
    unsafe fn discard_buffer_pages(&self, _ptr: *mut u8, _len: usize) {}

    /// Give the allocator's free pages back to the OS after a burst of large
    /// allocations has been released.
    ///
    /// glibc keeps freed chunks in its arenas until it decides to trim, so after
    /// a slideshow or a run of large photos the process can hold hundreds of
    /// megabytes of dead heap and RSS never comes back down. macOS and Windows
    /// return those pages on their own, so this stays a no-op there.
    fn release_free_heap(&self) {}

    /// Whether a plain file name is valid on this platform.
    fn is_valid_file_name(&self, name: &str) -> bool {
        common::is_valid_file_name(name)
    }
}

/// Applications that can open a file, and their icons.
pub trait OpenWithService: Send + Sync {
    /// Applications that can open `path`, for the Open With picker and menus.
    /// `limit` caps how many entries are cloned out of a cached list.
    fn list_open_with_apps(&self, _path: &Path, _limit: Option<usize>) -> Vec<OpenWithApp> {
        Vec::new()
    }

    /// 32px RGBA icon for an application bundle, used by the Open With menus.
    fn app_icon_rgba(&self, _app: &Path) -> Option<(u32, u32, Vec<u8>)> {
        None
    }

    /// 32px RGBA icon for any file, used by the recent files menu.
    fn file_icon_rgba(&self, _path: &Path) -> Option<(u32, u32, Vec<u8>)> {
        None
    }

    /// Decorate the native menu bar's recent-files submenu with file icons.
    /// `submenu_title` is the translated submenu name; `paths` line up with its
    /// leading items. No-op where the menu bar is drawn by the app (its entries
    /// already carry icons).
    fn set_recent_menu_icons(&self, _submenu_title: &str, _paths: &[String]) {}

    /// Open `path` with a specific application.
    fn open_with(&self, path: &Path, app: &Path) -> Result<(), FileOpError> {
        common::open_with(path, app)
    }
}

/// Native file pickers with image/format filters.
///
/// GPUI's `prompt_for_paths` cannot filter by type, so platforms that can offer
/// a native panel implement this. `None` means the platform has no native
/// picker and the caller should fall back to GPUI's prompt; the returned
/// receiver resolves to `None` when the user cancels.
///
/// The panel must be opened asynchronously (`beginWithCompletionHandler:` on
/// macOS): running a modal event loop from a GPUI action handler re-enters the
/// app while its `RefCell` is already borrowed.
pub trait FileDialogs: Send + Sync {
    fn pick_image_files(
        &self,
        _multiple: bool,
        _directory: Option<&Path>,
    ) -> Option<oneshot::Receiver<Option<Vec<PathBuf>>>> {
        None
    }

    fn pick_save_path(
        &self,
        _directory: &Path,
        _suggested_name: &str,
        _extensions: &[&str],
    ) -> Option<oneshot::Receiver<Option<PathBuf>>> {
        None
    }
}

/// What a double-click on the application-drawn title bar should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarDoubleClick {
    /// Leave the window unchanged.
    Nothing,
    /// Miniaturize the window.
    Minimize,
    /// Toggle the zoomed/maximized state.
    Zoom,
}

/// Native window and desktop integration.
pub trait DesktopShell: Send + Sync {
    /// Keep the given window above normal windows (or release it).
    ///
    /// `window_token` is an opaque native window/view handle produced by the
    /// UI layer on platforms where the active-window lookup is not specific
    /// enough (macOS uses it to address the window whose button was clicked).
    /// Platforms that cannot use it keep addressing their active window.
    ///
    /// Linux decides by session (see `platform/linux.rs`): an X11 client sends
    /// the EWMH `_NET_WM_STATE_ABOVE` request, while a Wayland client keeps the
    /// button as a session-only toggle — Wayland has no always-on-top protocol
    /// (`zwlr_layer_shell_v1` is a window-creation kind and Mutter does not
    /// implement it).
    fn set_always_on_top(&self, _window_token: Option<usize>, _on_top: bool) {}

    /// What a double-click on the self-drawn title bar should do. macOS lets
    /// the user pick minimize / zoom / nothing in System Settings; other
    /// platforms keep the maximize behavior.
    fn titlebar_double_click(&self) -> TitlebarDoubleClick {
        TitlebarDoubleClick::Zoom
    }

    /// Whether the system asks windows to avoid translucent surfaces
    /// ("Reduce transparency" / "Increase contrast"). The macOS glass title
    /// bar turns opaque when true.
    fn prefers_opaque_surfaces(&self) -> bool {
        false
    }

    /// Add a file to the platform's recent-documents list (Dock menu, etc.).
    fn note_recent_document(&self, _path: &Path) {}

    /// Remove every entry this app added to the platform's recent-documents
    /// list. Used by "Clear Recent" and when the user turns the system
    /// recent-items option off.
    fn clear_recent_documents(&self) {}

    /// Set the represented file of the active window, which drives the titlebar
    /// proxy icon on macOS.
    fn set_represented_file(&self, _path: Option<&Path>) {}

    /// Open an external URL in the user's default browser.
    fn open_url(&self, url: &str) -> Result<(), FileOpError> {
        common::open_url(url)
    }

    /// Whether this windowing backend can turn an in-window drag into a real
    /// platform file drag (`promote_external_drag_to_platform`).
    ///
    /// The UI attaches the drag source — and draws the badge that follows the
    /// pointer — only when this is true. Defaults to false so a backend that
    /// cannot promote the gesture does not advertise it: the Windows backend
    /// reports `can_start_external_drag() == false`, and a badge that never
    /// becomes a drop is worse than an absent gesture.
    fn supports_file_drag_out(&self) -> bool {
        false
    }
}

/// Locale-specific formatting and collation.
pub trait Locale: Send + Sync {
    /// Convert a Unix timestamp (seconds since 1970 UTC) to the system's local
    /// civil time `(year, month, day, hour, minute, second)`.
    ///
    /// Used to put file modification times on the same wall-clock scale as
    /// EXIF capture dates (which carry no time zone). The default returns
    /// `None`; callers then treat the timestamp as UTC.
    fn local_civil_from_unix(&self, _seconds: i64) -> Option<(i32, u32, u32, u32, u32, u32)> {
        None
    }

    /// Format a modification time using the system locale (qView uses
    /// QLocale's date-time format).
    fn format_datetime(&self, _time: std::time::SystemTime) -> Option<String> {
        None
    }

    /// Locale-aware natural name ordering used by the folder model.
    fn compare_names(&self, left: &str, right: &str) -> Ordering {
        fallback_natural_cmp(left, right)
    }

    /// Prepare a name for the repeated comparisons a folder sort performs.
    fn sort_name(&self, name: &str) -> SortName {
        SortName::text(name)
    }

    /// Compare names created by [`Locale::sort_name`].
    fn compare_sort_names(&self, left: &SortName, right: &SortName) -> Ordering {
        fallback_natural_cmp(&left.text, &right.text)
    }
}

/// Platform-specific shortcut conventions.
pub trait Shortcuts: Send + Sync {
    /// Key token used for the primary shortcut modifier (`cmd`/`ctrl`).
    fn primary_modifier(&self) -> &'static str {
        "ctrl"
    }

    /// Display name for the primary shortcut modifier.
    fn primary_modifier_label(&self) -> &'static str {
        "Ctrl"
    }

    /// Whether shortcut hints use macOS glyphs (⌘⌥⇧⌃) or text (Ctrl+...).
    fn uses_shortcut_symbols(&self) -> bool {
        false
    }

    /// Translate a stored default shortcut into this platform's spelling.
    fn default_shortcut(&self, value: &str) -> String {
        value.replace("cmd-", &format!("{}-", self.primary_modifier()))
    }
}

/// Human-readable labels for platform concepts.
pub trait PlatformLabels: Send + Sync {
    /// Human-readable file manager name ("Finder", "Explorer", ...).
    fn file_manager_name(&self) -> &'static str {
        "File Manager"
    }

    /// Label for the "reveal file" menu item.
    fn show_in_file_manager_label(&self) -> String {
        format!("Show in {}", self.file_manager_name())
    }

    /// Human-readable trash name.
    fn trash_name(&self) -> &'static str {
        "Trash"
    }

    /// Label for the non-permanent delete action.
    fn move_to_trash_label(&self) -> &'static str {
        "Move to Trash"
    }

    /// Label for restoring a deleted file.
    fn restore_label(&self) -> &'static str {
        "Restore from Trash"
    }
}

/// Which platform-specific Settings rows to show.
pub trait SettingsVisibility: Send + Sync {
    /// Whether the "Show menu bar" setting should be exposed.
    ///
    /// qView hides this checkbox on macOS, where the menu bar belongs to the
    /// system and is always visible, and shows it everywhere else. This port
    /// mirrors that: Windows and Linux draw the menu tree in the window
    /// (`main_window::menu_bar`), so the toggle is meaningful there.
    fn show_menu_bar_setting(&self) -> bool {
        true
    }

    /// Whether the hidden-titlebar setting is supported by this platform.
    fn show_hide_titlebar_setting(&self) -> bool {
        false
    }

    /// Whether the "Add opened files to system recents" setting is exposed.
    /// Only macOS has a system-wide recent-documents list (Dock menu and the
    /// Apple menu).
    fn show_system_recents_setting(&self) -> bool {
        false
    }

    /// Whether the glass title bar transparency setting is exposed. Only the
    /// macOS main window draws a semi-transparent bar over the image.
    fn show_titlebar_transparency_setting(&self) -> bool {
        false
    }

    /// Whether "Quit on last window closed" is exposed.
    fn show_quit_on_last_window_setting(&self) -> bool {
        false
    }
}

/// Application paths.
pub trait AppPaths: Send + Sync {
    /// Platform config directory (before appending the app name).
    fn config_dir(&self) -> Option<PathBuf>;

    /// Platform cache directory (before appending the app name), for data the
    /// OS may delete at will. `None` when the platform cannot resolve one.
    fn cache_dir(&self) -> Option<PathBuf>;

    /// The user's Downloads folder, when the platform can resolve it.
    fn downloads_dir(&self) -> Option<PathBuf>;
}

/// Aggregate of every platform service. Call sites keep using
/// `platform::current()` and method syntax; implementations are split into
/// focused traits below.
pub trait Platform:
    FileManager
    + OpenWithService
    + FileDialogs
    + DesktopShell
    + Locale
    + Shortcuts
    + PlatformLabels
    + SettingsVisibility
    + AppPaths
{
}

impl<T> Platform for T where
    T: FileManager
        + OpenWithService
        + FileDialogs
        + DesktopShell
        + Locale
        + Shortcuts
        + PlatformLabels
        + SettingsVisibility
        + AppPaths
{
}

/// The implementation for the current target.
pub fn current() -> &'static dyn Platform {
    #[cfg(target_os = "macos")]
    {
        &macos::PLATFORM
    }
    #[cfg(target_os = "windows")]
    {
        &windows::PLATFORM
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        &linux::PLATFORM
    }
}

/// Clipboards formats the UI toolkit leaves out on this platform.
///
/// Only Windows needs the help: `gpui-pre`'s Win32 backend writes
/// `CF_UNICODETEXT` plus a registered `"PNG"` format, never `CF_DIB`, and drops
/// `ClipboardEntry::ExternalPaths` entirely — so nothing that reads a bitmap or
/// a file list (Office, Paint, WeChat, Explorer) can paste a copied image.
/// The macOS and X11 backends write both themselves, hence the no-ops.
#[cfg(target_os = "windows")]
pub use windows::{amend_image_clipboard, clipboard_dib};

#[cfg(not(target_os = "windows"))]
pub fn clipboard_dib(_rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    None
}

#[cfg(not(target_os = "windows"))]
pub fn amend_image_clipboard(_path: Option<&Path>, _dib: Option<&[u8]>) {}

/// Tag the window's backing layer with the working color space (macOS).
#[cfg(target_os = "macos")]
pub use macos::ensure_window_color_space;

#[cfg(not(target_os = "macos"))]
pub fn ensure_window_color_space(_ns_view: *mut std::ffi::c_void) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_numbers_sort_by_value() {
        assert_eq!(
            fallback_natural_cmp("img2.png", "img10.png"),
            Ordering::Less
        );
        assert_eq!(
            fallback_natural_cmp("img10.png", "img2.png"),
            Ordering::Greater
        );
    }

    #[test]
    fn prepared_names_sort_naturally() {
        let platform = current();
        let two = platform.sort_name("img2.png");
        let ten = platform.sort_name("img10.png");
        assert_eq!(platform.compare_sort_names(&two, &ten), Ordering::Less);
        assert_eq!(platform.compare_sort_names(&ten, &two), Ordering::Greater);
    }

    #[test]
    fn current_platform_sorts_numbers_naturally() {
        let platform = current();
        assert_eq!(
            platform.compare_names("img2.png", "img10.png"),
            Ordering::Less
        );
        assert_eq!(
            platform.compare_names("img10.png", "img2.png"),
            Ordering::Greater
        );
    }

    #[test]
    fn read_only_files_are_not_deletable() {
        let path =
            std::env::temp_dir().join(format!("picviewer-deletable-{}.png", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        assert!(current().check_deletable(&path).is_ok());
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert!(current().check_deletable(&path).is_err());
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn file_name_validation() {
        let platform = current();
        assert!(platform.is_valid_file_name("photo.png"));
        assert!(!platform.is_valid_file_name(""));
        assert!(!platform.is_valid_file_name("."));
        assert!(!platform.is_valid_file_name(".."));
        assert!(!platform.is_valid_file_name("a/b.png"));
    }

    #[test]
    fn rename_round_trip() {
        let source = std::env::temp_dir().join(format!(
            "picviewer-rename-source-{}.png",
            std::process::id()
        ));
        let target = std::env::temp_dir().join(format!(
            "picviewer-rename-target-{}.png",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&target);
        std::fs::write(&source, b"x").unwrap();
        current().rename(&source, &target).unwrap();
        assert!(target.exists());
        assert!(!source.exists());
        let _ = std::fs::remove_file(target);
    }

    #[test]
    fn dotfiles_are_hidden() {
        let platform = current();
        assert!(platform.is_hidden(Path::new("/tmp/.hidden.png")));
        assert!(!platform.is_hidden(Path::new("/tmp/visible.png")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn local_root_is_not_a_network_path() {
        assert!(!current().is_network_path(Path::new("/")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_suggests_privacy_settings_for_folder_access() {
        assert!(current().folder_access_hint().is_some());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn total_memory_is_reported() {
        assert!(current().total_memory().unwrap_or(0) > 0);
    }

    #[test]
    fn process_resident_bytes_is_reported() {
        assert!(current().process_resident_bytes().unwrap_or(0) > 0);
    }

    #[cfg(windows)]
    #[test]
    fn unc_paths_are_network_paths() {
        let platform = current();
        assert!(platform.is_network_path(Path::new(r"\\server\share\photo.png")));
        assert!(!platform.is_network_path(Path::new(r"C:\photo.png")));
    }

    /// The drag-out gesture is offered only where the windowing backend can
    /// promote it. Windows cannot (`can_start_external_drag()` is false), so a
    /// change that flips either side would bring back a badge that follows the
    /// pointer and never drops anything.
    #[test]
    fn file_drag_out_matches_what_the_backend_can_do() {
        let supported = current().supports_file_drag_out();
        if cfg!(target_os = "windows") {
            assert!(
                !supported,
                "the Windows backend cannot promote an external drag"
            );
        } else {
            assert!(supported, "macOS and Wayland implement start_external_drag");
        }
    }

    #[test]
    fn set_file_times_works_on_read_only_files() {
        let path = std::env::temp_dir().join(format!(
            "picviewer-set-times-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&path, b"x").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();

        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        let result = current().set_file_times(&path, None, modified, None);
        let actual = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok();
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions).unwrap();
        }
        let _ = std::fs::remove_file(&path);
        result.expect("timestamps of a read-only copy should still be restored");
        assert_eq!(actual, Some(modified));
    }
}
