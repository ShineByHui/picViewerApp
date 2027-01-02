//! macOS implementation, using AppKit/CoreFoundation where the platform has
//! no portable equivalent.

use std::{
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use super::{
    AppPaths, DesktopShell, FileDialogs, FileManager, IMAGE_EXTENSIONS, Locale, OpenWithApp,
    OpenWithService, PlatformLabels, SettingsVisibility, Shortcuts, SortName, TitlebarDoubleClick,
};
use crate::errors::FileOpError;

pub(crate) static PLATFORM: MacPlatform = MacPlatform;
/// Open-with lists keyed by lowercase file extension. LaunchServices lookups
/// are a few milliseconds each, and the File menu is rebuilt on every image.
/// Entries expire so changing the default handler is picked up without a
/// restart.
type OpenWithCache = HashMap<String, (Instant, Vec<OpenWithApp>)>;
type AppIcon = (u32, u32, Vec<u8>);
static APP_ICON_CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<AppIcon>>>> = OnceLock::new();
static OPEN_WITH_CACHE: OnceLock<Mutex<OpenWithCache>> = OnceLock::new();
const OPEN_WITH_CACHE_TTL: Duration = Duration::from_secs(30);

pub(crate) struct MacPlatform;

impl FileManager for MacPlatform {
    fn move_to_trash(&self, path: &Path) -> Result<PathBuf, FileOpError> {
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
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), FileOpError> {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| FileOpError::from(format!("could not reveal file in Finder: {error}")))
    }
    fn open_directory(&self, path: &Path) -> Result<(), FileOpError> {
        Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| FileOpError::from(format!("could not open folder in Finder: {error}")))
    }

    fn set_file_times(
        &self,
        path: &Path,
        accessed: Option<SystemTime>,
        modified: SystemTime,
        created: Option<SystemTime>,
    ) -> Result<(), FileOpError> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        fn timespec(time: SystemTime) -> libc::timespec {
            let (seconds, nanos) = match time.duration_since(UNIX_EPOCH) {
                Ok(duration) => (duration.as_secs(), duration.subsec_nanos()),
                Err(error) => {
                    let duration = error.duration();
                    let secs = duration.as_secs();
                    let nanos = duration.subsec_nanos();
                    if nanos == 0 {
                        (0u64.wrapping_sub(secs), 0)
                    } else {
                        (0u64.wrapping_sub(secs + 1), 1_000_000_000 - nanos)
                    }
                }
            };
            libc::timespec {
                tv_sec: seconds as libc::time_t,
                tv_nsec: nanos as libc::c_long,
            }
        }

        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| FileOpError::from("path contains a NUL byte".to_string()))?;
        let mut list = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_MODTIME
                | if created.is_some() {
                    libc::ATTR_CMN_CRTIME
                } else {
                    0
                }
                | if accessed.is_some() {
                    libc::ATTR_CMN_ACCTIME
                } else {
                    0
                },
            volattr: 0,
            dirattr: 0,
            fileattr: 0,
            forkattr: 0,
        };
        // Attribute values follow the bit order of `commonattr`: creation
        // time (0x200), modification time (0x400), access time (0x1000).
        let mut values: Vec<libc::timespec> = Vec::with_capacity(3);
        if let Some(created) = created {
            values.push(timespec(created));
        }
        values.push(timespec(modified));
        if let Some(accessed) = accessed {
            values.push(timespec(accessed));
        }
        // SAFETY: `c_path` is NUL-terminated; `list` and `values` stay alive
        // for the call and the buffer layout matches the `commonattr` bits.
        let result = unsafe {
            libc::setattrlist(
                c_path.as_ptr(),
                std::ptr::addr_of_mut!(list).cast(),
                values.as_mut_ptr().cast(),
                std::mem::size_of_val(values.as_slice()),
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(FileOpError::from(format!(
                "could not set times on {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            )))
        }
    }
    fn is_hidden(&self, path: &Path) -> bool {
        self.is_hidden_with_metadata(path, std::fs::metadata(path).ok().as_ref())
    }
    fn is_hidden_with_metadata(&self, path: &Path, metadata: Option<&std::fs::Metadata>) -> bool {
        use std::os::macos::fs::MetadataExt;
        const UF_HIDDEN: u32 = 0x8000;

        let name_hidden = path
            .file_name()
            .map(|name| name.to_string_lossy().starts_with('.'))
            .unwrap_or(false);
        name_hidden || metadata.is_some_and(|metadata| metadata.st_flags() & UF_HIDDEN != 0)
    }
    fn hidden_needs_metadata(&self) -> bool {
        true
    }
    fn total_memory(&self) -> Option<u64> {
        use objc2_foundation::NSProcessInfo;
        Some(NSProcessInfo::processInfo().physicalMemory())
    }
    fn process_resident_bytes(&self) -> Option<u64> {
        #[repr(C)]
        struct MachTaskBasicInfo {
            virtual_size: u64,
            resident_size: u64,
            resident_size_max: u64,
            user_time: [u32; 2],
            system_time: [u32; 2],
            policy: i32,
            suspend_count: i32,
        }
        unsafe extern "C" {
            static mach_task_self_: u32;
            fn task_info(
                target_task: u32,
                flavor: u32,
                info: *mut MachTaskBasicInfo,
                count: *mut u32,
            ) -> i32;
        }
        const MACH_TASK_BASIC_INFO: u32 = 20;
        // SAFETY: zeroed is valid for this plain-data struct.
        let mut info: MachTaskBasicInfo = unsafe { std::mem::zeroed() };
        let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / 4) as u32;
        // SAFETY: mach_task_self_ is the current task port; `info` is valid for
        // `count` natural_t words and task_info writes only within the struct.
        let ok =
            unsafe { task_info(mach_task_self_, MACH_TASK_BASIC_INFO, &mut info, &mut count) } == 0;
        ok.then_some(info.resident_size)
    }
    unsafe fn discard_buffer_pages(&self, ptr: *mut u8, len: usize) {
        if ptr.is_null() || len == 0 {
            return;
        }
        const MADV_FREE_REUSABLE: i32 = 7;
        unsafe extern "C" {
            fn getpagesize() -> i32;
            fn madvise(addr: *mut std::ffi::c_void, len: usize, advice: i32) -> i32;
        }
        let page = unsafe { getpagesize() }.max(1) as usize;
        let start = ((ptr as usize) + page - 1) & !(page - 1);
        let end = (ptr as usize).saturating_add(len) & !(page - 1);
        if end <= start {
            return;
        }
        // SAFETY: the caller guarantees the buffer is live and never read
        // again; only pages fully inside it are advised.
        let _ = unsafe {
            madvise(
                start as *mut std::ffi::c_void,
                end - start,
                MADV_FREE_REUSABLE,
            )
        };
    }
    fn folder_access_hint(&self) -> Option<&'static str> {
        Some(
            "If this is a network or external volume, allow picViewerApp to access it in System Settings > Privacy & Security > Files and Folders.",
        )
    }
    fn crash_reports_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Logs/DiagnosticReports"))
    }

    fn is_network_path(&self, path: &Path) -> bool {
        // `getfsstat(MNT_NOWAIT)` reads the kernel's cached mount table, so a
        // sleeping or unreachable share can neither block the caller nor make
        // the lookup fail (an NSURL volume query returned false on error,
        // hiding the network guidance exactly when the share was gone).
        let Some(absolute) = super::mountinfo::normalized_absolute(path) else {
            return false;
        };
        // SAFETY: a null buffer with size 0 asks for the entry count only.
        let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if count <= 0 {
            return false;
        }
        let count = count as usize;
        let mut mounts: Vec<libc::statfs> = Vec::with_capacity(count);
        mounts.resize_with(count, || unsafe {
            // SAFETY: `libc::statfs` is a plain-data C struct, so all-zero bytes
            // are a valid initial value.
            std::mem::zeroed::<libc::statfs>()
        });
        let Some(size) = mounts
            .len()
            .checked_mul(std::mem::size_of::<libc::statfs>())
            .and_then(|bytes| i32::try_from(bytes).ok())
        else {
            return false;
        };
        // SAFETY: `mounts` is writable for `size` bytes and suitably aligned;
        // getfsstat fills at most `count` entries.
        let filled = unsafe { libc::getfsstat(mounts.as_mut_ptr(), size, libc::MNT_NOWAIT) };
        if filled <= 0 {
            return false;
        }
        let filled = (filled as usize).min(mounts.len());
        let entries = mounts[..filled].iter().filter_map(|fs| {
            let mount_point = macos_c_field(&fs.f_mntonname);
            let fs_type = macos_c_field(&fs.f_fstypename);
            (!mount_point.is_empty() && !fs_type.is_empty())
                .then(|| (PathBuf::from(mount_point), fs_type))
        });
        super::mountinfo::mount_is_network(&absolute, entries)
    }
}

/// Decode a NUL-terminated `statfs` name field (mount point or filesystem
/// type) into a string.
fn macos_c_field(field: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = field
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl OpenWithService for MacPlatform {
    fn list_open_with_apps(&self, path: &Path, limit: Option<usize>) -> Vec<OpenWithApp> {
        let key = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .unwrap_or_default();
        let cache = OPEN_WITH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(cache) = cache.lock()
            && let Some((cached_at, apps)) = cache.get(&key)
            && cached_at.elapsed() < OPEN_WITH_CACHE_TTL
        {
            return match limit {
                Some(limit) => apps.iter().take(limit).cloned().collect(),
                None => apps.clone(),
            };
        }
        let apps = launch_services_apps(path).unwrap_or_else(scan_app_folders);
        if let Ok(mut cache) = cache.lock() {
            cache.insert(key, (Instant::now(), apps.clone()));
        }
        match limit {
            Some(limit) => apps.into_iter().take(limit).collect(),
            None => apps,
        }
    }
    fn app_icon_rgba(&self, app: &Path) -> Option<AppIcon> {
        cached_file_icon(app)
    }
    fn file_icon_rgba(&self, path: &Path) -> Option<AppIcon> {
        cached_file_icon(path)
    }
    fn set_recent_menu_icons(&self, submenu_title: &str, paths: &[String]) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSWorkspace};
        use objc2_foundation::{NSSize, NSString};

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(main_menu) = app.mainMenu() else {
            return;
        };
        let title = NSString::from_str(submenu_title);
        let Some(submenu) = find_submenu(&main_menu, &title) else {
            return;
        };
        let workspace = NSWorkspace::sharedWorkspace();
        for (index, path) in paths.iter().enumerate() {
            let Some(item) = submenu.itemAtIndex(index as _) else {
                break;
            };
            if item.isSeparatorItem() {
                continue;
            }
            let image = workspace.iconForFile(&NSString::from_str(path));
            image.setSize(NSSize::new(16.0, 16.0));
            item.setImage(Some(&image));
        }
    }
    fn open_with(&self, path: &Path, app: &Path) -> Result<(), FileOpError> {
        std::process::Command::new("open")
            .arg("-a")
            .arg(app)
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                FileOpError::from(format!("could not open {}: {error}", app.display()))
            })
    }
}

/// Depth-first search for the submenu attached to the item titled `title`.
fn find_submenu(
    menu: &objc2_app_kit::NSMenu,
    title: &objc2_foundation::NSString,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSMenu>> {
    for item in menu.itemArray().iter() {
        if let Some(submenu) = item.submenu() {
            if item.title().isEqualToString(title) {
                return Some(submenu);
            }
            if let Some(found) = find_submenu(&submenu, title) {
                return Some(found);
            }
        }
    }
    None
}

fn extension_array(
    extensions: &[&str],
) -> objc2::rc::Retained<objc2_foundation::NSArray<objc2_foundation::NSString>> {
    use objc2_foundation::{NSArray, NSString};

    let strings: Vec<objc2::rc::Retained<NSString>> = extensions
        .iter()
        .map(|extension| NSString::from_str(extension))
        .collect();
    NSArray::from_retained_slice(&strings)
}

impl FileDialogs for MacPlatform {
    fn pick_image_files(
        &self,
        multiple: bool,
        directory: Option<&Path>,
    ) -> Option<futures::channel::oneshot::Receiver<Option<Vec<PathBuf>>>> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
        use objc2_foundation::{NSString, NSURL};

        let mtm = MainThreadMarker::new()?;
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(multiple);
        if let Some(directory) = directory {
            let path = NSString::from_str(&directory.to_string_lossy());
            panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&path)));
        }
        let types = extension_array(IMAGE_EXTENSIONS);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));

        let (sender, receiver) = futures::channel::oneshot::channel();
        let sender = std::sync::Arc::new(std::sync::Mutex::new(Some(sender)));
        let panel_for_handler = panel.clone();
        // AppKit retains the block; returning immediately avoids re-entering
        // GPUI's borrowed App while the panel's event loop runs. `RcBlock`
        // wants an `Fn`, so the one-shot sender goes through a slot.
        let handler = block2::RcBlock::new(move |response: isize| {
            let selection = if response == NSModalResponseOK {
                let paths: Vec<PathBuf> = panel_for_handler
                    .URLs()
                    .iter()
                    .filter_map(|url| url_to_path(&url))
                    .collect();
                (!paths.is_empty()).then_some(paths)
            } else {
                None
            };
            if let Some(sender) = sender.lock().ok().and_then(|mut slot| slot.take()) {
                let _ = sender.send(selection);
            }
        });
        panel.beginWithCompletionHandler(&handler);
        Some(receiver)
    }

    fn pick_save_path(
        &self,
        directory: &Path,
        suggested_name: &str,
        extensions: &[&str],
    ) -> Option<futures::channel::oneshot::Receiver<Option<PathBuf>>> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSModalResponseOK, NSSavePanel};
        use objc2_foundation::{NSString, NSURL};

        let mtm = MainThreadMarker::new()?;
        let panel = NSSavePanel::savePanel(mtm);
        let name = NSString::from_str(suggested_name);
        panel.setNameFieldStringValue(&name);
        let dir = NSString::from_str(&directory.to_string_lossy());
        panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&dir)));
        let types = extension_array(extensions);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));

        let (sender, receiver) = futures::channel::oneshot::channel();
        let sender = std::sync::Arc::new(std::sync::Mutex::new(Some(sender)));
        let panel_for_handler = panel.clone();
        let handler = block2::RcBlock::new(move |response: isize| {
            let selection = if response == NSModalResponseOK {
                panel_for_handler.URL().and_then(|url| url_to_path(&url))
            } else {
                None
            };
            if let Some(sender) = sender.lock().ok().and_then(|mut slot| slot.take()) {
                let _ = sender.send(selection);
            }
        });
        panel.beginWithCompletionHandler(&handler);
        Some(receiver)
    }
}

impl DesktopShell for MacPlatform {
    /// AppKit drags files to the Finder, Mail and other applications.
    fn supports_file_drag_out(&self) -> bool {
        true
    }
    fn note_recent_document(&self, path: &Path) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSDocumentController;
        use objc2_foundation::{NSString, NSURL};

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let controller = NSDocumentController::sharedDocumentController(mtm);
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        controller.noteNewRecentDocumentURL(&url);
    }
    fn clear_recent_documents(&self) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSDocumentController;

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let controller = NSDocumentController::sharedDocumentController(mtm);
        // SAFETY: nil is the documented way to invoke this action programmatically.
        unsafe { controller.clearRecentDocuments(None) };
    }
    fn set_represented_file(&self, path: Option<&Path>) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSApplication;
        use objc2_foundation::{NSString, NSURL};

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(window) = app.mainWindow().or_else(|| app.keyWindow()) else {
            return;
        };
        match path {
            Some(path) => {
                let ns_path = NSString::from_str(&path.to_string_lossy());
                window.setRepresentedURL(Some(&NSURL::fileURLWithPath(&ns_path)));
                window.setRepresentedFilename(&ns_path);
            }
            None => {
                window.setRepresentedURL(None);
                window.setRepresentedFilename(&NSString::from_str(crate::consts::APP_DISPLAY_NAME));
            }
        }
    }
    fn set_always_on_top(&self, window_token: Option<usize>, on_top: bool) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSApplication;

        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let window = window_token
            .and_then(|token| unsafe { ns_window_from_view(token) })
            .or_else(|| {
                let app = NSApplication::sharedApplication(mtm);
                app.mainWindow().or_else(|| app.keyWindow())
            });
        let Some(window) = window else {
            return;
        };
        // NSFloatingWindowLevel keeps the window above normal windows;
        // NSNormalWindowLevel restores the default stacking.
        window.setLevel(if on_top { 3 } else { 0 });
        // A floating window still leaves its Space when the user switches and
        // stays hidden behind another app's full-screen space unless it opts
        // into both. Remove exactly these flags again when the pin is released.
        let behavior = pinned_collection_behavior(window.collectionBehavior(), on_top);
        window.setCollectionBehavior(behavior);
    }
    fn titlebar_double_click(&self) -> TitlebarDoubleClick {
        use objc2_foundation::{NSString, NSUserDefaults};

        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str("AppleActionOnDoubleClick");
        let value = defaults.stringForKey(&key);
        titlebar_double_click_from(value.as_deref().map(|value| value.to_string()).as_deref())
    }
    fn prefers_opaque_surfaces(&self) -> bool {
        use objc2_app_kit::NSWorkspace;

        let workspace = NSWorkspace::sharedWorkspace();
        workspace.accessibilityDisplayShouldReduceTransparency()
            || workspace.accessibilityDisplayShouldIncreaseContrast()
    }
}

/// Map the `AppleActionOnDoubleClick` preference to a title bar action. The
/// System Settings values are "Minimize", "Maximize" (shown as Zoom) and
/// "None"; an absent key uses the system default, which zooms.
fn titlebar_double_click_from(value: Option<&str>) -> TitlebarDoubleClick {
    match value {
        Some(value) if value.eq_ignore_ascii_case("minimize") => TitlebarDoubleClick::Minimize,
        Some(value) if value.eq_ignore_ascii_case("none") => TitlebarDoubleClick::Nothing,
        _ => TitlebarDoubleClick::Zoom,
    }
}

/// Resolve the NSWindow that owns a UI-layer view token.
///
/// # Safety
///
/// `view` must be a live NSView pointer supplied by the UI layer, and this
/// must run on the main thread.
unsafe fn ns_window_from_view(view: usize) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    let view = view as *mut objc2::runtime::AnyObject;
    if view.is_null() {
        return None;
    }
    let window: *mut objc2_app_kit::NSWindow = unsafe { objc2::msg_send![view, window] };
    unsafe { objc2::rc::Retained::retain(window) }
}

/// Add/remove the behaviours that keep a pinned window on every Space and
/// above other apps' full-screen spaces, leaving unrelated bits untouched.
fn pinned_collection_behavior(
    current: objc2_app_kit::NSWindowCollectionBehavior,
    pinned: bool,
) -> objc2_app_kit::NSWindowCollectionBehavior {
    use objc2_app_kit::NSWindowCollectionBehavior;

    let flags = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary;
    if pinned {
        current.union(flags)
    } else {
        current.difference(flags)
    }
}

impl Locale for MacPlatform {
    fn local_civil_from_unix(&self, seconds: i64) -> Option<(i32, u32, u32, u32, u32, u32)> {
        super::common::unix_local_civil(seconds)
    }
    fn format_datetime(&self, time: std::time::SystemTime) -> Option<String> {
        use objc2::rc::autoreleasepool;
        use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle};

        let seconds = time
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs_f64();
        autoreleasepool(|_pool| {
            let date = NSDate::dateWithTimeIntervalSince1970(seconds);
            let text = NSDateFormatter::localizedStringFromDate_dateStyle_timeStyle(
                &date,
                NSDateFormatterStyle::MediumStyle,
                NSDateFormatterStyle::MediumStyle,
            );
            Some(text.to_string())
        })
    }
    fn compare_names(&self, left: &str, right: &str) -> Ordering {
        use core_foundation_sys::{
            base::CFRelease,
            string::{CFStringCompare, kCFCompareLocalized, kCFCompareNumerically},
        };

        if left.is_empty() || right.is_empty() {
            return super::fallback_natural_cmp(left, right);
        }
        let Some(left_string) = create_cf_string(left) else {
            return super::fallback_natural_cmp(left, right);
        };
        let Some(right_string) = create_cf_string(right) else {
            unsafe { CFRelease(left_string as _) };
            return super::fallback_natural_cmp(left, right);
        };

        let result = unsafe {
            CFStringCompare(
                left_string,
                right_string,
                kCFCompareLocalized | kCFCompareNumerically,
            )
        };
        unsafe {
            CFRelease(left_string as _);
            CFRelease(right_string as _);
        }
        result.into()
    }

    fn sort_name(&self, name: &str) -> SortName {
        if name.is_empty() {
            return SortName::text(name);
        }
        match create_cf_string(name) {
            Some(cf) => SortName::with_cf_string(name, cf),
            None => SortName::text(name),
        }
    }

    fn compare_sort_names(&self, left: &SortName, right: &SortName) -> Ordering {
        use core_foundation_sys::string::{
            CFStringCompare, kCFCompareLocalized, kCFCompareNumerically,
        };

        match (left.cf_string(), right.cf_string()) {
            (Some(left), Some(right)) => unsafe {
                CFStringCompare(left, right, kCFCompareLocalized | kCFCompareNumerically).into()
            },
            _ => super::fallback_natural_cmp(&left.text, &right.text),
        }
    }
}

/// Create a retained CFString; the caller owns one reference.
fn create_cf_string(name: &str) -> Option<core_foundation_sys::string::CFStringRef> {
    use core_foundation_sys::{
        base::kCFAllocatorDefault,
        string::{CFStringCreateWithBytes, kCFStringEncodingUTF8},
    };

    if name.is_empty() {
        return None;
    }
    let string = unsafe {
        CFStringCreateWithBytes(
            kCFAllocatorDefault,
            name.as_ptr(),
            name.len() as isize,
            kCFStringEncodingUTF8,
            0,
        )
    };
    (!string.is_null()).then_some(string)
}

impl Shortcuts for MacPlatform {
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
}

impl PlatformLabels for MacPlatform {
    fn file_manager_name(&self) -> &'static str {
        "Finder"
    }
}

impl SettingsVisibility for MacPlatform {
    fn show_menu_bar_setting(&self) -> bool {
        false
    }
    fn show_hide_titlebar_setting(&self) -> bool {
        true
    }
    fn show_quit_on_last_window_setting(&self) -> bool {
        true
    }
    fn show_system_recents_setting(&self) -> bool {
        true
    }
    fn show_titlebar_transparency_setting(&self) -> bool {
        true
    }
}

impl AppPaths for MacPlatform {
    fn config_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    }

    fn downloads_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Downloads"))
            .filter(|dir| dir.is_dir())
    }
}

/// Ask LaunchServices which applications can open this file, with the default
/// handler first.
fn launch_services_apps(path: &Path) -> Option<Vec<OpenWithApp>> {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    let path_str = path.to_str()?;
    let (default_path, mut app_paths) = autoreleasepool(|_pool| {
        let workspace = NSWorkspace::sharedWorkspace();
        let file_url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
        let default_path = workspace
            .URLForApplicationToOpenURL(&file_url)
            .as_deref()
            .and_then(url_to_path);
        let mut app_paths = Vec::new();
        for url in workspace.URLsForApplicationsToOpenURL(&file_url).iter() {
            if let Some(app_path) = url_to_path(&url)
                && !app_paths.contains(&app_path)
            {
                app_paths.push(app_path);
            }
        }
        (default_path, app_paths)
    });
    if app_paths.is_empty() {
        return None;
    }

    let current_bundle = current_app_bundle();
    app_paths.retain(|app_path| {
        current_bundle.as_ref() != Some(app_path)
            && app_path.file_name().and_then(|name| name.to_str())
                != Some(concat!(env!("CARGO_PKG_NAME"), ".app"))
    });

    let mut apps: Vec<OpenWithApp> = app_paths
        .into_iter()
        .map(|app_path| OpenWithApp {
            name: app_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("Application")
                .to_string(),
            subtitle: app_path
                .parent()
                .map(|parent| parent.display().to_string())
                .unwrap_or_default(),
            path: app_path,
        })
        .collect();
    // qView sorts naturally and then moves the default handler to the top.
    apps.sort_by(|left, right| super::common_natural_cmp(&left.name, &right.name));
    if let Some(default_path) = default_path
        && let Some(index) = apps.iter().position(|app| app.path == default_path)
        && index > 0
    {
        let default = apps.remove(index);
        apps.insert(0, default);
    }
    Some(apps)
}

/// `/Applications`, `/System/Applications` and `~/Applications` scan, used when
/// LaunchServices returns nothing (or a file has no extension).
fn scan_app_folders() -> Vec<OpenWithApp> {
    let mut apps = Vec::new();
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    for root in roots {
        collect_apps(&root, 0, &mut apps);
    }
    apps.sort_by(|left, right| super::common_natural_cmp(&left.name, &right.name));
    apps.dedup_by(|left, right| left.path == right.path);
    apps
}

fn cached_file_icon(path: &Path) -> Option<AppIcon> {
    let cache = APP_ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(icon) = cache.get(path)
    {
        return icon.clone();
    }
    let icon = load_file_icon(path);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(path.to_path_buf(), icon.clone());
    }
    icon
}

/// Render a file/bundle icon into 32x32 RGBA.
///
/// The icon is drawn straight into a small device-RGB bitmap instead of going
/// through `TIFFRepresentation` → NSBitmapImageRep → re-encoded PNG → `image`
/// decode: that round trip cost hundreds of milliseconds per application icon
/// and made the first right-click ("Open With" submenu) freeze for seconds.
fn load_file_icon(app: &Path) -> Option<AppIcon> {
    use objc2::{AnyThread, rc::autoreleasepool};
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSWorkspace};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    const SIZE: isize = 32;
    let path = app.to_str()?;
    autoreleasepool(|_pool| {
        let workspace = NSWorkspace::sharedWorkspace();
        let ns_path = NSString::from_str(path);
        let image = workspace.iconForFile(&ns_path);

        // SAFETY: the plane pointer is null, which asks AppKit to allocate the
        // bitmap; the remaining parameters describe the 32x32 RGBA layout.
        // The plain initializer uses premultiplied alpha (the bitmap-format
        // variant with straight alpha cannot back an NSGraphicsContext), so
        // the pixels are unpremultiplied before they are returned.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                SIZE,
                SIZE,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                SIZE * 4,
                32,
            )
        }?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        image.drawInRect(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(SIZE as f64, SIZE as f64),
        ));
        NSGraphicsContext::restoreGraphicsState_class();

        let data = rep.bitmapData();
        if data.is_null() {
            return None;
        }
        // The bitmap uses NSDeviceRGBColorSpace, so an sRGB source color is
        // written unchanged; callers convert it to the window space later.
        let mut bytes =
            unsafe { std::slice::from_raw_parts(data, (SIZE * SIZE * 4) as usize) }.to_vec();
        for pixel in bytes.as_chunks_mut::<4>().0 {
            let alpha = pixel[3] as u32;
            if alpha == 0 {
                pixel[..3].fill(0);
            } else if alpha < 255 {
                for channel in &mut pixel[..3] {
                    *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Some((SIZE as u32, SIZE as u32, bytes))
    })
}

fn url_to_path(url: &objc2_foundation::NSURL) -> Option<PathBuf> {
    use objc2::rc::autoreleasepool;
    let ns_path = url.path()?;
    let text = unsafe { autoreleasepool(|pool| ns_path.to_str(pool).to_owned()) };
    Some(PathBuf::from(text))
}

/// The `.app` bundle containing the running executable, so it can be excluded
/// from its own Open With menu.
fn current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .find(|ancestor| ancestor.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .map(Path::to_path_buf)
}

fn collect_apps(directory: &Path, depth: usize, apps: &mut Vec<OpenWithApp>) {
    if depth > 2 || apps.len() > 200 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("app") {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("Application")
                .to_string();
            if name != crate::consts::APP_NAME {
                apps.push(OpenWithApp {
                    name,
                    subtitle: directory.display().to_string(),
                    path,
                });
            }
        } else if path.is_dir() {
            collect_apps(&path, depth + 1, apps);
        }
    }
}

/// Tag the window's CAMetalLayer as Display P3 so the compositor treats the
/// raw BGRA values GPUI uploads as wide-gamut instead of converting them a
/// second time. `CGColorSpace` returns a CF pointer, not an ObjC object; the
/// sends must be typed accordingly or objc2's signature verification rejects
/// them at runtime.
pub fn ensure_window_color_space(ns_view: *mut std::ffi::c_void) -> bool {
    use objc2::runtime::AnyObject;
    use objc2_core_graphics::CGColorSpace;

    if ns_view.is_null() {
        return false;
    }
    let ns_view = ns_view as *mut AnyObject;
    unsafe {
        let layer: *mut AnyObject = objc2::msg_send![ns_view, layer];
        if layer.is_null() {
            return false;
        }
        let ns_space: *mut AnyObject =
            objc2::msg_send![objc2::class!(NSColorSpace), displayP3ColorSpace];
        if ns_space.is_null() {
            return false;
        }
        let space: *mut CGColorSpace = objc2::msg_send![ns_space, CGColorSpace];
        if space.is_null() {
            return false;
        }
        let current: *mut CGColorSpace = objc2::msg_send![layer, colorspace];
        if current != space {
            let _: () = objc2::msg_send![layer, setColorspace: space];
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "queries LaunchServices, which needs a logged-in desktop session"]
    fn launch_services_provides_app_icons() {
        let apps = PLATFORM.list_open_with_apps(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg"),
            Some(1),
        );
        let app = apps.first().expect("expected at least one handler");
        let (width, height, rgba) = PLATFORM.app_icon_rgba(&app.path).expect("app icon");
        assert!(width > 0 && height > 0);
        assert_eq!(rgba.len(), (width * height * 4) as usize);
    }

    #[test]
    #[ignore = "queries LaunchServices, which needs a logged-in desktop session"]
    fn launch_services_lists_apps_for_jpeg() {
        let apps = PLATFORM.list_open_with_apps(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg"),
            None,
        );
        println!(
            "{} apps, first: {:?}",
            apps.len(),
            apps.iter().take(5).map(|app| &app.name).collect::<Vec<_>>()
        );
        assert!(!apps.is_empty(), "expected at least one registered handler");
        assert!(apps.iter().all(|app| app.path.exists()));
    }

    #[test]
    fn titlebar_double_click_follows_the_system_preference() {
        assert_eq!(
            titlebar_double_click_from(Some("Minimize")),
            TitlebarDoubleClick::Minimize
        );
        assert_eq!(
            titlebar_double_click_from(Some("None")),
            TitlebarDoubleClick::Nothing
        );
        assert_eq!(
            titlebar_double_click_from(Some("Maximize")),
            TitlebarDoubleClick::Zoom
        );
        assert_eq!(titlebar_double_click_from(None), TitlebarDoubleClick::Zoom);
    }

    #[test]
    fn pinning_adds_spaces_and_full_screen_behavior() {
        use objc2_app_kit::NSWindowCollectionBehavior as Behavior;

        let pinned = pinned_collection_behavior(Behavior::Managed, true);
        assert!(pinned.contains(Behavior::CanJoinAllSpaces));
        assert!(pinned.contains(Behavior::FullScreenAuxiliary));
        assert!(pinned.contains(Behavior::Managed));

        let unpinned = pinned_collection_behavior(pinned, false);
        assert!(!unpinned.contains(Behavior::CanJoinAllSpaces));
        assert!(!unpinned.contains(Behavior::FullScreenAuxiliary));
        assert!(unpinned.contains(Behavior::Managed));
    }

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
