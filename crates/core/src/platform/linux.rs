//! Linux/Unix implementation using the freedesktop Trash specification
//! (`trash` crate, which also handles mount points and restore) and xdg-open.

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
    fn process_resident_bytes(&self) -> Option<u64> {
        let text = std::fs::read_to_string("/proc/self/status").ok()?;
        let line = text.lines().find(|line| line.starts_with("VmRSS:"))?;
        let kilobytes: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kilobytes.saturating_mul(1024))
    }
    fn is_hidden(&self, path: &Path) -> bool {
        path.file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false)
    }
    fn is_network_path(&self, path: &Path) -> bool {
        // `statfs` cannot distinguish several FUSE filesystems, so read the
        // mount table and use the filesystem type of the longest mount point.
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            match std::env::current_dir() {
                Ok(dir) => dir.join(path),
                Err(_) => return false,
            }
        };
        let Ok(mountinfo) = std::fs::read_to_string("/proc/self/mountinfo") else {
            return false;
        };
        super::mountinfo::network_mount_for(&absolute, &mountinfo)
    }
}

// Remaining services use the trait defaults: no native picker (GPUI's prompt is
// used instead), no desktop-shell integration, generic labels.
impl OpenWithService for LinuxPlatform {
    fn list_open_with_apps(&self, path: &Path, limit: Option<usize>) -> Vec<super::OpenWithApp> {
        super::linux_open_with::list_open_with_apps(path, limit)
    }

    fn open_with(&self, path: &Path, app: &Path) -> Result<(), FileOpError> {
        super::linux_open_with::open_with(path, app)
    }
}
impl DesktopShell for LinuxPlatform {
    /// The Wayland backend implements `start_external_drag` with
    /// `wl_data_source`. The X11 backend has no implementation, but it is not
    /// compiled in either (`x11` is disabled on `gpui-kit`), so an X11 session
    /// gets no window at all rather than a broken drag.
    fn supports_file_drag_out(&self) -> bool {
        true
    }
    fn set_always_on_top(&self, _window_token: Option<usize>, on_top: bool) {
        // Wayland has no portable always-on-top protocol; the EWMH request
        // below only applies to X11 sessions.
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty()) {
            return;
        }
        x11_set_always_on_top(on_top);
    }
}

/// Ask the window manager to keep the focused window above normal windows
/// (`_NET_WM_STATE_ABOVE`), the same request `wmctrl -r :ACTIVE: -b add,above`
/// sends. The caller runs while our window is active, so `XGetInputFocus`
/// names it.
fn x11_set_always_on_top(on_top: bool) {
    use std::ffi::c_void;

    #[link(name = "X11")]
    unsafe extern "C" {
        fn XOpenDisplay(name: *const i8) -> *mut c_void;
        fn XCloseDisplay(display: *mut c_void) -> i32;
        fn XDefaultRootWindow(display: *mut c_void) -> u64;
        fn XInternAtom(display: *mut c_void, name: *const i8, only_if_exists: i32) -> u64;
        fn XGetInputFocus(
            display: *mut c_void,
            focus_return: *mut u64,
            revert_to_return: *mut i32,
        ) -> i32;
        fn XSendEvent(
            display: *mut c_void,
            window: u64,
            propagate: i32,
            event_mask: i64,
            event: *mut XClientMessageEvent,
        ) -> i32;
        fn XFlush(display: *mut c_void) -> i32;
    }

    /// `XClientMessageEvent`; `data` is the `long l[5]` arm of the union.
    #[repr(C)]
    struct XClientMessageEvent {
        kind: i32,
        serial: u64,
        send_event: i32,
        display: *mut c_void,
        window: u64,
        message_type: u64,
        format: i32,
        data: [i64; 5],
    }

    const CLIENT_MESSAGE: i32 = 33;
    const NET_WM_STATE_ADD: i64 = 1;
    const NET_WM_STATE_REMOVE: i64 = 0;
    const SUBSTRUCTURE_NOTIFY_MASK: i64 = 1 << 19;
    const SUBSTRUCTURE_REDIRECT_MASK: i64 = 1 << 20;

    // SAFETY: a short-lived connection to the running X server; every pointer
    // comes from XOpenDisplay/XGetInputFocus and stays valid until XCloseDisplay.
    unsafe {
        let display = XOpenDisplay(std::ptr::null());
        if display.is_null() {
            return;
        }
        let mut window: u64 = 0;
        let mut revert_to: i32 = 0;
        XGetInputFocus(display, &mut window, &mut revert_to);
        if window != 0 {
            let wm_state = XInternAtom(display, c"_NET_WM_STATE".as_ptr(), 0);
            let above = XInternAtom(display, c"_NET_WM_STATE_ABOVE".as_ptr(), 0);
            if wm_state != 0 && above != 0 {
                let mut event = XClientMessageEvent {
                    kind: CLIENT_MESSAGE,
                    serial: 0,
                    send_event: 1,
                    display,
                    window,
                    message_type: wm_state,
                    format: 32,
                    data: [
                        if on_top {
                            NET_WM_STATE_ADD
                        } else {
                            NET_WM_STATE_REMOVE
                        },
                        above as i64,
                        0,
                        1, // source: application
                        0,
                    ],
                };
                XSendEvent(
                    display,
                    XDefaultRootWindow(display),
                    0,
                    SUBSTRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_REDIRECT_MASK,
                    &mut event,
                );
                XFlush(display);
            }
        }
        XCloseDisplay(display);
    }
}
impl Locale for LinuxPlatform {}
impl Shortcuts for LinuxPlatform {}
impl PlatformLabels for LinuxPlatform {}
impl SettingsVisibility for LinuxPlatform {}

impl super::FileDialogs for LinuxPlatform {
    fn pick_image_files(
        &self,
        multiple: bool,
        directory: Option<&Path>,
    ) -> Option<oneshot::Receiver<Option<Vec<PathBuf>>>> {
        if !super::linux_dialogs::is_available() {
            return None;
        }
        let directory = directory.map(Path::to_path_buf);
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let result = super::linux_dialogs::open_files(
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
        if !super::linux_dialogs::is_available() {
            return None;
        }
        let directory = directory.to_path_buf();
        let suggested_name = suggested_name.to_string();
        let extensions: Vec<String> = extensions
            .iter()
            .map(|extension| extension.to_string())
            .collect();
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
            let result = super::linux_dialogs::save_file(&directory, &suggested_name, &extensions);
            let _ = sender.send(result);
        });
        Some(receiver)
    }
}

impl AppPaths for LinuxPlatform {
    fn config_dir(&self) -> Option<PathBuf> {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            Some(PathBuf::from(xdg))
        } else {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
        }
    }

    fn downloads_dir(&self) -> Option<PathBuf> {
        xdg_download_dir().or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join("Downloads"))
                .filter(|dir| dir.is_dir())
        })
    }
}

/// `XDG_DOWNLOAD_DIR` from `~/.config/user-dirs.dirs`, which is how desktop
/// environments record a relocated Downloads folder.
fn xdg_download_dir() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    let contents = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
    let home = std::env::var("HOME").ok()?;
    for line in contents.lines() {
        let Some(value) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => PathBuf::from(format!("{home}{rest}")),
            None => PathBuf::from(value),
        };
        if path.is_dir() {
            return Some(path);
        }
    }
    None
}
