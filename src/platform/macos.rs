//! macOS implementation, using AppKit/CoreFoundation where the platform has
//! no portable equivalent.

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
    process::Command,
};

use super::Platform;

pub(crate) static PLATFORM: MacPlatform = MacPlatform;

pub(crate) struct MacPlatform;

impl Platform for MacPlatform {
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, String> {
        use objc2::rc::autoreleasepool;
        use objc2_foundation::{NSFileManager, NSString, NSURL};

        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let mut resulting: Option<objc2::rc::Retained<NSURL>> = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting))
            .map_err(|error| unsafe {
                autoreleasepool(|pool| {
                    format!(
                        "could not move file to Trash: {}",
                        error.localizedDescription().to_str(pool)
                    )
                })
            })?;

        let resulting = resulting.ok_or_else(|| "Trash returned no resulting path".to_string())?;
        let ns_result = resulting
            .path()
            .ok_or_else(|| "Trash returned a non-file URL".to_string())?;
        let path = unsafe { autoreleasepool(|pool| ns_result.to_str(pool).to_owned()) };
        Ok(PathBuf::from(path))
    }

    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), String> {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not reveal file in Finder: {error}"))
    }

    fn is_hidden(&self, path: &Path) -> bool {
        use std::os::macos::fs::MetadataExt;
        const UF_HIDDEN: u32 = 0x8000;

        let name_hidden = path
            .file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false);
        name_hidden
            || std::fs::metadata(path)
                .map(|metadata| metadata.st_flags() & UF_HIDDEN != 0)
                .unwrap_or(false)
    }

    fn file_manager_name(&self) -> &'static str {
        "Finder"
    }

    fn primary_modifier(&self) -> &'static str {
        "cmd"
    }

    fn primary_modifier_label(&self) -> &'static str {
        "⌘"
    }

    fn uses_shortcut_symbols(&self) -> bool {
        true
    }

    fn default_shortcut(&self, value: &str) -> String {
        value.to_string()
    }

    fn config_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    }

    fn show_menu_bar_setting(&self) -> bool {
        false
    }

    fn show_hide_titlebar_setting(&self) -> bool {
        true
    }

    fn show_quit_on_last_window_setting(&self) -> bool {
        true
    }

    fn compare_names(&self, left: &str, right: &str) -> Ordering {
        use core_foundation_sys::{
            base::{CFRelease, kCFAllocatorDefault},
            string::{
                CFStringCompare, CFStringCreateWithBytes, kCFCompareLocalized,
                kCFCompareNumerically, kCFStringEncodingUTF8,
            },
        };

        if left.is_empty() || right.is_empty() {
            return super::fallback_natural_cmp(left, right);
        }

        unsafe {
            let left_string = CFStringCreateWithBytes(
                kCFAllocatorDefault,
                left.as_ptr(),
                left.len() as isize,
                kCFStringEncodingUTF8,
                0,
            );
            let right_string = CFStringCreateWithBytes(
                kCFAllocatorDefault,
                right.as_ptr(),
                right.len() as isize,
                kCFStringEncodingUTF8,
                0,
            );
            if left_string.is_null() || right_string.is_null() {
                if !left_string.is_null() {
                    CFRelease(left_string as _);
                }
                if !right_string.is_null() {
                    CFRelease(right_string as _);
                }
                return super::fallback_natural_cmp(left, right);
            }

            let result = CFStringCompare(
                left_string,
                right_string,
                kCFCompareLocalized | kCFCompareNumerically,
            );
            CFRelease(left_string as _);
            CFRelease(right_string as _);
            result.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "moves a real temporary file through the macOS Trash"]
    fn trash_round_trip() {
        let dir = std::env::temp_dir().join(format!("picviewer-trash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("probe.png");
        std::fs::write(&original, b"probe").unwrap();

        let trash_path = PLATFORM.move_to_trash(&original).unwrap();
        assert!(trash_path.exists());
        assert!(!original.exists());
        PLATFORM.restore_from_trash(&trash_path, &original).unwrap();
        assert!(original.exists());

        let _ = std::fs::remove_file(original);
        let _ = std::fs::remove_dir(dir);
    }
}
