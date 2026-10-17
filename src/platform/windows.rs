//! Windows implementation.
//!
//! Trash support is intentionally left as an explicit error until the Recycle
//! Bin implementation is added; the rest of the application already talks to
//! this trait, so no UI code needs to change when it lands.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use super::Platform;

pub(crate) static PLATFORM: WindowsPlatform = WindowsPlatform;

pub(crate) struct WindowsPlatform;

impl Platform for WindowsPlatform {
    fn move_to_trash(&self, _path: &Path) -> Result<PathBuf, String> {
        Err("moving files to the Recycle Bin is not implemented yet".to_string())
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), String> {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not reveal file in Explorer: {error}"))
    }

    fn is_hidden(&self, path: &Path) -> bool {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

        let name_hidden = path
            .file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false);
        name_hidden
            || std::fs::metadata(path)
                .map(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
                .unwrap_or(false)
    }
}
