//! Platform-independent helpers shared by the implementations.

use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

use crate::errors::FileOpError;

/// Local civil time for a Unix timestamp on Unix targets (macOS/Linux), via
/// the thread-safe `localtime_r`. Returns `(year, month, day, hour, minute,
/// second)` in the system time zone, or `None` when the timestamp is invalid
/// or `libc` reports numbers outside civil ranges.
#[cfg(unix)]
pub(super) fn unix_local_civil(seconds: i64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    use std::mem::MaybeUninit;

    let time = seconds as libc::time_t;
    let mut tm = MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `localtime_r` initializes the provided `tm` on success and is
    // thread-safe.
    let result = unsafe { libc::localtime_r(&time, tm.as_mut_ptr()) };
    if result.is_null() {
        return None;
    }
    // SAFETY: a non-null result means the out-pointer was initialized.
    let tm = unsafe { result.read() };
    let year = tm.tm_year.checked_add(1900)?;
    let month = tm.tm_mon + 1;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&tm.tm_mday)
        || !(0..=23).contains(&tm.tm_hour)
        || !(0..=59).contains(&tm.tm_min)
        || !(0..=60).contains(&tm.tm_sec)
    {
        return None;
    }
    Some((
        year,
        month as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    ))
}

/// Natural ordering fallback: numbers compare by value, text byte-wise.
/// Natural ordering helper shared by platform backends.
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    fallback_natural_cmp(left, right)
}

pub fn fallback_natural_cmp(left: &str, right: &str) -> Ordering {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut left_index = 0;
    let mut right_index = 0;

    while left_index < left.len() && right_index < right.len() {
        let left_byte = left[left_index];
        let right_byte = right[right_index];

        if left_byte.is_ascii_digit() && right_byte.is_ascii_digit() {
            let left_end = digit_end(left, left_index);
            let right_end = digit_end(right, right_index);
            let left_number = &left[left_index..left_end];
            let right_number = &right[right_index..right_end];
            let left_trimmed = trim_leading_zeroes(left_number);
            let right_trimmed = trim_leading_zeroes(right_number);

            let ordering = left_trimmed
                .len()
                .cmp(&right_trimmed.len())
                .then_with(|| left_trimmed.cmp(right_trimmed));
            if ordering != Ordering::Equal {
                return ordering;
            }
            left_index = left_end;
            right_index = right_end;
        } else {
            let ordering = left_byte.cmp(&right_byte);
            if ordering != Ordering::Equal {
                return ordering;
            }
            left_index += 1;
            right_index += 1;
        }
    }

    left.len().cmp(&right.len())
}

/// Shared permanent deletion.
pub fn delete_permanently(path: &Path) -> Result<(), FileOpError> {
    std::fs::remove_file(path)
        .map_err(|error| FileOpError::from(format!("could not delete file: {error}")))
}

/// Shared fallback for launching an application with a file argument.
pub fn open_with(path: &Path, app: &Path) -> Result<(), FileOpError> {
    std::process::Command::new(app)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| FileOpError::from(format!("could not launch {}: {error}", app.display())))
}

/// Open a URL in the platform's default browser.
pub fn open_url(url: &str) -> Result<(), FileOpError> {
    let mut command;
    #[cfg(target_os = "macos")]
    {
        command = std::process::Command::new("open");
        command.arg(url);
    }
    #[cfg(target_os = "windows")]
    {
        command = std::process::Command::new("cmd");
        command.args(["/C", "start", "", url]);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        command = std::process::Command::new("xdg-open");
        command.arg(url);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| FileOpError::from(format!("could not open URL: {error}")))
}

/// Shared writability check mirroring qView's "No write permission or file is
/// read-only" guard.
pub fn check_deletable(path: &Path) -> Result<(), FileOpError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    let metadata = std::fs::metadata(path)
        .map_err(|error| crate::i18n::tf("Can't delete {}: {}", &[&name, &error.to_string()]))?;
    if metadata.permissions().readonly() {
        return Err(crate::i18n::tf(
            "Can't delete {}:\nNo write permission or file is read-only.",
            &[&name],
        )
        .into());
    }
    // qView uses QFileInfo::isWritable(), a stat-only check. Opening the file
    // for writing pulled cloud placeholders down and could stall on a network
    // share; an ACL-only denial still fails at the actual delete and is
    // reported there.
    Ok(())
}

/// Shared file-name validation: no separators, no `.`/`..`, no NUL.
pub fn is_valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// Shared rename implementation.
pub fn rename(from: &Path, to: &Path) -> Result<(), FileOpError> {
    std::fs::rename(from, to)
        .map_err(|error| FileOpError::from(format!("could not rename file: {error}")))
}

/// Pick the newest Trash item for `original_path`.
///
/// Windows and Freedesktop Trash allow duplicate original paths ("twins");
/// restore_all refuses to act when several match, so undo restores the most
/// recently deleted copy instead.
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
pub(super) fn newest_matching_trash_item(
    items: Vec<trash::TrashItem>,
    original_path: &Path,
) -> Option<trash::TrashItem> {
    items
        .into_iter()
        .filter(|item| item.original_path() == original_path)
        .max_by_key(|item| {
            // Freedesktop DeletionDate only has second precision, so twins
            // deleted in the same second tie; the .trashinfo file's own
            // timestamp (sub-second on Linux) breaks the tie. On Windows `id`
            // is a shell identifier rather than a path, so this yields None
            // and time_deleted alone decides.
            let info_modified = std::fs::metadata(std::path::Path::new(&item.id))
                .ok()
                .and_then(|meta| meta.modified().ok());
            (item.time_deleted, info_modified)
        })
}

/// Shared Trash restoration: rename first, copy across filesystems as a
/// fallback.
pub fn restore_from_trash(trash_path: &Path, original_path: &Path) -> Result<(), FileOpError> {
    if original_path.exists() {
        return Err(format!("cannot restore: {} already exists", original_path.display()).into());
    }
    if let Some(parent) = original_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create destination folder: {error}"))?;
    }
    match std::fs::rename(trash_path, original_path) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            std::fs::copy(trash_path, original_path).map_err(|copy_error| {
                FileOpError::from(format!(
                    "could not restore file: rename failed ({rename_error}), copy failed ({copy_error})"
                ))
            })?;
            // `std::fs::copy` carries only the bytes; keep tags/ACL on the
            // restored file (timestamps are not restored).
            crate::exporter::copy_file_metadata(trash_path, original_path);
            std::fs::remove_file(trash_path).map_err(|error| {
                FileOpError::from(format!(
                    "restored file but could not remove Trash copy: {error}"
                ))
            })
        }
    }
}

fn digit_end(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    index
}

fn trim_leading_zeroes(value: &[u8]) -> &[u8] {
    let mut start = 0;
    while start + 1 < value.len() && value[start] == b'0' {
        start += 1;
    }
    &value[start..]
}

#[allow(dead_code)]
fn _pathbuf_type_check(_: PathBuf) {}
