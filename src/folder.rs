//! Folder scanning, sorting and previous/next navigation.

use std::{
    cmp::Ordering,
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{image_document::is_image_path, settings::Settings};

#[derive(Debug, Clone)]
pub struct Folder {
    pub dir: PathBuf,
    entries: Vec<PathBuf>,
    index: usize,
}

impl Folder {
    /// Scan the folder containing `current` and place the cursor on it.
    pub fn scan(current: &Path, settings: &Settings) -> Option<Self> {
        let dir = current.parent().map(Path::to_path_buf).unwrap_or_default();
        let dir = if dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            dir
        };
        let dir = fs::canonicalize(&dir).unwrap_or(dir);
        let current = fs::canonicalize(current).unwrap_or_else(|_| current.to_path_buf());

        let mut entries = Vec::new();
        if let Ok(read_dir) = fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("._") || !path.is_file() {
                    continue;
                }
                if settings.skip_hidden && (name.starts_with('.') || has_hidden_flag(&path)) {
                    continue;
                }
                let matched = is_image_path(&path)
                    || (settings.allow_mime_content_detection && detect_decodable_image(&path));
                if !matched {
                    continue;
                }
                entries.push(path);
            }
        }

        if !entries.iter().any(|path| path == &current) {
            entries.push(current.clone());
        }

        sort_entries(&mut entries, settings);
        let index = entries
            .iter()
            .position(|path| path == &current)
            .unwrap_or(0);

        Some(Self {
            dir,
            entries,
            index,
        })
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

    pub fn current(&self) -> Option<&PathBuf> {
        self.entries.get(self.index)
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

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry == path)
    }
}

fn sort_entries(entries: &mut [PathBuf], settings: &Settings) {
    let mut records: Vec<Record> = entries
        .iter()
        .map(|path| {
            Record::new(
                path,
                settings.sort_mode == 5,
                settings.allow_mime_content_detection,
            )
        })
        .collect();

    let reverse = match settings.sort_mode {
        // qView sorts date and size in descending order unless "descending"
        // is ticked, which flips them into ascending order.
        1..=3 => !settings.sort_descending,
        5 => false,
        _ => settings.sort_descending,
    };

    records.sort_by(|left, right| {
        let ordering = compare_records(left, right, settings.sort_mode);
        if reverse {
            ordering.reverse()
        } else {
            ordering
        }
    });

    for (target, record) in entries.iter_mut().zip(records) {
        *target = record.path;
    }
}

#[derive(Debug)]
struct Record {
    path: PathBuf,
    name: String,
    mime: String,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    size: u64,
    random_key: u64,
}

impl Record {
    fn new(path: &Path, randomize: bool, detect_content: bool) -> Self {
        let metadata = fs::metadata(path).ok();
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mime = mime_for_path(path, detect_content);
        let random_key = if randomize { random_key(path) } else { 0 };
        Self {
            path: path.to_path_buf(),
            name: file_name,
            mime,
            modified: metadata.as_ref().and_then(|meta| meta.modified().ok()),
            created: metadata.as_ref().and_then(|meta| meta.created().ok()),
            size: metadata.map(|meta| meta.len()).unwrap_or(0),
            random_key,
        }
    }
}

fn compare_records(left: &Record, right: &Record, sort_mode: i32) -> Ordering {
    match sort_mode {
        1 => left
            .modified
            .cmp(&right.modified)
            .then_with(|| natural_cmp(&left.name, &right.name)),
        2 => left
            .created
            .cmp(&right.created)
            .then_with(|| natural_cmp(&left.name, &right.name)),
        3 => left
            .size
            .cmp(&right.size)
            .then_with(|| natural_cmp(&left.name, &right.name)),
        4 => left
            .mime
            .cmp(&right.mime)
            .then_with(|| natural_cmp(&left.name, &right.name)),
        5 => left.random_key.cmp(&right.random_key),
        _ => natural_cmp(&left.name, &right.name),
    }
}

fn has_hidden_flag(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const UF_HIDDEN: u32 = 0x8000;
        fs::metadata(path)
            .map(|metadata| metadata.st_flags() & UF_HIDDEN != 0)
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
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
        && let Some(mime) = format_mime(format)
    {
        return mime.to_string();
    }
    mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

fn format_mime(format: image::ImageFormat) -> Option<&'static str> {
    match format {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::WebP => Some("image/webp"),
        image::ImageFormat::Tiff => Some("image/tiff"),
        image::ImageFormat::Bmp => Some("image/bmp"),
        image::ImageFormat::Ico => Some("image/x-icon"),
        image::ImageFormat::Pnm => Some("image/x-portable-anymap"),
        image::ImageFormat::Tga => Some("image/x-tga"),
        image::ImageFormat::Hdr => Some("image/vnd.radiance"),
        image::ImageFormat::OpenExr => Some("image/x-exr"),
        image::ImageFormat::Farbfeld => Some("image/x-farbfeld"),
        image::ImageFormat::Qoi => Some("image/qoi"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn locale_natural_cmp(left: &str, right: &str) -> Ordering {
    use core_foundation_sys::{
        base::{CFRelease, kCFAllocatorDefault},
        string::{
            CFStringCompare, CFStringCreateWithBytes, kCFCompareLocalized, kCFCompareNumerically,
            kCFStringEncodingUTF8,
        },
    };

    if left.is_empty() || right.is_empty() {
        return fallback_natural_cmp(left, right);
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
            return fallback_natural_cmp(left, right);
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

#[cfg(not(target_os = "macos"))]
fn locale_natural_cmp(left: &str, right: &str) -> Ordering {
    fallback_natural_cmp(left, right)
}

/// Natural ordering helper used on platforms without a native collator.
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

/// Locale-aware natural ordering (QCollator-compatible on macOS).
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    locale_natural_cmp(left, right)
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

    #[test]
    fn natural_sort_orders_numbers_by_value() {
        assert_eq!(natural_cmp("img2.png", "img10.png"), Ordering::Less);
        assert_eq!(natural_cmp("img10.png", "img2.png"), Ordering::Greater);
        assert_eq!(natural_cmp("b", "a"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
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
        let bytes = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg")).unwrap();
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
}
