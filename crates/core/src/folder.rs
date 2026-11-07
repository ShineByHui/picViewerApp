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

use crate::{
    image_document::is_image_path,
    platform::{self, Platform, SortName},
    settings::Settings,
};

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
        // Date/size sorting needs `stat` for its key. Hidden detection needs it
        // too, but on a network share one round-trip per entry costs
        // milliseconds and large folders take seconds, so there the platform
        // flag check falls back to the file name.
        let needs_metadata = scan_needs_metadata(
            settings,
            platform.hidden_needs_metadata(),
            platform.is_network_path(&dir),
        );
        let mut read_error: Option<FolderReadError> = None;
        let mut candidates: Vec<ScanCandidate> = Vec::new();
        match fs::read_dir(&dir) {
            Ok(read_dir) => {
                for (index, entry) in read_dir.enumerate() {
                    if index % 256 == 0 && cancelled.load(AtomicOrdering::Relaxed) {
                        return None;
                    }
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(error) => {
                            read_error.get_or_insert_with(|| FolderReadError::from_io(error));
                            continue;
                        }
                    };
                    let path = entry.path();
                    let name = entry.file_name();
                    // `OsStr::as_encoded_bytes` avoids a lossy String per entry
                    // just to skip macOS resource forks.
                    if name.as_encoded_bytes().starts_with(b"._") {
                        continue;
                    }
                    let file_type = entry.file_type().ok();
                    // Follow symlinks, like `Path::is_file` did, so linked images
                    // stay in the folder listing.
                    let is_file = match &file_type {
                        Some(file_type) if !file_type.is_symlink() => file_type.is_file(),
                        _ => path.is_file(),
                    };
                    if !is_file {
                        continue;
                    }
                    // Extension filtering is free; do it before `stat` so
                    // non-image files in a photo folder never pay for metadata.
                    let extension_match = is_image_path(&path);
                    if !extension_match && !settings.allow_mime_content_detection {
                        continue;
                    }
                    candidates.push(ScanCandidate {
                        path,
                        extension_match,
                        metadata: None,
                    });
                }
            }
            Err(error) => read_error = Some(FolderReadError::from_io(error)),
        }
        if cancelled.load(AtomicOrdering::Relaxed) {
            return None;
        }
        let total = candidates.len();
        if total > 0 {
            progress(0, total);
        }
        if needs_metadata {
            if !read_metadata_parallel(&mut candidates, cancelled, progress) {
                return None;
            }
        }
        let mut entries: Vec<ScanEntry> = Vec::with_capacity(candidates.len() + 1);
        for (index, candidate) in candidates.into_iter().enumerate() {
            if index % 256 == 0 && cancelled.load(AtomicOrdering::Relaxed) {
                return None;
            }
            if (index + 1) % 256 == 0 {
                progress(index + 1, total);
            }
            if settings.skip_hidden
                && platform.is_hidden_with_metadata(&candidate.path, candidate.metadata.as_ref())
            {
                continue;
            }
            let matched = candidate.extension_match
                || (settings.allow_mime_content_detection
                    && detect_decodable_image(&candidate.path));
            if !matched {
                continue;
            }
            entries.push(ScanEntry {
                path: candidate.path,
                metadata: candidate.metadata,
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
            let metadata = if needs_metadata {
                fs::metadata(&current).ok()
            } else {
                None
            };
            entries.push(ScanEntry {
                path: current.clone(),
                metadata,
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

        // Capture the directory signature after reading it, so a later
        // revalidation compares against the listing that was actually scanned.
        let dir_modified = fs::metadata(&dir).and_then(|meta| meta.modified()).ok();

        Some(Self {
            dir,
            entries: entries.into_iter().map(|entry| entry.path).collect(),
            index,
            dir_modified,
            read_error,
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
                    self.index = 0;
                    None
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
                    self.index = len - 1;
                    None
                }
            }
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| path_matches(entry, path))
    }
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
    matches!(settings.sort_mode, 1..=3)
        || (settings.skip_hidden && hidden_uses_metadata && !network)
}

/// An entry that passed the cheap checks and may need metadata.
struct ScanCandidate {
    path: PathBuf,
    /// Matched by extension; no content probe is needed for these.
    extension_match: bool,
    metadata: Option<fs::Metadata>,
}

/// Read metadata for scan candidates, using a few threads for large folders.
///
/// Date/size sorting and the hidden flag can both need one `stat` per image.
/// A serial pass over a large network folder takes seconds, while SMB/NFS
/// handle several outstanding lookups well; small folders stay on one thread
/// to avoid the overhead.
fn read_metadata_parallel(
    candidates: &mut [ScanCandidate],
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
            candidate.metadata = fs::metadata(&candidate.path).ok();
            if (index + 1) % PROGRESS_STEP == 0 || index + 1 == total {
                progress(index + 1, total);
            }
        }
        return true;
    }
    let chunk_size = total.div_ceil(threads);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in candidates.chunks_mut(chunk_size) {
            let length = chunk.len();
            let handle = scope.spawn(move || {
                for candidate in chunk {
                    if cancelled.load(AtomicOrdering::Relaxed) {
                        break;
                    }
                    candidate.metadata = fs::metadata(&candidate.path).ok();
                }
            });
            handles.push((handle, length));
        }
        let mut done = 0;
        let mut complete = true;
        for (handle, length) in handles {
            if handle.join().is_err() {
                complete = false;
            }
            done += length;
            progress(done.min(total), total);
            if cancelled.load(AtomicOrdering::Relaxed) {
                complete = false;
            }
        }
        complete
    })
}

/// A directory entry together with the metadata the scan already read.
struct ScanEntry {
    path: PathBuf,
    metadata: Option<fs::Metadata>,
}

fn sort_entries(entries: &mut Vec<ScanEntry>, settings: &Settings) {
    let platform = platform::current();
    let records: Vec<Record> = entries
        .iter()
        .map(|entry| {
            Record::new(
                &entry.path,
                entry.metadata.as_ref(),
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
        1..=3 => !settings.sort_descending,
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
    size: u64,
    random_key: u64,
}

impl Record {
    /// Build only the key the active sort mode compares on: name sorting must
    /// not pay for `mtime`/MIME work, and random sorting needs neither.
    fn new(
        path: &Path,
        metadata: Option<&fs::Metadata>,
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
            mime_for_path(path, detect_content)
        } else {
            String::new()
        };
        let metadata = if matches!(sort_mode, 1..=3) {
            metadata
        } else {
            None
        };
        let random_key = if sort_mode == 5 { random_key(path) } else { 0 };
        Self {
            name,
            mime,
            modified: metadata.and_then(|meta| meta.modified().ok()),
            created: metadata.and_then(|meta| meta.created().ok()),
            size: metadata.map(|meta| meta.len()).unwrap_or(0),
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

fn detect_decodable_image(path: &Path) -> bool {
    if detected_format(path).is_some() {
        return true;
    }
    // Content detection for extension-less SVG files.
    use std::io::Read;
    let mut head = [0u8; 1024];
    fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map(|read| {
            String::from_utf8_lossy(&head[..read])
                .to_ascii_lowercase()
                .contains("<svg")
        })
        .unwrap_or(false)
}

fn mime_for_path(path: &Path, detect_content: bool) -> String {
    if detect_content
        && let Some(format) = detected_format(path)
        && let Some(mime) = crate::image_document::format_mime(format)
    {
        return mime.to_string();
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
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
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "picviewer-folder-test-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, AtomicOrdering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(fs::canonicalize(&path).unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn touch(&self, name: &str, contents: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn scan_preserves_symlink_paths() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new();
        let real = dir.touch("real.jpg", b"x");
        let link = dir.path().join("link.jpg");
        symlink(&real, &link).unwrap();

        let folder = Folder::scan(&link, &Settings::default()).unwrap();
        assert_eq!(folder.current().map(PathBuf::as_path), Some(link.as_path()));
        assert!(folder.entries().iter().any(|entry| entry == &link));
    }

    #[test]
    fn select_moves_the_cursor_to_an_existing_entry() {
        let dir = TempDir::new();
        let a = dir.touch("a.png", b"x");
        let b = dir.touch("b.png", b"x");
        let mut folder = Folder::scan(&a, &Settings::default()).unwrap();

        assert!(folder.select(&b));
        assert_eq!(folder.current(), Some(&b));
        assert!(!folder.select(Path::new("/definitely-not-in-this-folder.png")));
        assert_eq!(folder.current(), Some(&b));
    }

    #[test]
    fn directory_for_resolves_the_parent_directory() {
        let dir = TempDir::new();
        let image = dir.touch("photo.png", b"x");
        assert_eq!(Folder::directory_for(&image), dir.path());
    }

    #[test]
    fn scans_a_directory_and_selects_the_first_image() {
        let dir = TempDir::new();
        dir.touch("b.png", b"x");
        dir.touch("a.png", b"x");
        let folder = Folder::scan_directory(dir.path(), &Settings::default()).unwrap();
        assert_eq!(folder.len(), 2);
        assert_eq!(folder.current().unwrap().file_name().unwrap(), "a.png");
    }

    #[test]
    fn scans_filters_and_sorts_by_name() {
        let dir = TempDir::new();
        let current = dir.touch("img10.png", b"x");
        dir.touch("img2.png", b"x");
        dir.touch("apple.png", b"x");
        dir.touch("notes.txt", b"x");
        dir.touch(".hidden.png", b"x");
        dir.touch("._cover.jpg", b"x");

        let folder = Folder::scan(&current, &Settings::default()).unwrap();
        let names: Vec<_> = folder
            .entries()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["apple.png", "img2.png", "img10.png"]);
        assert_eq!(folder.current().unwrap(), &current);
        assert_eq!(folder.index(), 2);
    }

    #[test]
    fn navigates_with_and_without_looping() {
        let dir = TempDir::new();
        let one = dir.touch("1.png", b"x");
        dir.touch("2.png", b"x");
        let three = dir.touch("3.png", b"x");

        let mut folder = Folder::scan(&one, &Settings::default()).unwrap();
        assert_eq!(folder.step(1, false).unwrap(), dir.path().join("2.png"));
        assert_eq!(folder.step(1, false).unwrap(), three);
        assert!(folder.step(1, false).is_none());
        assert_eq!(folder.step(1, true).unwrap(), one);
        assert_eq!(folder.step(-1, true).unwrap(), three);

        assert_eq!(folder.first().unwrap(), one);
        assert_eq!(folder.last().unwrap(), three);
    }

    #[test]
    fn peek_does_not_move_the_cursor() {
        let dir = TempDir::new();
        let one = dir.touch("1.png", b"x");
        let two = dir.touch("2.png", b"x");
        let folder = Folder::scan(&one, &Settings::default()).unwrap();
        assert_eq!(folder.peek(1, false).unwrap(), &two);
        assert_eq!(folder.peek(-1, false), None);
        assert_eq!(folder.peek(-1, true).unwrap(), &two);
        assert_eq!(folder.index(), 0);
    }

    #[test]
    fn sorts_by_size_and_descending() {
        let dir = TempDir::new();
        let small = dir.touch("small.png", b"1");
        let large = dir.touch("large.png", &[0u8; 100]);
        let settings = Settings {
            sort_mode: 3,
            ..Default::default()
        };
        let folder = Folder::scan(&small, &settings).unwrap();
        // qView's default (not "descending") puts the largest first.
        assert_eq!(folder.entries()[0], large);
        assert_eq!(folder.entries()[1], small);

        let settings = Settings {
            sort_mode: 3,
            sort_descending: true,
            ..Default::default()
        };
        let folder = Folder::scan(&small, &settings).unwrap();
        assert_eq!(folder.entries()[0], small);
        assert_eq!(folder.entries()[1], large);
    }

    #[test]
    fn sorts_by_type_using_mime_type() {
        let dir = TempDir::new();
        let current = dir.touch("photo.jpg", b"x");
        dir.touch("photo.png", b"x");
        let settings = Settings {
            sort_mode: 4,
            ..Default::default()
        };
        let folder = Folder::scan(&current, &settings).unwrap();
        assert_eq!(
            folder
                .entries()
                .iter()
                .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            ["photo.jpg", "photo.png"]
        );

        let settings = Settings {
            sort_mode: 4,
            sort_descending: true,
            ..Default::default()
        };
        let folder = Folder::scan(&current, &settings).unwrap();
        assert_eq!(folder.entries()[0], dir.path().join("photo.png"));
    }

    #[test]
    fn optionally_detects_images_from_content() {
        let dir = TempDir::new();
        let current = dir.touch("current.png", b"x");
        let bytes = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg")).unwrap();
        let extensionless = dir.touch("extensionless", &bytes);

        let folder = Folder::scan(&current, &Settings::default()).unwrap();
        assert!(!folder.entries().contains(&extensionless));

        let settings = Settings {
            allow_mime_content_detection: true,
            ..Default::default()
        };
        let folder = Folder::scan(&current, &settings).unwrap();
        assert!(folder.entries().contains(&extensionless));
    }

    #[test]
    fn remove_current_follows_after_delete_mode() {
        let dir = TempDir::new();
        let one = dir.touch("1.png", b"x");
        let two = dir.touch("2.png", b"x");
        let three = dir.touch("3.png", b"x");

        let mut folder = Folder::scan(&two, &Settings::default()).unwrap();
        assert_eq!(folder.remove_current(2, false).unwrap(), three);
        assert_eq!(folder.entries(), &[one.clone(), three.clone()]);

        let mut folder = Folder::scan(&two, &Settings::default()).unwrap();
        assert_eq!(folder.remove_current(0, false).unwrap(), one);
        assert_eq!(folder.remove_current(1, false), None);

        let mut folder = Folder::scan(&three, &Settings::default()).unwrap();
        assert_eq!(folder.remove_current(2, true).unwrap(), one);
    }

    #[test]
    fn random_navigation_changes_file() {
        let dir = TempDir::new();
        let one = dir.touch("1.png", b"x");
        dir.touch("2.png", b"x");
        dir.touch("3.png", b"x");
        let mut folder = Folder::scan(&one, &Settings::default()).unwrap();
        let before = folder.index();
        let path = folder.random().unwrap();
        assert_ne!(folder.index(), before);
        assert!(folder.entries().contains(&path));
    }

    #[test]
    fn read_error_keeps_the_os_error_kind() {
        let error =
            FolderReadError::from_io(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(error.kind, std::io::ErrorKind::PermissionDenied);
        assert!(!error.message.is_empty());
    }

    #[test]
    fn scan_reports_progress_and_honours_cancellation() {
        let dir = TempDir::new();
        for index in 0..40 {
            dir.touch(&format!("img{index:02}.png"), b"x");
        }
        let current = dir.path().join("img00.png");

        let cancelled = AtomicBool::new(false);
        let mut last = None;
        let folder = Folder::scan_with_progress(
            &current,
            &Settings::default(),
            &cancelled,
            &mut |done, total| last = Some((done, total)),
        )
        .unwrap();
        assert_eq!(folder.len(), 40);
        assert_eq!(last, Some((40, 40)));

        let cancelled = AtomicBool::new(true);
        assert!(
            Folder::scan_with_progress(&current, &Settings::default(), &cancelled, &mut |_, _| {})
                .is_none()
        );
    }

    #[test]
    fn matches_entries_case_insensitively() {
        let dir = TempDir::new();
        let actual = dir.touch("Photo.PNG", b"x");
        dir.touch("other.png", b"x");
        let requested = dir.path().join("photo.png");

        let folder = Folder::scan(&requested, &Settings::default()).unwrap();
        assert_eq!(folder.len(), 2);
        assert_eq!(folder.current(), Some(&actual));
        assert!(folder.contains(&requested));

        let mut folder = Folder::scan(&actual, &Settings::default()).unwrap();
        assert!(folder.select(&requested));
        assert_eq!(folder.current(), Some(&actual));
    }

    #[test]
    fn scan_captures_the_directory_signature() {
        let dir = TempDir::new();
        let current = dir.touch("photo.png", b"x");
        let folder = Folder::scan(&current, &Settings::default()).unwrap();
        assert!(folder.dir_modified().is_some());
    }

    #[test]
    fn scan_reports_a_directory_it_cannot_read() {
        let missing = std::env::temp_dir().join(format!(
            "picviewer-folder-missing-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        let current = missing.join("photo.png");
        let folder = Folder::scan(&current, &Settings::default()).unwrap();

        assert!(folder.read_error().is_some());
        assert_eq!(folder.len(), 1);
        assert_eq!(
            folder.current().cloned(),
            Some(std::path::absolute(&current).unwrap())
        );
    }

    #[test]
    fn parallel_metadata_keeps_hidden_filtering_and_size_order() {
        let dir = TempDir::new();
        dir.touch(".hidden.png", b"x");
        for index in 0..40 {
            dir.touch(&format!("img{index:02}.png"), &vec![0u8; index + 1]);
        }
        let current = dir.path().join("img00.png");
        let settings = Settings {
            sort_mode: 3,
            ..Default::default()
        };
        let folder = Folder::scan(&current, &settings).unwrap();

        // The hidden file is filtered after the parallel metadata pass.
        assert_eq!(folder.len(), 40);
        assert_eq!(folder.entries()[0], dir.path().join("img39.png"));
    }

    #[test]
    fn name_sorts_skip_hidden_metadata_on_network_shares() {
        let settings = Settings {
            skip_hidden: true,
            ..Default::default()
        };
        // Local volume: the hidden flag needs a stat.
        assert!(scan_needs_metadata(&settings, true, false));
        // Network share: fall back to the file name instead.
        assert!(!scan_needs_metadata(&settings, true, true));
        // Platforms whose hidden check is name-only never stat for it.
        assert!(!scan_needs_metadata(&settings, false, false));

        // Date/size sorts need the metadata for their key regardless.
        let by_size = Settings {
            sort_mode: 3,
            skip_hidden: true,
            ..Default::default()
        };
        assert!(scan_needs_metadata(&by_size, true, true));
    }
}
