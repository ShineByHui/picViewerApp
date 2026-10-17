//! Cross-platform services used by the viewer.
//!
//! UI and viewer code should call this module instead of branching on
//! `cfg(target_os)` for filesystem/desktop integration. macOS is the reference
//! implementation; Windows/Linux provide the same interface with native or
//! best-effort implementations so the rest of the application stays portable.

mod common;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

pub use common::fallback_natural_cmp;

/// Operating-system services that differ between desktop platforms.
pub trait Platform: Send + Sync {
    /// Move a file to the system trash and return its resulting path, which is
    /// needed to undo the deletion.
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, String>;

    /// Permanently delete a file.
    fn delete_permanently(&self, path: &Path) -> Result<(), String> {
        common::delete_permanently(path)
    }

    /// Restore a previously trashed file.
    fn restore_from_trash(&self, trash_path: &Path, original_path: &Path) -> Result<(), String> {
        common::restore_from_trash(trash_path, original_path)
    }

    /// Reveal/open the containing folder for a file.
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), String>;

    /// True for dotfiles and files marked hidden by the platform.
    fn is_hidden(&self, path: &Path) -> bool;

    /// Locale-aware natural name ordering used by the folder model.
    fn compare_names(&self, left: &str, right: &str) -> Ordering {
        fallback_natural_cmp(left, right)
    }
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
    fn dotfiles_are_hidden() {
        let platform = current();
        assert!(platform.is_hidden(Path::new("/tmp/.hidden.png")));
        assert!(!platform.is_hidden(Path::new("/tmp/visible.png")));
    }
}
