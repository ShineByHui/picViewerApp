//! Windows implementation.
//!
//! Recycle Bin operations use the cross-platform `trash` crate, which talks to
//! the Shell API (`IFileOperation`/`SHFileOperationW`) and exposes the original
//! path needed for undo.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures::channel::oneshot;

use super::{
    AppPaths, DesktopShell, DirEntryInfo, DirMeta, DirectoryListing, FileManager, Locale,
    OpenWithService, PlatformLabels, SettingsVisibility, Shortcuts,
};
use crate::errors::FileOpError;

pub(crate) static PLATFORM: WindowsPlatform = WindowsPlatform;

pub(crate) struct WindowsPlatform;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

const FILE_ATTRIBUTE_HIDDEN_FLAG: u32 = 0x2;
const FILE_ATTRIBUTE_DIRECTORY_FLAG: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_SHARE_DELETE: u32 = 0x4;
const OPEN_EXISTING: u32 = 3;
const INVALID_HANDLE_VALUE: isize = -1;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_NO_MORE_FILES: i32 = 18;

/// `FILETIME`: 100-nanosecond intervals since 1601-01-01 UTC.
#[repr(C)]
#[derive(Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

/// `SYSTEMTIME`; the layout `FileTimeToSystemTime` fills.
#[repr(C)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

/// `WIN32_FIND_DATAW`; the layout `FindFirstFileW`/`FindNextFileW` fill.
#[repr(C)]
struct Win32FindDataW {
    file_attributes: u32,
    creation_time: FileTime,
    last_access_time: FileTime,
    last_write_time: FileTime,
    file_size_high: u32,
    file_size_low: u32,
    reserved0: u32,
    reserved1: u32,
    file_name: [u16; 260],
    alternate_file_name: [u16; 14],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FindFirstFileW(lp_file_name: *const u16, lp_find_file_data: *mut Win32FindDataW) -> isize;
    fn FindNextFileW(h_find_file: isize, lp_find_file_data: *mut Win32FindDataW) -> i32;
    fn FindClose(h_find_file: isize) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const std::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: isize,
    ) -> isize;
    fn SetFileTime(
        h_file: isize,
        lp_creation_time: *const FileTime,
        lp_last_access_time: *const FileTime,
        lp_last_write_time: *const FileTime,
    ) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
}

fn filetime_to_system_time(value: FileTime) -> Option<SystemTime> {
    const EPOCH_DIFF_SECONDS: u64 = 11_644_473_600;
    const TICKS_PER_SECOND: u64 = 10_000_000;
    let ticks = (u64::from(value.high) << 32) | u64::from(value.low);
    // Zero is 1601-01-01, the API's "unset" value; report it as missing rather
    // than a real timestamp, matching the previous behaviour.
    if ticks == 0 {
        return None;
    }
    let seconds = ticks / TICKS_PER_SECOND;
    let nanos = ((ticks % TICKS_PER_SECOND) * 100) as u32;
    if seconds >= EPOCH_DIFF_SECONDS {
        UNIX_EPOCH.checked_add(Duration::new(seconds - EPOCH_DIFF_SECONDS, nanos))
    } else {
        // Pre-1970 FILETIMEs are real timestamps too (Windows epoch is 1601):
        // subtract the remainder from the Unix epoch, normalising the
        // fractional second so `Duration` carries a non-negative remainder.
        let back_seconds = EPOCH_DIFF_SECONDS - seconds;
        if nanos == 0 {
            UNIX_EPOCH.checked_sub(Duration::new(back_seconds, 0))
        } else {
            UNIX_EPOCH.checked_sub(Duration::new(back_seconds - 1, 1_000_000_000 - nanos))
        }
    }
}

/// Inverse of [`filetime_to_system_time`]; saturates at the 1601 FILETIME
/// epoch or `u64::MAX` for times outside the representable range.
fn system_time_to_filetime(time: SystemTime) -> FileTime {
    const EPOCH_DIFF_TICKS: u64 = 11_644_473_600 * 10_000_000;
    const TICKS_PER_SECOND: u64 = 10_000_000;
    let (ticks, before_epoch) = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => (
            duration
                .as_secs()
                .saturating_mul(TICKS_PER_SECOND)
                .saturating_add(u64::from(duration.subsec_nanos()) / 100),
            false,
        ),
        Err(error) => {
            let duration = error.duration();
            (
                duration
                    .as_secs()
                    .saturating_mul(TICKS_PER_SECOND)
                    .saturating_add(u64::from(duration.subsec_nanos()) / 100),
                true,
            )
        }
    };
    let ticks = if before_epoch {
        EPOCH_DIFF_TICKS.saturating_sub(ticks)
    } else {
        EPOCH_DIFF_TICKS.saturating_add(ticks)
    };
    FileTime {
        low: ticks as u32,
        high: (ticks >> 32) as u32,
    }
}

/// `FILETIME` for a Unix timestamp (seconds since 1970 UTC). Instants before
/// 1601 (the FILETIME epoch) clamp to zero.
fn filetime_from_unix(seconds: i64) -> FileTime {
    const EPOCH_DIFF_SECONDS: i64 = 11_644_473_600;
    let ticks = i128::from(seconds) + i128::from(EPOCH_DIFF_SECONDS);
    let ticks = (ticks.max(0) * 10_000_000).min(i128::from(u64::MAX)) as u64;
    FileTime {
        low: ticks as u32,
        high: (ticks >> 32) as u32,
    }
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FileTimeToLocalFileTime(
        lp_file_time: *const FileTime,
        lp_local_file_time: *mut FileTime,
    ) -> i32;
    fn FileTimeToSystemTime(
        lp_file_time: *const FileTime,
        lp_system_time: *mut WinSystemTime,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    fn GetPhysicallyInstalledSystemMemory(total_memory_in_kilobytes: *mut u64) -> i32;
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(
        process: isize,
        counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

/// `PROCESS_MEMORY_COUNTERS`; `working_set_size` is the resident set the OS
/// charges the process (what Task Manager shows as memory).
#[repr(C)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// `FOLDERID_Downloads`; the known-folder API resolves OneDrive redirection and
/// relocations that a hard-coded `%USERPROFILE%\Downloads` would miss.
const FOLDERID_DOWNLOADS: Guid = Guid {
    data1: 0x374D_E290,
    data2: 0x123F,
    data3: 0x4565,
    data4: [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B],
};

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(
        rfid: *const Guid,
        flags: u32,
        token: *mut std::ffi::c_void,
        path: *mut *mut u16,
    ) -> i32;
    fn ILCreateFromPathW(path: *const u16) -> *mut std::ffi::c_void;
    fn ILFree(pidl: *mut std::ffi::c_void);
    fn SHOpenFolderAndSelectItems(
        pidl_folder: *const std::ffi::c_void,
        cidl: u32,
        apidl: *const *const std::ffi::c_void,
        flags: u32,
    ) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(memory: *mut std::ffi::c_void);
    fn CoInitializeEx(reserved: *mut std::ffi::c_void, coinit: u32) -> i32;
    fn CoUninitialize();
}

const COINIT_APARTMENTTHREADED: u32 = 0x2;

/// Fallback reveal path when the shell API cannot open the folder: spawn
/// `explorer.exe /select,"path"`. The raw argument keeps Explorer's required
/// quoting (the API does not use normal argv quoting for `/select,`).
fn spawn_explorer_select(path: &Path) -> Result<(), FileOpError> {
    use std::os::windows::process::CommandExt;

    let arg = format!("/select,\"{}\"", path.display());
    Command::new("explorer")
        .raw_arg(&arg)
        .spawn()
        .map(|_| ())
        .map_err(|error| FileOpError::from(format!("could not reveal file in Explorer: {error}")))
}

/// Whether `path` lies on a local volume the in-process shell handoff can
/// resolve without network I/O.
///
/// The Windows shell API needs an `ITEMIDLIST` for the file
/// (`ILCreateFromPathW`). Resolving a path on a network volume walks the shell
/// namespace over SMB inside the calling process: with a sleeping or
/// unreachable share it was measured blocking for 40+ seconds and then
/// returning null, so Explorer was only asked to open the window long after
/// the click. Network paths therefore skip the shell API and go straight to
/// `explorer.exe`, which returns as soon as the process is created and waits
/// for the share inside its own window.
fn is_local_volume_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
            // SAFETY: `root` is a NUL-terminated drive-root path.
            let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
            matches!(
                drive_type,
                DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_CDROM | DRIVE_RAMDISK
            )
        }
        _ => false,
    }
}

/// `FindFirstFileW` search pattern for `dir`: a verbatim (`\\?\` / `\\?\UNC\`)
/// path ending in `\*`, NUL-terminated. The verbatim prefix lets directories
/// beyond MAX_PATH scan just like `std::fs::read_dir`; existing verbatim
/// paths are kept as-is and forward slashes are folded to backslashes because
/// Win32 does not normalize them under `\\?\`.
fn find_first_pattern(dir: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    const SLASH: u16 = b'\\' as u16;
    const QUESTION: u16 = b'?' as u16;
    // `absolute` resolves drive-relative and `.`/`..` forms without touching
    // the filesystem; verbatim paths are already absolute.
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let wide: Vec<u16> = absolute
        .as_os_str()
        .encode_wide()
        .map(|unit| if unit == u16::from(b'/') { SLASH } else { unit })
        .collect();
    let mut pattern: Vec<u16> = Vec::with_capacity(wide.len() + 12);
    if wide.len() >= 4 && wide[..4] == [SLASH, SLASH, QUESTION, SLASH] {
        pattern.extend_from_slice(&wide);
    } else if wide.len() >= 2 && wide[0] == SLASH && wide[1] == SLASH {
        // \\server\share -> \\?\UNC\server\share
        pattern.extend(r"\\?\UNC".encode_utf16());
        pattern.extend_from_slice(&wide[1..]);
    } else {
        pattern.extend(r"\\?\".encode_utf16());
        pattern.extend_from_slice(&wide);
    }
    while pattern.last() == Some(&SLASH) {
        pattern.pop();
    }
    pattern.push(SLASH);
    pattern.push(u16::from(b'*'));
    pattern.push(0);
    pattern
}

impl FileManager for WindowsPlatform {
    fn open_directory(&self, path: &Path) -> Result<(), FileOpError> {
        use std::os::windows::process::CommandExt;

        // A bare quoted path opens the folder's contents in Explorer; the
        // shell API used by `reveal_in_file_manager` would select the folder
        // inside its parent instead.
        let arg = format!("\"{}\"", path.display());
        Command::new("explorer")
            .raw_arg(&arg)
            .spawn()
            .map(|_| ())
            .map_err(|error| {
                FileOpError::from(format!("could not open folder in Explorer: {error}"))
            })
    }

    fn set_file_times(
        &self,
        path: &Path,
        accessed: Option<SystemTime>,
        modified: SystemTime,
        created: Option<SystemTime>,
    ) -> Result<(), FileOpError> {
        use std::os::windows::ffi::OsStrExt;

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated; the handle is closed below.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(FileOpError::from(format!(
                "could not open {} to set times: {}",
                path.display(),
                std::io::Error::last_os_error()
            )));
        }
        let write = system_time_to_filetime(modified);
        let created = created.map(system_time_to_filetime);
        let access = accessed.map(system_time_to_filetime);
        // SAFETY: valid handle, initialized FILETIMEs (or null for times the
        // caller did not provide).
        let ok = unsafe {
            SetFileTime(
                handle,
                created
                    .as_ref()
                    .map_or(std::ptr::null(), |time| time as *const FileTime),
                access
                    .as_ref()
                    .map_or(std::ptr::null(), |time| time as *const FileTime),
                &write,
            )
        };
        let error = if ok == 0 {
            Some(std::io::Error::last_os_error())
        } else {
            None
        };
        // SAFETY: `handle` is valid and owned by this function.
        unsafe { CloseHandle(handle) };
        match error {
            Some(error) => Err(FileOpError::from(format!(
                "could not set times on {}: {error}",
                path.display()
            ))),
            None => Ok(()),
        }
    }

    fn crash_reports_dir(&self) -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("CrashDumps"))
    }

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
        let Some(item) = super::common::newest_matching_trash_item(items, original_path) else {
            // Fall back to a plain move in case the item was restored elsewhere.
            return super::common::restore_from_trash(trash_path, original_path);
        };
        trash::os_limited::restore_all(vec![item]).map_err(|error| {
            FileOpError::from(format!(
                "could not restore file from the Recycle Bin: {error}"
            ))
        })
    }
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), FileOpError> {
        use std::os::windows::ffi::OsStrExt;

        // Network shares bypass the in-process shell handoff; see
        // `is_local_volume_path`.
        if !is_local_volume_path(path) {
            crate::log_debug!(
                "reveal: {} is not on a local volume; using explorer.exe /select",
                path.display()
            );
            return spawn_explorer_select(path);
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // Prefer the shell API on local volumes: it asks the already-running
        // desktop shell to open the window and select the item in-process,
        // instead of spawning a new `explorer.exe` (which can take seconds on
        // its first launch).
        // SAFETY: null reserved pointer and a valid COINIT flag.
        let com = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
        if pidl.is_null() {
            if com >= 0 {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            crate::log_warn!(
                "reveal: could not build a shell item for {}; using explorer.exe",
                path.display()
            );
            return spawn_explorer_select(path);
        }
        // SAFETY: `pidl` is a live absolute ITEMIDLIST; selecting it itself
        // (cidl = 0, apidl = null) opens its parent folder and selects it.
        let hr = unsafe { SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) };
        // SAFETY: `pidl` came from ILCreateFromPathW and is freed exactly once.
        unsafe { ILFree(pidl) };
        if com >= 0 {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        if hr < 0 {
            crate::log_warn!(
                "reveal: SHOpenFolderAndSelectItems failed (0x{:08X}); using explorer.exe",
                hr as u32
            );
            return spawn_explorer_select(path);
        }
        crate::log_debug!(
            "reveal: {} opened via the shell API (SHOpenFolderAndSelectItems)",
            path.display()
        );
        Ok(())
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
    fn read_directory(&self, dir: &Path) -> DirectoryListing {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let wide = find_first_pattern(dir);
        let mut data = std::mem::MaybeUninit::<Win32FindDataW>::zeroed();
        // SAFETY: `wide` is NUL-terminated and `data` points to a full
        // `WIN32_FIND_DATAW` the API may write.
        let handle = unsafe { FindFirstFileW(wide.as_ptr(), data.as_mut_ptr()) };
        if handle == INVALID_HANDLE_VALUE {
            let error = std::io::Error::last_os_error();
            // An existing empty directory makes FindFirstFile report "not
            // found"; a missing directory must still surface as an error.
            if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) && dir.is_dir() {
                return DirectoryListing::default();
            }
            // Let the portable enumerator handle whatever this API rejects
            // (verbatim edge cases, unusual volumes); its entries carry no
            // metadata and the scanner stats them lazily.
            crate::log_debug!(
                "FindFirstFileW failed for {}: {error}; falling back to read_dir",
                dir.display()
            );
            return super::default_read_directory(dir);
        }
        let mut entries = Vec::new();
        let mut read_error = None;
        loop {
            // SAFETY: FindFirstFileW/FindNextFileW initialized `data` on the
            // successful call that led here.
            let current = unsafe { data.assume_init_ref() };
            let end = current
                .file_name
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(current.file_name.len());
            let name = OsString::from_wide(&current.file_name[..end]);
            if name != "." && name != ".." {
                let path = dir.join(&name);
                let attributes = current.file_attributes;
                let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY_FLAG != 0;
                let is_file = if is_dir {
                    false
                } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    path.is_file()
                } else {
                    true
                };
                let hidden = name.to_string_lossy().starts_with('.')
                    || attributes & FILE_ATTRIBUTE_HIDDEN_FLAG != 0;
                let len =
                    (u64::from(current.file_size_high) << 32) | u64::from(current.file_size_low);
                // Reparse points (symlinks/junctions) report the link's own
                // attributes; let the scanner stat the target if needed.
                let meta = (attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0).then(|| DirMeta {
                    len,
                    modified: filetime_to_system_time(current.last_write_time),
                    created: filetime_to_system_time(current.creation_time),
                    hidden,
                });
                entries.push(DirEntryInfo {
                    path,
                    is_file,
                    meta,
                });
            }
            // SAFETY: `handle` is valid and `data` is writable.
            let more = unsafe { FindNextFileW(handle, data.as_mut_ptr()) };
            if more == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_NO_MORE_FILES) {
                    read_error.get_or_insert(error);
                }
                break;
            }
        }
        // SAFETY: `handle` came from FindFirstFileW and was not closed yet.
        unsafe { FindClose(handle) };
        DirectoryListing {
            entries,
            read_error,
        }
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
    fn process_resident_bytes(&self) -> Option<u64> {
        // SAFETY: zeroed is a valid bit pattern for this plain-data struct.
        let mut counters: ProcessMemoryCounters = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        // SAFETY: GetCurrentProcess returns a valid pseudo-handle; `counters`
        // is valid for `cb` bytes and the API writes only within that struct.
        let ok =
            unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) }
                != 0;
        ok.then_some(counters.working_set_size as u64)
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
                // `GetDriveTypeW` wants a full root path like `C:\`; without
                // the colon it returns DRIVE_NO_ROOT_DIR and mapped network
                // drives were never recognised.
                let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
                // SAFETY: `root` is a NUL-terminated drive-root path.
                unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
            }
            _ => false,
        }
    }
}

// DesktopShell/Locale/Shortcuts/SettingsVisibility use the trait defaults;
// Open With goes through the Shell association API in `windows_open_with`.
impl OpenWithService for WindowsPlatform {
    fn list_open_with_apps(&self, path: &Path, limit: Option<usize>) -> Vec<super::OpenWithApp> {
        super::windows_open_with::list_open_with_apps(path, limit)
    }

    fn open_with(&self, path: &Path, app: &Path) -> Result<(), FileOpError> {
        super::windows_open_with::open_with(path, app)
    }
}
impl DesktopShell for WindowsPlatform {
    /// Nothing to do: the Windows backend of `gpui_platform` inherits the
    /// default `can_start_external_drag() == false`, so an in-window drag can
    /// never be promoted to a shell drag. The trait default already says so;
    /// it is spelled out here so the platform file records why the gesture is
    /// missing on this target.
    fn supports_file_drag_out(&self) -> bool {
        false
    }
    fn set_always_on_top(&self, _window_token: Option<usize>, on_top: bool) {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> *mut core::ffi::c_void;
            fn SetWindowPos(
                window: *mut core::ffi::c_void,
                insert_after: *mut core::ffi::c_void,
                x: i32,
                y: i32,
                width: i32,
                height: i32,
                flags: u32,
            ) -> i32;
        }

        const HWND_TOPMOST: isize = -1;
        const HWND_NOTOPMOST: isize = -2;
        const SWP_NOSIZE: u32 = 0x1;
        const SWP_NOMOVE: u32 = 0x2;
        const SWP_NOACTIVATE: u32 = 0x10;

        // SAFETY: the foreground window is this app's active main window (the
        // caller only runs while it is active); the flags leave its size,
        // position and activation untouched.
        unsafe {
            let window = GetForegroundWindow();
            if !window.is_null() {
                SetWindowPos(
                    window,
                    if on_top {
                        HWND_TOPMOST as *mut core::ffi::c_void
                    } else {
                        HWND_NOTOPMOST as *mut core::ffi::c_void
                    },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                );
            }
        }
    }
}
impl Locale for WindowsPlatform {
    fn local_civil_from_unix(&self, seconds: i64) -> Option<(i32, u32, u32, u32, u32, u32)> {
        let utc = filetime_from_unix(seconds);
        let mut local = FileTime { low: 0, high: 0 };
        // SAFETY: both pointers reference valid, initialized FILETIME values.
        if unsafe { FileTimeToLocalFileTime(&utc, &mut local) } == 0 {
            return None;
        }
        let mut civil = WinSystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        // SAFETY: `local` is an initialized FILETIME and `civil` is writable.
        if unsafe { FileTimeToSystemTime(&local, &mut civil) } == 0 {
            return None;
        }
        Some((
            i32::from(civil.year),
            u32::from(civil.month),
            u32::from(civil.day),
            u32::from(civil.hour),
            u32::from(civil.minute),
            u32::from(civil.second),
        ))
    }
}
impl Shortcuts for WindowsPlatform {}
impl SettingsVisibility for WindowsPlatform {}

/// How long a remembered network directory may take to answer before the
/// dialog starts in a local folder instead.
const DIALOG_DIRECTORY_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// Local directory a dialog starts in when the remembered one is missing or
/// does not answer.
fn local_dialog_fallback() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Resolve the directory a file dialog should open in, on the worker thread
/// that creates the dialog.
///
/// Local folders are checked with a cheap `is_dir`. A network folder is probed
/// on a helper thread with a short deadline: `is_dir` there performs SMB I/O
/// and was measured blocking for 3.7–42 s on a sleeping or unreachable share,
/// which would hold the dialog itself back for that long. A probe that misses
/// the deadline (or a missing folder) falls back to `fallback`, so the dialog
/// always appears promptly and never inherits the dead share as its own
/// last-used folder.
fn usable_dialog_directory(directory: Option<&Path>, fallback: PathBuf) -> PathBuf {
    let Some(directory) = directory else {
        return fallback;
    };
    if !WindowsPlatform.is_network_path(directory) {
        return if directory.is_dir() {
            directory.to_path_buf()
        } else {
            fallback
        };
    }
    let (probe_tx, probe_rx) = std::sync::mpsc::channel();
    let probe_path = directory.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("picviewer-dir-probe".into())
        .spawn(move || {
            let _ = probe_tx.send(probe_path.is_dir());
        });
    if spawned.is_err() {
        return fallback;
    }
    match probe_rx.recv_timeout(DIALOG_DIRECTORY_PROBE_TIMEOUT) {
        Ok(true) => directory.to_path_buf(),
        _ => fallback,
    }
}

impl super::FileDialogs for WindowsPlatform {
    fn pick_image_files(
        &self,
        multiple: bool,
        directory: Option<&Path>,
    ) -> Option<oneshot::Receiver<Option<Vec<PathBuf>>>> {
        let directory = directory.map(Path::to_path_buf);
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let directory = usable_dialog_directory(directory.as_deref(), local_dialog_fallback());
            let result = super::windows_dialogs::open_files(
                super::IMAGE_EXTENSIONS,
                multiple,
                Some(&directory),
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
        let fallback = self.downloads_dir().unwrap_or_else(local_dialog_fallback);
        let suggested_name = suggested_name.to_string();
        let extensions: Vec<String> = extensions
            .iter()
            .map(|extension| extension.to_string())
            .collect();
        let (sender, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let directory = usable_dialog_directory(Some(&directory), fallback);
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

    fn cache_dir(&self) -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    }

    fn downloads_dir(&self) -> Option<PathBuf> {
        let mut path: *mut u16 = std::ptr::null_mut();
        let result = unsafe {
            SHGetKnownFolderPath(&FOLDERID_DOWNLOADS, 0, std::ptr::null_mut(), &mut path)
        };
        if result != 0 || path.is_null() {
            return std::env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("Downloads"))
                .filter(|dir| dir.is_dir());
        }
        let length = unsafe {
            let mut length = 0;
            while *path.add(length) != 0 {
                length += 1;
            }
            length
        };
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, length) });
        unsafe { CoTaskMemFree(path.cast()) };
        Some(PathBuf::from(value))
    }
}

/// Show a native message box.
///
/// Released GUI builds run without a console (`windows_subsystem = "windows"`),
/// so anything the CLI would otherwise print has to go through a dialog. Debug
/// builds keep the console and print instead, which is why this is compiled for
/// release builds only — matching the single call site in `windows/startup.rs`.
#[cfg(not(debug_assertions))]
pub fn message_box(title: &str, text: &str) {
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

/// Bytes Win32 expects for `CF_DIB`: a `BITMAPINFOHEADER` followed by
/// bottom-up BGRA rows.
///
/// Built on the caller's background thread because a 40 MP image is ~160 MB,
/// and the toolkit's own clipboard write leaves `CF_DIB` out entirely.
pub fn clipboard_dib(rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let stride = width as usize * 4;
    let mut dib = Vec::with_capacity(40 + stride * height as usize);

    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(width as i32).to_le_bytes());
    // Positive height means the rows are stored bottom-up, which is what CF_DIB
    // consumers expect from a device-independent bitmap.
    dib.extend_from_slice(&(height as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(stride as u32 * height).to_le_bytes());
    dib.extend_from_slice(&2835i32.to_le_bytes()); // 72 dpi
    dib.extend_from_slice(&2835i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let pixels = rgba.as_raw();
    for row in (0..height as usize).rev() {
        let start = row * stride;
        for pixel in pixels[start..start + stride].as_chunks::<4>().0 {
            // RGBA in memory, BGRA on the wire.
            dib.push(pixel[2]);
            dib.push(pixel[1]);
            dib.push(pixel[0]);
            dib.push(pixel[3]);
        }
    }
    Some(dib)
}

/// Add the representations `gpui-pre`'s Win32 backend does not write.
///
/// Its `write_to_clipboard` stores `CF_UNICODETEXT` and a registered `"PNG"`
/// format, drops `ClipboardEntry::ExternalPaths` on the floor and never emits
/// `CF_DIB`. Office, Paint, WeChat and Explorer all read `CF_DIB`/`CF_HDROP`,
/// so without this a copied image pastes nowhere. Must run *after* the toolkit
/// wrote its entries, and must not empty the clipboard first.
pub fn amend_image_clipboard(path: Option<&Path>, dib: Option<&[u8]>) {
    use std::os::windows::ffi::OsStrExt as _;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut core::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn SetClipboardData(format: u32, memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut core::ffi::c_void;
        fn GlobalLock(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn GlobalUnlock(memory: *mut core::ffi::c_void) -> i32;
        fn GlobalFree(memory: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;
    const GMEM_MOVEABLE: u32 = 0x0002;

    /// Hand `bytes` to the clipboard; Windows takes ownership on success.
    unsafe fn set_bytes(bytes: &[u8], format: u32) -> bool {
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if handle.is_null() {
                return false;
            }
            let target = GlobalLock(handle);
            if target.is_null() {
                GlobalFree(handle);
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target as *mut u8, bytes.len());
            GlobalUnlock(handle);
            if SetClipboardData(format, handle).is_null() {
                GlobalFree(handle);
                return false;
            }
            true
        }
    }

    // SAFETY: the clipboard is opened for the duration of the writes and always
    // closed; every HGLOBAL handed over is either owned by the system after a
    // successful SetClipboardData or freed here.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return;
        }
        if let Some(dib) = dib {
            set_bytes(dib, CF_DIB);
        }
        if let Some(path) = path {
            // DROPFILES header: pFiles offset, screen point, fNC, fWide.
            let mut drop = Vec::with_capacity(20 + (path.as_os_str().len() + 2) * 2);
            drop.extend_from_slice(&20u32.to_le_bytes());
            drop.extend_from_slice(&[0u8; 8]);
            drop.extend_from_slice(&0i32.to_le_bytes());
            drop.extend_from_slice(&1i32.to_le_bytes());
            for unit in path.as_os_str().encode_wide() {
                drop.extend_from_slice(&unit.to_le_bytes());
            }
            // Terminate this name, then the list itself.
            drop.extend_from_slice(&[0, 0, 0, 0]);
            set_bytes(&drop, CF_HDROP);
        }
        CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_round_trips_times_before_the_unix_epoch() {
        let filetime = |ticks: u64| FileTime {
            low: ticks as u32,
            high: (ticks >> 32) as u32,
        };
        let ticks_of = |value: FileTime| (u64::from(value.high) << 32) | u64::from(value.low);
        const DIFF_SECONDS: u64 = 11_644_473_600;
        const TICKS_PER_SECOND: u64 = 10_000_000;

        // Zero is the API's unset timestamp, not 1601-01-01.
        assert_eq!(filetime_to_system_time(filetime(0)), None);
        assert_eq!(
            filetime_to_system_time(filetime((DIFF_SECONDS - 1) * TICKS_PER_SECOND)),
            Some(UNIX_EPOCH - Duration::from_secs(1))
        );
        assert_eq!(
            filetime_to_system_time(filetime((DIFF_SECONDS - 1) * TICKS_PER_SECOND + 5_000_000)),
            Some(UNIX_EPOCH - Duration::from_millis(500))
        );

        // The earliest non-zero FILETIME survives a write/read round trip.
        let earliest = filetime_to_system_time(filetime(1)).expect("1601 is a real FILETIME");
        assert_eq!(ticks_of(system_time_to_filetime(earliest)), 1);

        for back in [
            Duration::from_secs(1),
            Duration::from_millis(500),
            Duration::from_secs(1_000_000_000),
        ] {
            let time = UNIX_EPOCH - back;
            assert_eq!(
                filetime_to_system_time(system_time_to_filetime(time)),
                Some(time)
            );
        }
        let later = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
        assert_eq!(
            filetime_to_system_time(system_time_to_filetime(later)),
            Some(later)
        );
    }

    #[test]
    fn network_paths_skip_the_in_process_shell_handoff() {
        assert!(!is_local_volume_path(Path::new(
            r"\\192.168.5.13\Public\5\pic\demo.jpg"
        )));
        assert!(!is_local_volume_path(Path::new(
            r"\\?\UNC\192.168.5.13\Public\5\pic\demo.jpg"
        )));
    }

    #[test]
    fn local_drive_paths_use_the_in_process_shell_handoff() {
        let local = std::env::temp_dir();
        assert!(
            is_local_volume_path(&local),
            "the temp directory should live on a local volume: {}",
            local.display()
        );
    }

    #[test]
    fn dialog_directories_check_local_folders_and_fall_back_when_missing() {
        let local = std::env::temp_dir();
        let missing = local.join("picviewer-missing-dialog-dir");
        assert_eq!(usable_dialog_directory(Some(&local), local.clone()), local);
        assert_eq!(
            usable_dialog_directory(Some(&missing), local.clone()),
            local
        );
        assert_eq!(usable_dialog_directory(None, local.clone()), local);
    }

    #[test]
    fn unreachable_network_dialog_directories_fall_back_to_the_local_folder() {
        let local = std::env::temp_dir();
        // TEST-NET-1 address: never answers, so only the probe deadline can
        // decide; the dialog must start in the local fallback.
        let unreachable = Path::new(r"\\192.0.2.1\share\pics");
        assert_eq!(
            usable_dialog_directory(Some(unreachable), local.clone()),
            local
        );
    }

    #[test]
    fn find_first_pattern_uses_verbatim_and_unc_prefixes() {
        let pattern = |dir: &str| {
            let wide = find_first_pattern(Path::new(dir));
            assert_eq!(*wide.last().unwrap(), 0, "pattern must be NUL-terminated");
            String::from_utf16_lossy(&wide[..wide.len() - 1])
        };
        assert_eq!(pattern(r"C:\photos"), r"\\?\C:\photos\*");
        assert_eq!(pattern(r"C:\photos\"), r"\\?\C:\photos\*");
        assert_eq!(pattern(r"C:\"), r"\\?\C:\*");
        assert_eq!(
            pattern(r"\\server\share\dir"),
            r"\\?\UNC\server\share\dir\*"
        );
        assert_eq!(
            pattern(r"\\?\C:\already\verbatim"),
            r"\\?\C:\already\verbatim\*"
        );
        assert_eq!(pattern(r"C:/forward/slash"), r"\\?\C:\forward\slash\*");
    }

    #[test]
    fn read_directory_enumerates_paths_beyond_max_path() {
        let base = std::env::temp_dir().join(format!("picviewer-longdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut dir = base.clone();
        for index in 0..8 {
            dir.push(format!("segment-{index}-{}", "x".repeat(30)));
        }
        assert!(
            dir.as_os_str().len() > 260,
            "test directory must exceed MAX_PATH: {}",
            dir.display()
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("image.png");
        std::fs::write(&file, b"x").unwrap();

        let listing = super::PLATFORM.read_directory(&dir);
        assert!(
            listing.read_error.is_none(),
            "read error: {:?}",
            listing.read_error
        );
        assert_eq!(listing.entries.len(), 1);
        assert_eq!(listing.entries[0].path, file);
        assert!(listing.entries[0].is_file);
        assert!(
            listing.entries[0].meta.is_some(),
            "FindNextFile metadata should be attached"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
