//! Folder scanning, sorting and previous/next navigation.

use std::{
    cmp::Ordering,
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering as AtomicOrdering},
    time::{SystemTime, UNIX_EPOCH},
};

mod cache;

use crate::{
    image_document::{capture_time, format_mime, is_image_path, local_wall_seconds},
    platform::{self, DirMeta, Platform, SortName},
    settings::Settings,
};
use cache::{CachedProbe, ScanCache};

#[derive(Debug, Clone)]
pub struct Folder {
    pub dir: PathBuf,
    entries: Vec<PathBuf>,
    index: usize,
    /// Directory mtime captured after the scan; used to skip a rescan when the
    /// same folder is opened again and nothing changed.
    dir_modified: Option<SystemTime>,
    /// Set when the directory itself could not be read; the folder then only
    /// contains the file that was opened.
    read_error: Option<FolderReadError>,
    /// Whether the scanned directory lives on a network volume. Sampled on the
    /// scan thread so callers on the UI/render path can reuse the answer
    /// instead of probing the path again.
    network: bool,
}

/// A directory read failure, keeping the OS error kind so the UI can offer
/// platform-specific guidance (for example macOS network-volume permissions).
#[derive(Debug, Clone)]
pub struct FolderReadError {
    pub message: String,
    pub kind: std::io::ErrorKind,
}

impl FolderReadError {
    fn from_io(error: std::io::Error) -> Self {
        Self {
            message: error.to_string(),
            kind: error.kind(),
        }
    }
}

impl Folder {
    /// The directory that [`Folder::scan`] would scan for `current`.
    ///
    /// Keep symlinked entries as they are; only make paths absolute.
    pub fn directory_for(current: &Path) -> PathBuf {
        let dir = current.parent().map(Path::to_path_buf).unwrap_or_default();
        let dir = if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        };
        std::path::absolute(&dir).unwrap_or(dir)
    }

    /// Scan the folder containing `current` and place the cursor on it.
    pub fn scan(current: &Path, settings: &Settings) -> Option<Self> {
        Self::scan_with_progress(current, settings, &AtomicBool::new(false), &mut |_, _| {})
    }

    /// Scan with cooperative cancellation and coarse progress.
    ///
    /// `progress` receives `(done, total)` candidate counts and is called from
    /// the scan thread. Returns `None` when `cancelled` is set.
    pub fn scan_with_progress(
        current: &Path,
        settings: &Settings,
        cancelled: &AtomicBool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Option<Self> {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return None;
        }
        let dir = Self::directory_for(current);
        let current = std::path::absolute(current).unwrap_or_else(|_| current.to_path_buf());

        let platform = platform::current();
        let network = platform.is_network_path(&dir);
        // Network folders cache capture times / content probes per directory;
        // local scans are fast enough that a cache would only add disk writes.
        let cache = (network && (settings.sort_mode == 6 || settings.allow_mime_content_detection))
            .then(|| ScanCache::new(&dir));
        // Date/size sorting needs `stat` for its key. Hidden detection needs it
        // too, but on a network share one round-trip per entry costs
        // milliseconds and large folders take seconds, so there the platform
        // flag check falls back to the file name.
        let needs_metadata =
            scan_needs_metadata(settings, platform.hidden_needs_metadata(), network);
        let needs_content = settings.allow_mime_content_detection;
        let listing = platform.read_directory(&dir);
        let read_error: Option<FolderReadError> = listing.read_error.map(FolderReadError::from_io);
        let mut candidates: Vec<ScanCandidate> = Vec::new();
        for (index, entry) in listing.entries.into_iter().enumerate() {
            if index % 256 == 0 && cancelled.load(AtomicOrdering::Relaxed) {
                return None;
            }
            if !entry.is_file {
                continue;
            }
            let path = entry.path;
            let Some(name) = path.file_name() else {
                continue;
            };
            // `OsStr::as_encoded_bytes` avoids a lossy String per entry just
            // to skip macOS resource forks.
            if name.as_encoded_bytes().starts_with(b"._") {
                continue;
            }
            // Extension filtering is free; do it before any `stat` so non-image
            // files in a photo folder never pay for metadata.
            let extension_match = is_image_path(&path);
            if !extension_match && !settings.allow_mime_content_detection {
                continue;
            }
            candidates.push(ScanCandidate {
                path,
                extension_match,
                meta: entry.meta,
                capture_time: None,
                content: None,
            });
        }
        if cancelled.load(AtomicOrdering::Relaxed) {
            return None;
        }
        let total = candidates.len();
        if total > 0 {
            progress(0, total);
        }
        let read_options = ScanReadOptions {
            metadata: needs_metadata,
            capture_times: settings.sort_mode == 6,
            detect_content: needs_content,
            sort_mime: settings.sort_mode == 4,
        };
        // Platforms that hand metadata with the listing (Windows) need no
        // per-entry `stat`; only start the parallel pass for real work.
        let missing_meta = needs_metadata && candidates.iter().any(|entry| entry.meta.is_none());
        let read_needed = settings.sort_mode == 6 || needs_content || missing_meta;
        if read_needed
            && !read_metadata_parallel(
                &mut candidates,
                read_options,
                cache.as_ref(),
                cancelled,
                progress,
            )
        {
            return None;
        }
        let mut entries: Vec<ScanEntry> = Vec::with_capacity(candidates.len() + 1);
        for (index, candidate) in candidates.into_iter().enumerate() {
            if index % 256 == 0 && cancelled.load(AtomicOrdering::Relaxed) {
                return None;
            }
            if (index + 1) % 256 == 0 {
                progress(index + 1, total);
            }
            if settings.skip_hidden {
                let hidden = match candidate.meta.as_ref() {
                    Some(meta) => meta.hidden,
                    None => platform.is_hidden_with_metadata(&candidate.path, None),
                };
                if hidden {
                    continue;
                }
            }
            let matched = candidate.extension_match
                || (needs_content
                    && candidate
                        .content
                        .as_ref()
                        .is_some_and(|content| content.decodable));
            if !matched {
                continue;
            }
            entries.push(ScanEntry {
                path: candidate.path,
                meta: candidate.meta,
                capture_time: candidate.capture_time,
                content: candidate.content,
            });
        }
        if cancelled.load(AtomicOrdering::Relaxed) {
            return None;
        }
        if total > 0 {
            progress(total, total);
        }

        if !entries
            .iter()
            .any(|entry| path_matches(&entry.path, &current))
        {
            let meta = if needs_metadata {
                read_dir_meta(&current)
            } else {
                None
            };
            entries.push(ScanEntry {
                path: current.clone(),
                meta,
                capture_time: if settings.sort_mode == 6 {
                    capture_time(&current)
                } else {
                    None
                },
                content: needs_content.then(|| probe_content(&current)),
            });
        }

        sort_entries(&mut entries, settings);
        let index = entries
            .iter()
            .position(|entry| entry.path == current)
            .or_else(|| {
                entries
                    .iter()
                    .position(|entry| same_name_ignore_case(&entry.path, &current))
            })
            .unwrap_or(0);

        if cancelled.load(AtomicOrdering::Relaxed) {
            return None;
        }

        if let Some(cache) = cache.as_ref() {
            cache.save_if_dirty();
        }

        // Capture the directory signature after reading it, so a later
        // revalidation compares against the listing that was actually scanned.
        let dir_modified = fs::metadata(&dir).and_then(|meta| meta.modified()).ok();

        Some(Self {
            dir,
            entries: entries.into_iter().map(|entry| entry.path).collect(),
            index,
            dir_modified,
            read_error,
            network,
        })
    }

    /// Scan a directory and place the cursor on its first image.
    pub fn scan_directory(dir: &Path, settings: &Settings) -> Option<Self> {
        let probe = dir.join(".picviewer-directory-probe");
        let mut folder = Self::scan(&probe, settings)?;
        folder.entries.retain(|path| path != &probe);
        if folder.entries.is_empty() {
            return None;
        }
        folder.dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        folder.index = 0;
        Some(folder)
    }

    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Directory mtime captured by the scan, when the platform exposes it.
    pub fn dir_modified(&self) -> Option<SystemTime> {
        self.dir_modified
    }

    /// Whether the scanned directory lives on a network volume, as sampled by
    /// `Platform::is_network_path` on the scan thread.
    pub fn is_network(&self) -> bool {
        self.network
    }

    /// The directory read error, when the scan could only keep the opened
    /// file (typically a permission/TCC denial or a vanished network share).
    pub fn read_error(&self) -> Option<&FolderReadError> {
        self.read_error.as_ref()
    }

    pub fn current(&self) -> Option<&PathBuf> {
        self.entries.get(self.index)
    }

    /// Point the cursor at `path` if it is part of this folder.
    ///
    /// Used when a background scan finishes after the user already navigated,
    /// so the installed folder does not jump back to the file that started the
    /// scan.
    pub fn select(&mut self, path: &Path) -> bool {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.as_path() == path)
            .or_else(|| {
                self.entries
                    .iter()
                    .position(|entry| same_name_ignore_case(entry, path))
            });
        if let Some(index) = index {
            self.index = index;
            true
        } else {
            false
        }
    }

    /// Move by `delta` files. Returns the new path when navigation is possible.
    pub fn step(&mut self, delta: isize, loop_enabled: bool) -> Option<PathBuf> {
        let len = self.entries.len();
        if len <= 1 {
            return None;
        }
        let next = self.index as isize + delta;
        let next = if next < 0 {
            if loop_enabled {
                len - 1
            } else {
                return None;
            }
        } else if next >= len as isize {
            if loop_enabled {
                0
            } else {
                return None;
            }
        } else {
            next as usize
        };
        self.index = next;
        self.current().cloned()
    }

    pub fn first(&mut self) -> Option<PathBuf> {
        if self.entries.is_empty() {
            return None;
        }
        self.index = 0;
        self.current().cloned()
    }

    pub fn last(&mut self) -> Option<PathBuf> {
        if self.entries.is_empty() {
            return None;
        }
        self.index = self.entries.len() - 1;
        self.current().cloned()
    }

    pub fn random(&mut self) -> Option<PathBuf> {
        let len = self.entries.len();
        if len <= 1 {
            return None;
        }
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        // Pick from the other entries so clicking Random always changes image.
        let offset = (seed % (len as u64 - 1)) as usize + 1;
        self.index = (self.index + offset) % len;
        self.current().cloned()
    }

    /// Look at a neighbouring path without moving the cursor (used for
    /// preloading).
    pub fn peek(&self, offset: isize, loop_enabled: bool) -> Option<&PathBuf> {
        let len = self.entries.len();
        if len <= 1 {
            return None;
        }
        let index = self.index as isize + offset;
        let index = if loop_enabled {
            index.rem_euclid(len as isize)
        } else if index < 0 || index >= len as isize {
            return None;
        } else {
            index
        };
        self.entries.get(index as usize)
    }

    /// Remove the current image after a delete and return the image to open.
    ///
    /// `after_delete`: 0 = Move Back, 1 = Do Nothing, 2 = Move Forward
    /// (matching qView's ordering).
    pub fn remove_current(&mut self, after_delete: i32, loop_enabled: bool) -> Option<PathBuf> {
        if self.entries.is_empty() {
            return None;
        }
        self.entries.remove(self.index);
        let len = self.entries.len();
        if len == 0 {
            self.index = 0;
            return None;
        }

        match after_delete {
            0 => {
                if self.index > 0 {
                    self.index -= 1;
                    Some(self.entries[self.index].clone())
                } else if loop_enabled {
                    self.index = len - 1;
                    Some(self.entries[self.index].clone())
                } else {
                    // qView's previousFile() clamps to index 0 and reloads
                    // whatever is now first, instead of clearing the viewer.
                    self.index = 0;
                    Some(self.entries[0].clone())
                }
            }
            1 => {
                self.index = self.index.min(len - 1);
                None
            }
            _ => {
                if self.index < len {
                    Some(self.entries[self.index].clone())
                } else if loop_enabled {
                    self.index = 0;
                    Some(self.entries[self.index].clone())
                } else {
                    // qView's nextFile() clamps to the new last file.
                    self.index = len - 1;
                    Some(self.entries[self.index].clone())
                }
            }
        }
    }

    /// Remove `path` from the listing when it was deleted without being the
    /// cursor entry (for example the gallery's highlighted tile).
    ///
    /// The cursor keeps pointing at the same file: its index only shifts when
    /// the removed entry sat before it. Returns whether an entry was removed.
    pub fn remove_path(&mut self, path: &Path) -> bool {
        let Some(position) = self
            .entries
            .iter()
            .position(|entry| entry.as_path() == path)
        else {
            return false;
        };
        self.entries.remove(position);
        if position < self.index {
            self.index -= 1;
        } else if self.index >= self.entries.len() {
            // The removed entry was the cursor itself at the tail.
            self.index = self.entries.len().saturating_sub(1);
        }
        true
    }

    /// Replace the entry for `old` with `new` after a rename that did not
    /// target the cursor entry (for example the gallery's highlighted tile).
    ///
    /// The entry keeps its position and the cursor index is unchanged; a
    /// later rescan applies the new sort order. Returns whether an entry was
    /// updated.
    pub fn rename_path(&mut self, old: &Path, new: &Path) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.as_path() == old) else {
            return false;
        };
        *entry = new.to_path_buf();
        true
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| path_matches(entry, path))
    }

    /// Folder indices whose file name contains `query`, in listing order.
    ///
    /// Matching is a case-insensitive substring test on the file name only
    /// (the folder prefix is identical for every entry, so including it would
    /// match everything). An empty or whitespace-only query returns nothing:
    /// the caller shows the folder position instead of a full list.
    ///
    /// Runs once per keystroke over every entry, so the ASCII names that make up
    /// almost every folder are compared byte-wise instead of being folded into a
    /// fresh `String` each time (see [`name_contains`]).
    pub fn find_matches(&self, query: &str, limit: usize) -> Vec<usize> {
        let needle = query.trim();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        // Folded once for the whole folder, not once per entry.
        let folded = needle.to_lowercase();
        let mut matches = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(name) = entry.file_name() else {
                continue;
            };
            if name_contains(name, needle, &folded) {
                matches.push(index);
                if matches.len() == limit {
                    break;
                }
            }
        }
        matches
    }
}

/// Case-insensitive substring test on one file name.
///
/// An ASCII needle is matched byte-wise. That is exact rather than approximate:
/// UTF-8 never places an ASCII byte inside a multi-byte sequence, so a byte match
/// cannot straddle a character. `to_string_lossy` borrows for valid UTF-8 names,
/// which leaves the common case — an ASCII query against an ASCII folder —
/// allocation-free.
///
/// A non-ASCII needle (a CJK file name, say) still folds both sides, because
/// case-insensitive comparison beyond ASCII is not something bytes can answer.
fn name_contains(name: &std::ffi::OsStr, needle: &str, folded_needle: &str) -> bool {
    let text = name.to_string_lossy();
    if needle.is_ascii() {
        return contains_ignore_ascii_case(text.as_bytes(), needle.as_bytes());
    }
    text.to_lowercase().contains(folded_needle)
}

fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Case-insensitive file-name comparison used after an exact path match fails.
/// Case-insensitive volumes (SMB, default APFS/NTFS) may hand us a differently
/// cased path than the one stored in the directory listing.
fn same_name_ignore_case(left: &Path, right: &Path) -> bool {
    match (left.file_name(), right.file_name()) {
        (Some(left), Some(right)) => {
            left.to_string_lossy().to_lowercase() == right.to_string_lossy().to_lowercase()
        }
        _ => false,
    }
}

fn path_matches(entry: &Path, current: &Path) -> bool {
    entry == current || same_name_ignore_case(entry, current)
}

/// Whether a scan has to `stat` every candidate entry.
///
/// Name sorting only needs metadata for the platform hidden flag; on network
/// shares that round-trip is skipped and hiding falls back to the file name.
fn scan_needs_metadata(settings: &Settings, hidden_uses_metadata: bool, network: bool) -> bool {
    matches!(settings.sort_mode, 1..=3 | 6)
        || (settings.skip_hidden && hidden_uses_metadata && !network)
}

/// Result of one content probe: the MIME type recognized from the file header
/// (if any) and whether image content detection accepts the file.
#[derive(Clone, Debug)]
struct ContentProbe {
    mime: Option<String>,
    decodable: bool,
}

impl ContentProbe {
    fn mime(&self) -> Option<&str> {
        self.mime.as_deref()
    }
}

/// An entry that passed the cheap checks and may need metadata.
struct ScanCandidate {
    path: PathBuf,
    /// Matched by extension; no content probe is needed to include it.
    extension_match: bool,
    /// Size/timestamps/hidden flag, from the directory listing when the
    /// platform supplies it or from a `stat` otherwise.
    meta: Option<DirMeta>,
    /// EXIF `DateTimeOriginal` (epoch seconds), read only for date-taken
    /// sorting.
    capture_time: Option<i64>,
    /// Header probe for image inclusion / MIME sorting, done in the parallel
    /// pass so each file is read at most once.
    content: Option<ContentProbe>,
}

/// `stat` one path into the same shape as a directory-listing entry.
fn read_dir_meta(path: &Path) -> Option<DirMeta> {
    let metadata = fs::metadata(path).ok()?;
    Some(DirMeta {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        hidden: platform::current().is_hidden_with_metadata(path, Some(&metadata)),
    })
}

/// Which per-file reads the parallel pass should perform.
#[derive(Clone, Copy)]
struct ScanReadOptions {
    /// `stat` each candidate (date/size sorting, hidden flag, mtime fallback).
    metadata: bool,
    /// Read EXIF capture times for "Date Taken" sorting.
    capture_times: bool,
    /// Content-probe candidates for inclusion and/or MIME sorting.
    detect_content: bool,
    /// Type sorting needs the detected MIME for every entry, not just the
    /// extension-less candidates that need a probe to enter the listing.
    sort_mime: bool,
}

/// Seconds + nanos since the Unix epoch, matching the cache's key shape.
///
/// Times before the epoch use the canonical floor form `(floor_seconds,
/// non-negative nanos)` (e.g. -0.5 s → `(-1, 500_000_000)`), so the pair is
/// ordered like the instant and never mixes a positive fraction with a
/// truncated negative second count.
fn time_key(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => (
            duration.as_secs().min(i64::MAX as u64) as i64,
            duration.subsec_nanos(),
        ),
        Err(error) => {
            let duration = error.duration();
            let seconds = duration.as_secs().min(i64::MAX as u64) as i64;
            let nanos = duration.subsec_nanos();
            if nanos == 0 {
                (-seconds, 0)
            } else {
                // `-seconds - 1` plus the complement of the fraction equals
                // the negative magnitude with a non-negative nanosecond part.
                (
                    seconds.saturating_neg().saturating_sub(1),
                    1_000_000_000 - nanos,
                )
            }
        }
    }
}

/// Fill in the scan-time fields for one candidate, paying only for the key the
/// active scan needs and reusing cached network results when size + mtime
/// still match.
fn read_candidate_data(
    candidate: &mut ScanCandidate,
    options: ScanReadOptions,
    cache: Option<&ScanCache>,
) {
    let wants_capture = options.capture_times && candidate.extension_match;
    let wants_probe = options.detect_content && (options.sort_mime || !candidate.extension_match);
    // The network scan cache is keyed by size + mtime, so using it needs one
    // `stat` per entry even when the active sort itself needs no metadata
    // (Type sorting on platforms whose directory listing carries none).
    let needs_cache_key = cache.is_some() && (wants_capture || wants_probe);
    if (options.metadata || needs_cache_key) && candidate.meta.is_none() {
        candidate.meta = read_dir_meta(&candidate.path);
    }
    // Cache key requires a UTF-8 name and a modified time.
    let cache_key = cache.and_then(|cache| {
        let name = candidate.path.file_name()?.to_str()?.to_string();
        let meta = candidate.meta.as_ref()?;
        let modified = time_key(meta.modified?);
        Some((cache, name, meta.len, modified))
    });
    let cached = cache_key
        .as_ref()
        .and_then(|(cache, name, size, modified)| cache.get(name, *size, *modified));

    if wants_capture {
        match cached.as_ref().and_then(|entry| entry.capture) {
            Some(value) => candidate.capture_time = value,
            None => {
                let value = capture_time(&candidate.path);
                candidate.capture_time = value;
                if let Some((cache, name, size, modified)) = &cache_key {
                    cache.record_capture(name, *size, *modified, value);
                }
            }
        }
    }
    if wants_probe {
        match cached.as_ref().and_then(|entry| entry.probe.clone()) {
            Some(probe) => {
                candidate.content = Some(ContentProbe {
                    mime: probe.mime,
                    decodable: probe.decodable,
                });
            }
            None => {
                let probe = probe_content(&candidate.path);
                if let Some((cache, name, size, modified)) = &cache_key {
                    cache.record_probe(
                        name,
                        *size,
                        *modified,
                        CachedProbe {
                            mime: probe.mime.clone(),
                            decodable: probe.decodable,
                        },
                    );
                }
                candidate.content = Some(probe);
            }
        }
    }
}

/// Read per-file scan data (metadata, EXIF capture time, content probes) using
/// a few threads for large folders.
///
/// Date/size sorting, the hidden flag and content detection can each need one
/// `stat` or header read per image. A serial pass over a large network folder
/// takes seconds, while SMB/NFS handle several outstanding lookups well; small
/// folders stay on one thread to avoid the overhead.
fn read_metadata_parallel(
    candidates: &mut [ScanCandidate],
    options: ScanReadOptions,
    cache: Option<&ScanCache>,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> bool {
    const PARALLEL_THRESHOLD: usize = 32;
    const MAX_THREADS: usize = 8;
    const PROGRESS_STEP: usize = 64;

    let total = candidates.len();
    let threads = std::thread::available_parallelism()
        .map(|threads| threads.get())
        .unwrap_or(1)
        .min(MAX_THREADS);
    if threads <= 1 || total < PARALLEL_THRESHOLD {
        for (index, candidate) in candidates.iter_mut().enumerate() {
            if index % PROGRESS_STEP == 0 && cancelled.load(AtomicOrdering::Relaxed) {
                return false;
            }
            read_candidate_data(candidate, options, cache);
            if (index + 1) % PROGRESS_STEP == 0 || index + 1 == total {
                progress(index + 1, total);
            }
        }
        return true;
    }
    // Work in small batches so progress reaches the UI while slow per-file
    // reads (SMB stat, EXIF headers) are still running. One large chunk per
    // thread left the counter at 0 until the first thread finished, which on
    // a slow share could take many seconds.
    const BATCH_PER_THREAD: usize = 4;
    let batch_size = (threads * BATCH_PER_THREAD).max(1);
    let mut index = 0;
    while index < total {
        if cancelled.load(AtomicOrdering::Relaxed) {
            return false;
        }
        let end = (index + batch_size).min(total);
        let batch = &mut candidates[index..end];
        let chunk_size = batch.len().div_ceil(threads).max(1);
        let complete = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in batch.chunks_mut(chunk_size) {
                handles.push(scope.spawn(move || {
                    for candidate in chunk {
                        if cancelled.load(AtomicOrdering::Relaxed) {
                            break;
                        }
                        read_candidate_data(candidate, options, cache);
                    }
                }));
            }
            let mut complete = true;
            for handle in handles {
                if handle.join().is_err() {
                    complete = false;
                }
            }
            complete
        });
        if !complete || cancelled.load(AtomicOrdering::Relaxed) {
            return false;
        }
        index = end;
        progress(index, total);
    }
    true
}

/// A directory entry together with the scan-time data already read.
struct ScanEntry {
    path: PathBuf,
    meta: Option<DirMeta>,
    capture_time: Option<i64>,
    content: Option<ContentProbe>,
}

fn sort_entries(entries: &mut Vec<ScanEntry>, settings: &Settings) {
    let platform = platform::current();
    let records: Vec<Record> = entries
        .iter()
        .map(|entry| {
            Record::new(
                &entry.path,
                entry.meta.as_ref(),
                entry.capture_time,
                entry.content.as_ref(),
                settings.sort_mode,
                settings.allow_mime_content_detection,
                platform,
            )
        })
        .collect();
    let mut order: Vec<usize> = (0..entries.len()).collect();

    let reverse = match settings.sort_mode {
        // qView sorts date and size in descending order unless "descending"
        // is ticked, which flips them into ascending order.
        1..=3 | 6 => !settings.sort_descending,
        5 => false,
        _ => settings.sort_descending,
    };

    order.sort_by(|&left, &right| {
        let ordering = compare_records(
            &records[left],
            &records[right],
            settings.sort_mode,
            platform,
        );
        if reverse {
            ordering.reverse()
        } else {
            ordering
        }
    });

    // Reorder the entries by moving them through a permutation instead of
    // cloning every path into `Record` and copying it back.
    let mut slots: Vec<Option<ScanEntry>> = std::mem::take(entries).into_iter().map(Some).collect();
    let mut ordered = Vec::with_capacity(slots.len());
    for index in order {
        if let Some(entry) = slots[index].take() {
            ordered.push(entry);
        }
    }
    *entries = ordered;
}

#[derive(Debug)]
struct Record {
    name: SortName,
    mime: String,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    /// Sort key for "Date Taken": EXIF capture time, falling back to the file's
    /// modification time when the image carries no usable date.
    taken: Option<i64>,
    size: u64,
    random_key: u64,
}

impl Record {
    /// Build only the key the active sort mode compares on: name sorting must
    /// not pay for `mtime`/MIME work, and random sorting needs neither.
    fn new(
        path: &Path,
        metadata: Option<&DirMeta>,
        capture_time: Option<i64>,
        content: Option<&ContentProbe>,
        sort_mode: i32,
        detect_content: bool,
        platform: &dyn Platform,
    ) -> Self {
        let name = if sort_mode == 5 {
            SortName::text("")
        } else {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_default();
            platform.sort_name(&name)
        };
        let mime = if sort_mode == 4 {
            mime_for_path(path, content, detect_content)
        } else {
            String::new()
        };
        let metadata = if matches!(sort_mode, 1..=3 | 6) {
            metadata
        } else {
            None
        };
        let modified = metadata.and_then(|meta| meta.modified);
        let created = metadata.and_then(|meta| created_sort_time(meta.created, modified));
        let taken = if sort_mode == 6 {
            capture_time.or_else(|| modified.map(local_wall_seconds))
        } else {
            None
        };
        let random_key = if sort_mode == 5 { random_key(path) } else { 0 };
        Self {
            name,
            mime,
            modified,
            created,
            taken,
            size: metadata.map(|meta| meta.len).unwrap_or(0),
            random_key,
        }
    }
}

fn compare_records(
    left: &Record,
    right: &Record,
    sort_mode: i32,
    platform: &dyn Platform,
) -> Ordering {
    let name = || platform.compare_sort_names(&left.name, &right.name);
    match sort_mode {
        1 => left.modified.cmp(&right.modified).then_with(name),
        2 => left.created.cmp(&right.created).then_with(name),
        3 => left.size.cmp(&right.size).then_with(name),
        4 => left.mime.cmp(&right.mime).then_with(name),
        5 => left.random_key.cmp(&right.random_key),
        6 => left.taken.cmp(&right.taken).then_with(name),
        _ => name(),
    }
}

fn detected_format(path: &Path) -> Option<image::ImageFormat> {
    let format = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .format()?;
    // The image crate advertises AVIF but the native decoder is not enabled in
    // this build (see image_document::is_image_path).
    if format == image::ImageFormat::Avif {
        return None;
    }
    format.can_read().then_some(format)
}

fn probe_content(path: &Path) -> ContentProbe {
    if let Some(format) = detected_format(path) {
        return ContentProbe {
            mime: format_mime(format).map(str::to_string),
            decodable: true,
        };
    }
    // Content detection for extension-less SVG files.
    use std::io::Read;
    let mut head = [0u8; 1024];
    let decodable = fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map(|read| {
            String::from_utf8_lossy(&head[..read])
                .to_ascii_lowercase()
                .contains("<svg")
        })
        .unwrap_or(false);
    ContentProbe {
        mime: None,
        decodable,
    }
}

fn mime_for_path(path: &Path, content: Option<&ContentProbe>, detect_content: bool) -> String {
    if detect_content && let Some(mime) = content.and_then(ContentProbe::mime) {
        return mime.to_string();
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

/// Creation-time sort key: use the real creation time when the filesystem
/// exposes it, otherwise fall back to the modification time (same fallback as
/// "Date Taken"), so a volume without birth time still sorts by its best
/// available timestamp instead of silently degenerating to file-name order.
fn created_sort_time(
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
) -> Option<SystemTime> {
    created.or(modified)
}

fn random_key(path: &Path) -> u64 {
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    seed.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests;
