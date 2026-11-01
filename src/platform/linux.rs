//! Linux/Unix implementation using the freedesktop Trash specification
//! (`trash` crate, which also handles mount points and restore) and xdg-open.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    AppPaths, DesktopShell, FileManager, Locale, OpenWithService, PlatformLabels,
    SettingsVisibility, Shortcuts,
};
use crate::errors::FileOpError;

pub(crate) static PLATFORM: LinuxPlatform = LinuxPlatform;

pub(crate) struct LinuxPlatform;

impl FileManager for LinuxPlatform {
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, FileOpError> {
        // `trash` follows the freedesktop spec (including per-mount trash
        // folders) and returns the original path we need for undo.
        trash::delete(path).map_err(|error| format!("could not move file to Trash: {error}"))?;
        Ok(path.to_path_buf())
    }
    fn restore_from_trash(
        &self,
        trash_path: &Path,
        original_path: &Path,
    ) -> Result<(), FileOpError> {
        let items = trash::os_limited::list()
            .map_err(|error| format!("could not list the Trash: {error}"))?;
        let matching: Vec<trash::TrashItem> = items
            .into_iter()
            .filter(|item| item.original_path() == original_path)
            .collect();
        if matching.is_empty() {
            return super::common::restore_from_trash(trash_path, original_path);
        }
        trash::os_limited::restore_all(matching).map_err(|error| {
            FileOpError::from(format!("could not restore file from Trash: {error}"))
        })
    }
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), FileOpError> {
        let target = path.parent().unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| FileOpError::from(format!("could not open folder: {error}")))
    }
    fn total_memory(&self) -> Option<u64> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
        let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kilobytes.saturating_mul(1024))
    }
    fn is_hidden(&self, path: &Path) -> bool {
        path.file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false)
    }
}

// Remaining services use the trait defaults: no native picker (GPUI's prompt is
// used instead), no desktop-shell integration, generic labels.
impl OpenWithService for LinuxPlatform {}
impl DesktopShell for LinuxPlatform {}
impl Locale for LinuxPlatform {}
impl Shortcuts for LinuxPlatform {}
impl PlatformLabels for LinuxPlatform {}
impl SettingsVisibility for LinuxPlatform {}
impl super::FileDialogs for LinuxPlatform {}

impl AppPaths for LinuxPlatform {
    fn config_dir(&self) -> Option<PathBuf> {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            Some(PathBuf::from(xdg))
        } else {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
        }
    }
}
