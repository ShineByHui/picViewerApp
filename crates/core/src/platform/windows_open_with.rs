//! "Open With" discovery and launch through the Shell association API.
//!
//! `SHAssocEnumHandlers(ASSOC_FILTER_RECOMMENDED)` returns the same recommended
//! handlers Explorer's "Open with" submenu lists, including UWP apps. Those
//! cannot be launched by exe path (they need package identity), so launching
//! re-enumerates and invokes the matching handler with a shell data object,
//! the same way qView does. Plain executables picked via "Other..." fall back
//! to a direct spawn.

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::{null_mut, slice_from_raw_parts},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use super::{OpenWithApp, common_natural_cmp};
use crate::errors::FileOpError;

type Hresult = i32;
const S_OK: Hresult = 0;
const S_FALSE: Hresult = 1;
/// `ASSOC_FILTER_RECOMMENDED`: only handlers Explorer would recommend.
const ASSOC_FILTER_RECOMMENDED: u32 = 1;
/// `ASSOCSTR_FRIENDLYAPPNAME`.
const ASSOCSTR_FRIENDLYAPPNAME: u32 = 4;
/// `COINIT_APARTMENTTHREADED`.
const COINIT_APARTMENTTHREADED: u32 = 0x2;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// `IID_IShellItem`.
const IID_SHELL_ITEM: Guid = Guid {
    data1: 0x4382_6D1E,
    data2: 0xE718,
    data3: 0x42EE,
    data4: [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
};

/// `BHID_DataObject`.
const BHID_DATA_OBJECT: Guid = Guid {
    data1: 0xB8C0_BD9F,
    data2: 0xED24,
    data3: 0x455C,
    data4: [0x83, 0xE6, 0xD5, 0x39, 0x0C, 0x4F, 0xE8, 0xC4],
};

/// `IID_IDataObject`.
const IID_DATA_OBJECT: Guid = Guid {
    data1: 0x0000_010E,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};

// COM objects are represented by their vtable prefix; slots we never call are
// pointer-sized placeholders so the used methods land on the right offsets.
#[repr(C)]
struct EnumAssocHandlers {
    vtbl: *const EnumAssocHandlersVtbl,
}

#[repr(C)]
struct EnumAssocHandlersVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut EnumAssocHandlers) -> u32,
    next: unsafe extern "system" fn(
        *mut EnumAssocHandlers,
        u32,
        *mut *mut AssocHandler,
        *mut u32,
    ) -> Hresult,
}

#[repr(C)]
struct AssocHandler {
    vtbl: *const AssocHandlerVtbl,
}

#[repr(C)]
struct AssocHandlerVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut AssocHandler) -> u32,
    get_name: unsafe extern "system" fn(*mut AssocHandler, *mut *mut u16) -> Hresult,
    get_ui_name: unsafe extern "system" fn(*mut AssocHandler, *mut *mut u16) -> Hresult,
    get_icon_location:
        unsafe extern "system" fn(*mut AssocHandler, *mut *mut u16, *mut i32) -> Hresult,
    is_recommended: *const c_void,
    make_default: *const c_void,
    invoke: unsafe extern "system" fn(*mut AssocHandler, *mut DataObject) -> Hresult,
}

#[repr(C)]
struct ShellItem {
    vtbl: *const ShellItemVtbl,
}

#[repr(C)]
struct ShellItemVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut ShellItem) -> u32,
    bind_to_handler: unsafe extern "system" fn(
        *mut ShellItem,
        *mut c_void,
        *const Guid,
        *const Guid,
        *mut *mut c_void,
    ) -> Hresult,
}

#[repr(C)]
struct DataObject {
    vtbl: *const DataObjectVtbl,
}

#[repr(C)]
struct DataObjectVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut DataObject) -> u32,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHAssocEnumHandlers(
        extension: *const u16,
        filter: u32,
        out: *mut *mut EnumAssocHandlers,
    ) -> Hresult;
    fn SHCreateItemFromParsingName(
        path: *const u16,
        bind_ctx: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> Hresult;
}

#[link(name = "shlwapi")]
unsafe extern "system" {
    fn AssocQueryStringW(
        flags: u32,
        kind: u32,
        assoc: *const u16,
        extra: *const u16,
        out: *mut u16,
        len: *mut u32,
    ) -> Hresult;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, concurrency: u32) -> Hresult;
    fn CoUninitialize();
    fn CoTaskMemFree(memory: *mut c_void);
}

/// Initializes COM for the current thread when nobody else has.
struct ComInit {
    uninit: bool,
}

impl ComInit {
    fn new() -> Self {
        let result = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED) };
        // RPC_E_CHANGED_MODE means the thread already initialized COM (GPUI
        // does OLE); use it as-is and leave its init count alone.
        Self {
            uninit: result == S_OK || result == S_FALSE,
        }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies a COM-allocated PWSTR and frees it.
unsafe fn take_pwstr(pointer: *mut u16) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // Shell strings are bounded by MAX_PATH-era buffers; the cap is a guard
    // against a bad pointer running away, not an expected length.
    let len = (0..32_768)
        .find(|&index| unsafe { *pointer.add(index) } == 0)
        .unwrap_or(32_768);
    let text = String::from_utf16_lossy(unsafe { &*slice_from_raw_parts(pointer, len) });
    unsafe { CoTaskMemFree(pointer.cast()) };
    Some(text)
}

fn extension_of(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    Some(format!(".{extension}"))
}

/// One recommended handler as reported by the shell.
struct HandlerEntry {
    name: String,
    exe: PathBuf,
}

/// Enumerates the recommended handlers for `extension` (".jpg").
fn enumerate_handlers(extension: &str) -> Vec<HandlerEntry> {
    let _com = ComInit::new();
    let wide = wide_null(extension);
    let mut enumerator: *mut EnumAssocHandlers = null_mut();
    let result =
        unsafe { SHAssocEnumHandlers(wide.as_ptr(), ASSOC_FILTER_RECOMMENDED, &mut enumerator) };
    if result != S_OK || enumerator.is_null() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    loop {
        let mut handler: *mut AssocHandler = null_mut();
        let mut fetched = 0u32;
        let result =
            unsafe { ((*(*enumerator).vtbl).next)(enumerator, 1, &mut handler, &mut fetched) };
        if result != S_OK || handler.is_null() {
            break;
        }
        let vtbl = unsafe { &*(*handler).vtbl };
        let mut name_pointer: *mut u16 = null_mut();
        let mut exe_pointer: *mut u16 = null_mut();
        let mut icon_pointer: *mut u16 = null_mut();
        let mut icon_index = 0i32;
        let name = unsafe { (vtbl.get_ui_name)(handler, &mut name_pointer) };
        let exe = unsafe { (vtbl.get_name)(handler, &mut exe_pointer) };
        // Free each string independently: one call can succeed while the
        // other fails, and the successful buffer still belongs to us.
        let name = if name == S_OK {
            unsafe { take_pwstr(name_pointer) }
        } else {
            None
        };
        let exe = if exe == S_OK {
            unsafe { take_pwstr(exe_pointer) }
        } else {
            None
        };
        // A missing icon is not fatal; it only means we cannot tell UWP
        // entries apart, so the exe-exists check below applies to them.
        let icon = unsafe { (vtbl.get_icon_location)(handler, &mut icon_pointer, &mut icon_index) };
        let icon = if icon == S_OK {
            unsafe { take_pwstr(icon_pointer) }
        } else {
            None
        };
        if let (Some(name), Some(exe)) = (name, exe) {
            let is_appx = icon
                .as_deref()
                .is_some_and(|icon| icon.contains("ms-resource"));
            let exe = PathBuf::from(exe);
            // Stale registrations point at uninstalled executables; UWP
            // apps live behind package identity and may not expose a
            // launchable path, so they pass on the icon marker alone.
            if is_appx || exe.exists() {
                entries.push(HandlerEntry { name, exe });
            }
        }
        unsafe { (vtbl.release)(handler) };
    }
    unsafe { ((*(*enumerator).vtbl).release)(enumerator) };
    entries
}

/// Friendly name of the current default handler, used to pin it to the top.
fn default_app_name(extension: &str) -> Option<String> {
    let _com = ComInit::new();
    let wide = wide_null(extension);
    let extra = wide_null("open");
    let mut buffer = [0u16; 260];
    let mut len = buffer.len() as u32;
    let result = unsafe {
        AssocQueryStringW(
            0,
            ASSOCSTR_FRIENDLYAPPNAME,
            wide.as_ptr(),
            extra.as_ptr(),
            buffer.as_mut_ptr(),
            &mut len,
        )
    };
    if result != S_OK {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
    (end > 0).then(|| String::from_utf16_lossy(&buffer[..end]))
}

/// Sorts, deduplicates and pins the default handler, mirroring qView's list
/// assembly. Separated from the COM enumeration so it is unit-testable.
fn assemble_apps(
    entries: Vec<HandlerEntry>,
    default_name: Option<&str>,
    current_exe: Option<&Path>,
    limit: Option<usize>,
) -> Vec<OpenWithApp> {
    let mut apps: Vec<OpenWithApp> = entries
        .into_iter()
        .filter(|entry| {
            entry.name != crate::consts::APP_NAME
                && !current_exe.is_some_and(|current| {
                    entry
                        .exe
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&current.to_string_lossy())
                })
        })
        .map(|entry| OpenWithApp {
            subtitle: entry
                .exe
                .parent()
                .map(|parent| parent.display().to_string())
                .unwrap_or_default(),
            name: entry.name,
            path: entry.exe,
        })
        .collect();
    apps.sort_by(|left, right| common_natural_cmp(&left.name, &right.name));
    // The same executable can be registered under several display names; after
    // sorting by name those duplicates are not adjacent, so `dedup_by` would
    // miss them. Keep the first occurrence of each path in name order.
    let mut seen = HashSet::new();
    apps.retain(|app| seen.insert(app.path.clone()));
    if let Some(default) = default_name
        && let Some(index) = apps.iter().position(|app| app.name == default)
    {
        apps[0..=index].rotate_right(1);
    }
    if let Some(limit) = limit {
        apps.truncate(limit);
    }
    apps
}

/// The context menu rebuilds its entries on every render while open, so the
/// shell enumeration (COM init + `SHAssocEnumHandlers` + `AssocQueryString`)
/// must not run per frame. Cache the assembled list per extension for a short
/// TTL, like the macOS backend; the limit is applied on read so callers asking
/// for different limits share one enumeration.
type OpenWithCache = HashMap<String, (Instant, Vec<OpenWithApp>)>;

static OPEN_WITH_CACHE: OnceLock<Mutex<OpenWithCache>> = OnceLock::new();
const OPEN_WITH_CACHE_TTL: Duration = Duration::from_secs(30);

pub(crate) fn list_open_with_apps(path: &Path, limit: Option<usize>) -> Vec<OpenWithApp> {
    let Some(extension) = extension_of(path) else {
        return Vec::new();
    };
    let key = extension.to_ascii_lowercase();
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
    let entries = enumerate_handlers(&extension);
    let default = default_app_name(&extension);
    let current_exe = std::env::current_exe().ok();
    let apps = assemble_apps(entries, default.as_deref(), current_exe.as_deref(), None);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, (Instant::now(), apps.clone()));
    }
    match limit {
        Some(limit) => apps.into_iter().take(limit).collect(),
        None => apps,
    }
}

/// Invokes the handler whose executable is `app` with `path` as a shell data
/// object. Returns `None` when the handler is gone or the invocation failed, so
/// the caller can fall back to a direct spawn.
unsafe fn invoke_handler(extension: &str, app: &Path, path: &Path) -> Option<()> {
    let wide = wide_null(extension);
    let mut enumerator: *mut EnumAssocHandlers = null_mut();
    if unsafe { SHAssocEnumHandlers(wide.as_ptr(), ASSOC_FILTER_RECOMMENDED, &mut enumerator) }
        != S_OK
        || enumerator.is_null()
    {
        return None;
    }
    let mut found: *mut AssocHandler = null_mut();
    loop {
        let mut handler: *mut AssocHandler = null_mut();
        let mut fetched = 0u32;
        if unsafe { ((*(*enumerator).vtbl).next)(enumerator, 1, &mut handler, &mut fetched) }
            != S_OK
            || handler.is_null()
        {
            break;
        }
        let vtbl = unsafe { &*(*handler).vtbl };
        let mut exe_pointer: *mut u16 = null_mut();
        let matches = unsafe { (vtbl.get_name)(handler, &mut exe_pointer) } == S_OK
            && unsafe { take_pwstr(exe_pointer) }.is_some_and(|exe| {
                Path::new(&exe)
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&app.to_string_lossy())
            });
        if matches {
            found = handler;
            break;
        }
        unsafe { (vtbl.release)(handler) };
    }
    unsafe { ((*(*enumerator).vtbl).release)(enumerator) };
    if found.is_null() {
        return None;
    }

    let wide_path = wide_null(&path.to_string_lossy());
    let mut item: *mut c_void = null_mut();
    let mut invoked = None;
    if unsafe {
        SHCreateItemFromParsingName(wide_path.as_ptr(), null_mut(), &IID_SHELL_ITEM, &mut item)
    } == S_OK
        && !item.is_null()
    {
        let item = item.cast::<ShellItem>();
        let item_vtbl = unsafe { &*(*item).vtbl };
        let mut data_object: *mut c_void = null_mut();
        if unsafe {
            (item_vtbl.bind_to_handler)(
                item,
                null_mut(),
                &BHID_DATA_OBJECT,
                &IID_DATA_OBJECT,
                &mut data_object,
            )
        } == S_OK
            && !data_object.is_null()
        {
            let data_object = data_object.cast::<DataObject>();
            let result = unsafe { ((*(*found).vtbl).invoke)(found, data_object) };
            if result == S_OK {
                invoked = Some(());
            }
            unsafe { ((*(*data_object).vtbl).release)(data_object) };
        }
        unsafe { (item_vtbl.release)(item) };
    }
    unsafe { ((*(*found).vtbl).release)(found) };
    invoked
}

pub(crate) fn open_with(path: &Path, app: &Path) -> Result<(), FileOpError> {
    if let Some(extension) = extension_of(path) {
        let _com = ComInit::new();
        if unsafe { invoke_handler(&extension, app, path) }.is_some() {
            return Ok(());
        }
    }
    super::common::open_with(path, app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, exe: &str) -> HandlerEntry {
        HandlerEntry {
            name: name.to_string(),
            exe: PathBuf::from(exe),
        }
    }

    #[test]
    fn extensions_keep_the_leading_dot() {
        assert_eq!(
            extension_of(Path::new("a/b/photo.JPG")).as_deref(),
            Some(".JPG")
        );
        assert_eq!(extension_of(Path::new("no-extension")), None);
    }

    #[test]
    fn apps_sort_naturally_and_dedup_by_exe() {
        let apps = assemble_apps(
            vec![
                entry("Viewer 10", r"C:\Apps\v10.exe"),
                entry("Viewer 2", r"C:\Apps\v2.exe"),
                entry("Viewer 2", r"C:\Apps\v2.exe"),
                entry("Paint", r"C:\Apps\paint.exe"),
            ],
            None,
            None,
            None,
        );
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Paint", "Viewer 2", "Viewer 10"]);
    }

    #[test]
    fn dedup_keeps_first_name_when_same_exe_sorts_apart() {
        let apps = assemble_apps(
            vec![
                entry("Zebra", r"C:\Apps\shared.exe"),
                entry("Alpha", r"C:\Apps\shared.exe"),
                entry("Middle", r"C:\Apps\other.exe"),
            ],
            None,
            None,
            None,
        );
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Middle"]);
    }

    #[test]
    fn default_handler_moves_to_the_front() {
        let apps = assemble_apps(
            vec![
                entry("Alpha", r"C:\Apps\a.exe"),
                entry("Beta", r"C:\Apps\b.exe"),
                entry("Gamma", r"C:\Apps\c.exe"),
            ],
            Some("Beta"),
            None,
            None,
        );
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Beta", "Alpha", "Gamma"]);
    }

    #[test]
    fn self_is_excluded_by_name_and_path() {
        let apps = assemble_apps(
            vec![
                entry(crate::consts::APP_NAME, r"C:\Apps\picViewerApp.exe"),
                entry("Other", r"C:\Apps\other.exe"),
                entry("Renamed copy", r"C:\Other\viewer.exe"),
            ],
            None,
            Some(Path::new(r"c:\other\VIEWER.EXE")),
            None,
        );
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Other"]);
    }

    #[test]
    fn limit_keeps_the_default_handler() {
        let apps = assemble_apps(
            vec![
                entry("Alpha", r"C:\Apps\a.exe"),
                entry("Beta", r"C:\Apps\b.exe"),
                entry("Gamma", r"C:\Apps\c.exe"),
            ],
            Some("Gamma"),
            None,
            Some(2),
        );
        let names: Vec<&str> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Gamma", "Alpha"]);
    }

    #[test]
    fn subtitle_is_the_executable_folder() {
        let apps = assemble_apps(vec![entry("Paint", r"C:\Apps\paint.exe")], None, None, None);
        assert_eq!(apps[0].subtitle, r"C:\Apps");
    }

    #[test]
    #[ignore = "queries the shell association database"]
    fn jpeg_has_recommended_handlers() {
        let apps = list_open_with_apps(Path::new("photo.jpg"), None);
        assert!(!apps.is_empty(), "expected at least one .jpg handler");
    }
}
