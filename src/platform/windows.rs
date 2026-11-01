//! Windows implementation.
//!
//! Recycle Bin operations use the cross-platform `trash` crate, which talks to
//! the Shell API (`IFileOperation`/`SHFileOperationW`) and exposes the original
//! path needed for undo.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use futures::channel::oneshot;

use super::{
    AppPaths, DesktopShell, FileManager, Locale, OpenWithService, PlatformLabels,
    SettingsVisibility, Shortcuts,
};
use crate::errors::FileOpError;

pub(crate) static PLATFORM: WindowsPlatform = WindowsPlatform;

pub(crate) struct WindowsPlatform;

const DRIVE_REMOTE: u32 = 4;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    fn GetPhysicallyInstalledSystemMemory(total_memory_in_kilobytes: *mut u64) -> i32;
}

impl FileManager for WindowsPlatform {
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, FileOpError> {
        // The undo stack needs a handle on the recycled item. `trash` resolves
        // the item by matching the original path after the delete, which also
        // works when the Recycle Bin renames a duplicate.
        trash::delete(path)
            .map_err(|error| format!("could not move file to the Recycle Bin: {error}"))?;
        Ok(path.to_path_buf())
    }
    fn restore_from_trash(
        &self,
        trash_path: &Path,
        original_path: &Path,
    ) -> Result<(), FileOpError> {
        let items = trash::os_limited::list()
            .map_err(|error| format!("could not list the Recycle Bin: {error}"))?;
        let matching: Vec<trash::TrashItem> = items
            .into_iter()
            .filter(|item| item.original_path() == original_path)
            .collect();
        if matching.is_empty() {
            // Fall back to a plain move in case the item was restored elsewhere.
            return super::common::restore_from_trash(trash_path, original_path);
        }
        trash::os_limited::restore_all(matching).map_err(|error| {
            FileOpError::from(format!(
                "could not restore file from the Recycle Bin: {error}"
            ))
        })
    }
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), FileOpError> {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                FileOpError::from(format!("could not reveal file in Explorer: {error}"))
            })
    }
    fn is_valid_file_name(&self, name: &str) -> bool {
        if !super::common_is_valid_file_name(name) {
            return false;
        }
        if name.ends_with(' ') || name.ends_with('.') {
            return false;
        }
        if name
            .chars()
            .any(|ch| matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return false;
        }
        let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
        !matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
    }
    fn is_hidden(&self, path: &Path) -> bool {
        self.is_hidden_with_metadata(path, std::fs::metadata(path).ok().as_ref())
    }
    fn is_hidden_with_metadata(&self, path: &Path, metadata: Option<&std::fs::Metadata>) -> bool {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

        let name_hidden = path
            .file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false);
        name_hidden
            || metadata
                .is_some_and(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
    }
    fn hidden_needs_metadata(&self) -> bool {
        true
    }
    fn total_memory(&self) -> Option<u64> {
        let mut kilobytes = 0u64;
        // SAFETY: the pointer is valid for one `u64` write.
        let ok = unsafe { GetPhysicallyInstalledSystemMemory(&mut kilobytes) } != 0;
        ok.then(|| kilobytes.saturating_mul(1024))
    }
    fn is_network_path(&self, path: &Path) -> bool {
        use std::path::{Component, Prefix};

        // UNC shares are always remote; mapped drives need the shell query.
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        match prefix.kind() {
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let root = [u16::from(letter), b'\\' as u16, 0];
                // SAFETY: `root` is a NUL-terminated drive-root path.
                unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
            }
            _ => false,
        }
    }
}

// The remaining services currently use the trait defaults: Windows opens files
// through `Open With` (std::process), offers no native picker (GPUI's prompt is
// used instead) and has no dock/shell integration to mirror.
impl OpenWithService for WindowsPlatform {}
impl DesktopShell for WindowsPlatform {}
impl Locale for WindowsPlatform {}
impl Shortcuts for WindowsPlatform {}
impl SettingsVisibility for WindowsPlatform {}

impl super::FileDialogs for WindowsPlatform {
    fn pick_image_files(
        &self,
        multiple: bool,
        directory: Option<&Path>,
    ) -> Option<oneshot::Receiver<Option<Vec<PathBuf>>>> {
        let directory = directory.map(Path::to_path_buf);
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let result = super::windows_dialogs::open_files(
                super::IMAGE_EXTENSIONS,
                multiple,
                directory.as_deref(),
            );
            let _ = sender.send(result);
        });
        Some(receiver)
    }

    fn pick_save_path(
        &self,
        directory: &Path,
        suggested_name: &str,
        extensions: &[&str],
    ) -> Option<oneshot::Receiver<Option<PathBuf>>> {
        let directory = directory.to_path_buf();
        let suggested_name = suggested_name.to_string();
        let extensions: Vec<String> = extensions
            .iter()
            .map(|extension| extension.to_string())
            .collect();
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
            let result =
                super::windows_dialogs::save_file(&directory, &suggested_name, &extensions);
            let _ = sender.send(result);
        });
        Some(receiver)
    }
}

impl PlatformLabels for WindowsPlatform {
    fn file_manager_name(&self) -> &'static str {
        "Explorer"
    }
    fn trash_name(&self) -> &'static str {
        "Recycle Bin"
    }
    fn move_to_trash_label(&self) -> &'static str {
        "Delete"
    }
    fn restore_label(&self) -> &'static str {
        "Undo Delete"
    }
}

impl AppPaths for WindowsPlatform {
    fn config_dir(&self) -> Option<PathBuf> {
        std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .map(PathBuf::from)
    }
}

/// Show a native message box.
///
/// Released GUI builds run without a console (`windows_subsystem = "windows"`),
/// so anything the CLI would otherwise print has to go through a dialog.
pub(crate) fn message_box(title: &str, text: &str) {
    use std::os::windows::ffi::OsStrExt as _;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            window: *mut core::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }

    const MB_ICONINFORMATION: u32 = 0x40;

    let wide = |value: &str| {
        std::ffi::OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let text = wide(text);
    let caption = wide(title);
    // SAFETY: both buffers are NUL-terminated and outlive the call.
    let _ = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONINFORMATION,
        )
    };
}
