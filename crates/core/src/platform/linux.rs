//! Linux/Unix implementation using the freedesktop Trash specification
//! (`trash` crate, which also handles mount points and restore) and xdg-open.

use std::{
    ffi::OsStr,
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
        let Some(item) = super::common::newest_matching_trash_item(items, original_path) else {
            return super::common::restore_from_trash(trash_path, original_path);
        };
        trash::os_limited::restore_all(vec![item]).map_err(|error| {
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
    fn open_directory(&self, path: &Path) -> Result<(), FileOpError> {
        Command::new("xdg-open")
            .arg(path)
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
    /// Drop the physical pages of a dead frame buffer with
    /// `madvise(MADV_DONTNEED)`, the Linux counterpart of macOS'
    /// `MADV_FREE_REUSABLE`.
    ///
    /// Without it the pages of a freed 100–150 MB decoded frame stay charged to
    /// the process until glibc reuses that heap, so a slideshow or a long
    /// navigation session leaves RSS at gigabytes even though every frame and
    /// cache entry is gone (macOS and Windows hand those pages back on their
    /// own). The pages read back as zeros if the arena reuses them, which is
    /// fine: the buffer is dead and about to be freed.
    unsafe fn discard_buffer_pages(&self, ptr: *mut u8, len: usize) {
        if ptr.is_null() || len == 0 {
            return;
        }
        // SAFETY: `ptr`/`len` describe a live allocation the caller is about to
        // drop, and only whole pages inside it are advised, so the allocator's
        // chunk header (which sits before `ptr`) and any neighbouring chunk in
        // the boundary pages stay untouched.
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE).max(1) as usize;
            let start = ((ptr as usize) + page - 1) & !(page - 1);
            let end = (ptr as usize).saturating_add(len) & !(page - 1);
            if end <= start {
                return;
            }
            let result =
                libc::madvise(start as *mut libc::c_void, end - start, libc::MADV_DONTNEED);
            if result != 0 {
                crate::log_debug!(
                    "madvise(DONTNEED) on {:.1} MiB failed: {}",
                    (end - start) as f64 / 1_048_576.0,
                    std::io::Error::last_os_error()
                );
            }
        }
    }
    /// Hand glibc's free heap back to the kernel after large buffers die.
    /// `malloc_trim` walks every arena, so pages freed on decode worker threads
    /// are returned too. Non-glibc targets (musl) keep their own policy and
    /// expose no equivalent, hence the no-op there.
    fn release_free_heap(&self) {
        #[cfg(target_env = "gnu")]
        // SAFETY: `malloc_trim` only returns free pages to the OS; it is
        // glibc's documented entry point for exactly this.
        unsafe {
            libc::malloc_trim(0);
        }
    }

    fn is_hidden(&self, path: &Path) -> bool {
        path.file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false)
    }
    fn is_network_path(&self, path: &Path) -> bool {
        // `statfs` cannot distinguish several FUSE filesystems, so read the
        // mount table and use the filesystem type of the longest mount point.
        let Some(absolute) = super::mountinfo::normalized_absolute(path) else {
            return false;
        };
        let Some(mountinfo) = super::mountinfo::mount_table() else {
            return false;
        };
        super::mountinfo::network_mount_for(&absolute, mountinfo.as_ref())
    }
}

// Open With scans the XDG `.desktop` entries; the file pickers live in
// `FileDialogs` below (zenity/kdialog, GPUI's prompt when neither is
// installed). The other desktop-shell hooks keep the trait defaults: no system
// recents list, no represented-file, no window icons.
impl OpenWithService for LinuxPlatform {
    fn list_open_with_apps(&self, path: &Path, limit: Option<usize>) -> Vec<super::OpenWithApp> {
        super::linux_open_with::list_open_with_apps(path, limit)
    }

    fn open_with(&self, path: &Path, app: &Path) -> Result<(), FileOpError> {
        super::linux_open_with::open_with(path, app)
    }
}
/// Which display server this process is attached to.
///
/// Mirrors GPUI's own backend selection (`select_backend` in gpui's Linux
/// platform): Wayland as soon as `WAYLAND_DISPLAY` names a socket, X11 only
/// when it does not and `DISPLAY` is set, headless otherwise. The two have to
/// agree — GPUI decides from the same two variables whether a window exists at
/// all, and the per-backend behaviour below follows from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Session {
    Wayland,
    X11,
    Headless,
}

impl Session {
    fn current() -> Self {
        Self::from_env(
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
            std::env::var_os("DISPLAY").as_deref(),
        )
    }

    fn from_env(wayland: Option<&OsStr>, display: Option<&OsStr>) -> Self {
        let is_set = |value: Option<&OsStr>| value.is_some_and(|value| !value.is_empty());
        match (is_set(wayland), is_set(display)) {
            (true, _) => Self::Wayland,
            (false, true) => Self::X11,
            (false, false) => Self::Headless,
        }
    }

    fn supports_file_drag_out(self) -> bool {
        self == Self::Wayland
    }

    fn supports_always_on_top(self) -> bool {
        self == Self::X11
    }
}

impl DesktopShell for LinuxPlatform {
    /// Only the Wayland backend implements `start_external_drag`
    /// (`wl_data_source`). The X11 backend has no implementation, so offering a
    /// drag source there leaves the badge chasing the pointer while the drop
    /// does nothing — worse than hiding the gesture.
    fn supports_file_drag_out(&self) -> bool {
        Session::current().supports_file_drag_out()
    }

    /// Wayland has no always-on-top request; EWMH reaches X11 windows only, so
    /// this is a no-op whenever the process is not an X11 client.
    fn set_always_on_top(&self, _window_token: Option<usize>, on_top: bool) {
        if Session::current().supports_always_on_top() {
            x11_set_always_on_top(on_top);
        }
    }
}

/// Ask the window manager to keep the focused window above normal windows
/// (`_NET_WM_STATE_ABOVE`), the same request `wmctrl -r :ACTIVE: -b add,above`
/// sends. Our window is the active one when the button is clicked, so
/// `XGetInputFocus` names it.
///
/// `libX11` is resolved with `dlopen` instead of `#[link(name = "X11")]`:
/// linking it at build time makes every Linux build depend on the X11
/// development package (`libX11.so`), which a Wayland-only machine does not
/// have — that is exactly what used to break the link step. `libX11.so.6`
/// ships with every X server, so the symbols are looked up on demand.
fn x11_set_always_on_top(on_top: bool) {
    use std::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};

    /// `XClientMessageEvent`; `data` is the `long l[5]` arm of the union.
    #[repr(C)]
    struct XClientMessageEvent {
        kind: c_int,
        serial: c_ulong,
        send_event: c_int,
        display: *mut c_void,
        window: c_ulong,
        message_type: c_ulong,
        format: c_int,
        data: [c_long; 5],
    }

    type XOpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type XCloseDisplay = unsafe extern "C" fn(*mut c_void) -> c_int;
    type XDefaultRootWindow = unsafe extern "C" fn(*mut c_void) -> c_ulong;
    type XInternAtom = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong;
    type XGetInputFocus = unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int;
    type XSendEvent = unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_int,
        c_long,
        *mut XClientMessageEvent,
    ) -> c_int;
    type XFlush = unsafe extern "C" fn(*mut c_void) -> c_int;

    /// SAFETY: `T` has to be the signature of the symbol named by `name`; every
    /// call site below states the Xlib signature it expects.
    unsafe fn symbol<T: Copy>(library: *mut c_void, name: &CStr) -> Option<T> {
        // SAFETY: `library` is a live handle from `dlopen`.
        let symbol = unsafe { libc::dlsym(library, name.as_ptr()) };
        if symbol.is_null() {
            return None;
        }
        // SAFETY: `symbol` points at the function `name` describes, and `T` is
        // a pointer-sized function pointer type.
        Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&symbol) })
    }

    const CLIENT_MESSAGE: c_int = 33;
    const NET_WM_STATE_ADD: c_long = 1;
    const NET_WM_STATE_REMOVE: c_long = 0;
    const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
    const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;

    // SAFETY: a short-lived connection to the running X server. Every entry
    // point is checked for null before use, every pointer handed to Xlib comes
    // from XOpenDisplay/XGetInputFocus and stays valid until XCloseDisplay, and
    // the library handle outlives both.
    unsafe {
        let library = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW);
        if library.is_null() {
            return;
        }
        let (
            Some(open_display),
            Some(close_display),
            Some(root_window),
            Some(intern_atom),
            Some(get_input_focus),
            Some(send_event),
            Some(flush),
        ) = (
            symbol::<XOpenDisplay>(library, c"XOpenDisplay"),
            symbol::<XCloseDisplay>(library, c"XCloseDisplay"),
            symbol::<XDefaultRootWindow>(library, c"XDefaultRootWindow"),
            symbol::<XInternAtom>(library, c"XInternAtom"),
            symbol::<XGetInputFocus>(library, c"XGetInputFocus"),
            symbol::<XSendEvent>(library, c"XSendEvent"),
            symbol::<XFlush>(library, c"XFlush"),
        )
        else {
            libc::dlclose(library);
            return;
        };

        let display = open_display(std::ptr::null());
        if display.is_null() {
            libc::dlclose(library);
            return;
        }
        let mut window: c_ulong = 0;
        let mut revert_to: c_int = 0;
        get_input_focus(display, &mut window, &mut revert_to);
        if window != 0 {
            let wm_state = intern_atom(display, c"_NET_WM_STATE".as_ptr(), 0);
            let above = intern_atom(display, c"_NET_WM_STATE_ABOVE".as_ptr(), 0);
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
                        above as c_long,
                        0,
                        1, // source: application
                        0,
                    ],
                };
                send_event(
                    display,
                    root_window(display),
                    0,
                    SUBSTRUCTURE_NOTIFY_MASK | SUBSTRUCTURE_REDIRECT_MASK,
                    &mut event,
                );
                flush(display);
            }
        }
        close_display(display);
        libc::dlclose(library);
    }
}

impl Locale for LinuxPlatform {
    fn local_civil_from_unix(&self, seconds: i64) -> Option<(i32, u32, u32, u32, u32, u32)> {
        super::common::unix_local_civil(seconds)
    }
}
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
        config_dir_from(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        cache_dir_from(
            std::env::var_os("XDG_CACHE_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
    }

    fn downloads_dir(&self) -> Option<PathBuf> {
        let config = config_dir_from(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        );
        let home = std::env::var("HOME").ok();
        let configured = match (config.as_deref(), home.as_deref()) {
            (Some(config), Some(home)) => xdg_download_dir_in(config, home),
            _ => None,
        };
        configured.or_else(|| {
            home.map(|home| PathBuf::from(home).join("Downloads"))
                .filter(|dir| dir.is_dir())
        })
    }
}

fn config_dir_from(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    match xdg_config_home {
        Some(xdg) => Some(PathBuf::from(xdg)),
        None => home.map(|home| PathBuf::from(home).join(".config")),
    }
}

fn cache_dir_from(xdg_cache_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    match xdg_cache_home {
        Some(xdg) => Some(PathBuf::from(xdg)),
        None => home.map(|home| PathBuf::from(home).join(".cache")),
    }
}

/// `XDG_DOWNLOAD_DIR` from `<config>/user-dirs.dirs`, which is how desktop
/// environments record a relocated Downloads folder.
fn xdg_download_dir_in(config: &Path, home: &str) -> Option<PathBuf> {
    let contents = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
    download_dir_candidates(&contents, home)
        .into_iter()
        .find(|path| path.is_dir())
}

/// Every `XDG_DOWNLOAD_DIR` entry in declaration order; the caller picks the
/// first one that exists.
fn download_dir_candidates(contents: &str, home: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for line in contents.lines() {
        let Some(value) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        let path = match value.strip_prefix("$HOME") {
            Some(rest) => PathBuf::from(format!("{home}{rest}")),
            None => PathBuf::from(value),
        };
        candidates.push(path);
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::{
        LinuxPlatform, Session, cache_dir_from, config_dir_from, download_dir_candidates,
        xdg_download_dir_in,
    };
    use crate::platform::FileManager;
    use std::ffi::{OsStr, OsString};
    use std::path::PathBuf;
    use std::sync::Mutex;

    fn set(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }

    struct TempTree(PathBuf);

    impl TempTree {
        fn new(tag: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "picviewer-linux-{tag}-{}-{sequence}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct EnvGuard {
        name: &'static str,
        previous: Option<OsString>,
    }

    impl EnvGuard {
        fn set(name: &'static str, value: impl AsRef<OsStr>) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: callers hold XDG_ENV_LOCK for the whole test.
            unsafe { std::env::set_var(name, value) };
            Self { name, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => unsafe { std::env::set_var(self.name, value) },
                None => unsafe { std::env::remove_var(self.name) },
            }
        }
    }

    static XDG_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn wayland_wins_whenever_its_socket_is_named() {
        // XWayland exports `DISPLAY` too, so a Wayland session must not be
        // mistaken for an X11 one — this is the order GPUI's own backend
        // selection uses.
        assert_eq!(
            Session::from_env(set("wayland-0"), set(":0")),
            Session::Wayland
        );
        assert_eq!(Session::from_env(set("wayland-0"), None), Session::Wayland);
    }

    #[test]
    fn display_without_wayland_is_an_x11_session() {
        assert_eq!(Session::from_env(None, set(":0")), Session::X11);
        assert_eq!(Session::from_env(set(""), set(":0")), Session::X11);
    }

    #[test]
    fn neither_variable_is_headless() {
        assert_eq!(Session::from_env(None, None), Session::Headless);
        assert_eq!(Session::from_env(set(""), set("")), Session::Headless);
    }

    #[test]
    fn drag_out_is_offered_only_on_wayland() {
        assert!(Session::Wayland.supports_file_drag_out());
        assert!(!Session::X11.supports_file_drag_out());
        assert!(!Session::Headless.supports_file_drag_out());
    }

    #[test]
    fn always_on_top_is_offered_only_on_x11() {
        assert!(Session::X11.supports_always_on_top());
        assert!(!Session::Wayland.supports_always_on_top());
        assert!(!Session::Headless.supports_always_on_top());
    }

    #[test]
    fn config_and_cache_dirs_prefer_xdg_then_home() {
        assert_eq!(
            config_dir_from(set("/xdg/config"), set("/home/user")),
            Some(PathBuf::from("/xdg/config"))
        );
        assert_eq!(
            config_dir_from(None, set("/home/user")),
            Some(PathBuf::from("/home/user/.config"))
        );
        assert_eq!(config_dir_from(None, None), None);

        assert_eq!(
            cache_dir_from(set("/xdg/cache"), set("/home/user")),
            Some(PathBuf::from("/xdg/cache"))
        );
        assert_eq!(
            cache_dir_from(None, set("/home/user")),
            Some(PathBuf::from("/home/user/.cache"))
        );
        assert_eq!(cache_dir_from(None, None), None);
    }

    #[test]
    fn download_dir_candidates_expand_home_and_ignore_other_keys() {
        let contents = "# comment\nXDG_DESKTOP_DIR=\"$HOME/桌面\"\nXDG_DOWNLOAD_DIR=\"$HOME/下载\"\nXDG_DOWNLOAD_DIR=\"/mnt/data/dl\"\n";
        assert_eq!(
            download_dir_candidates(contents, "/home/user"),
            vec![
                PathBuf::from("/home/user/下载"),
                PathBuf::from("/mnt/data/dl"),
            ]
        );
        assert!(
            download_dir_candidates("XDG_DESKTOP_DIR=\"$HOME/Desktop\"\n", "/home/user").is_empty()
        );
    }

    #[test]
    fn xdg_download_dir_skips_missing_entries_and_falls_back_to_next() {
        let temp = TempTree::new("downloads");
        let config = temp.join("config");
        let existing = temp.join("actual-downloads");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(&existing).unwrap();
        let missing = temp.join("gone");
        std::fs::write(
            config.join("user-dirs.dirs"),
            format!(
                "XDG_DOWNLOAD_DIR=\"{}\"\nXDG_DOWNLOAD_DIR=\"{}\"\n",
                missing.display(),
                existing.display()
            ),
        )
        .unwrap();

        assert_eq!(xdg_download_dir_in(&config, "/home/user"), Some(existing));
        assert_eq!(
            xdg_download_dir_in(&temp.join("no-config"), "/home/user"),
            None
        );
    }

    #[test]
    fn trash_round_trip_uses_the_isolated_xdg_data_home() {
        let _lock = XDG_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = TempTree::new("trash");
        let data_home = temp.join("data");
        let work = temp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let _env = EnvGuard::set("XDG_DATA_HOME", &data_home);

        let photo = work.join("photo.png");
        std::fs::write(&photo, b"trash round trip").unwrap();
        let platform = LinuxPlatform;

        let original = platform
            .move_to_trash(&photo)
            .expect("the file should move to the isolated Trash");
        assert_eq!(original, photo);
        assert!(
            !photo.exists(),
            "the original path must be empty after trashing"
        );
        let trash = data_home.join("Trash");
        assert!(
            trash.join("files").is_dir() && trash.join("info").is_dir(),
            "the freedesktop Trash folders must live under XDG_DATA_HOME"
        );

        platform
            .restore_from_trash(&photo, &photo)
            .expect("the trashed file should restore to its original path");
        assert!(photo.exists(), "restore must recreate the original file");
        assert_eq!(std::fs::read(&photo).unwrap(), b"trash round trip");
        let payload: Vec<_> = std::fs::read_dir(trash.join("files"))
            .unwrap()
            .flatten()
            .collect();
        let infos: Vec<_> = std::fs::read_dir(trash.join("info"))
            .unwrap()
            .flatten()
            .collect();
        assert!(
            payload.is_empty() && infos.is_empty(),
            "restore must clear both Trash folders"
        );
    }

    #[test]
    fn restore_picks_the_newest_duplicate_in_the_trash() {
        let _lock = XDG_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = TempTree::new("trash-twins");
        let data_home = temp.join("data");
        let work = temp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let _env = EnvGuard::set("XDG_DATA_HOME", &data_home);

        let photo = work.join("photo.png");
        let platform = LinuxPlatform;
        std::fs::write(&photo, b"older copy").unwrap();
        platform.move_to_trash(&photo).unwrap();
        std::fs::write(&photo, b"newer copy").unwrap();
        platform.move_to_trash(&photo).unwrap();

        platform
            .restore_from_trash(&photo, &photo)
            .expect("twins must not block restoring the newest copy");
        assert_eq!(std::fs::read(&photo).unwrap(), b"newer copy");
        let remaining: Vec<_> = std::fs::read_dir(data_home.join("Trash").join("files"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(
            remaining.len(),
            1,
            "the older twin should stay in the Trash"
        );
    }
}
