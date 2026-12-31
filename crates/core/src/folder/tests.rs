//! Folder scanning, sorting and navigation tests.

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
fn scan_records_the_volume_network_flag() {
    let dir = TempDir::new();
    dir.touch("a.png", b"x");
    let expected = crate::platform::current().is_network_path(dir.path());
    let folder = Folder::scan_directory(dir.path(), &Settings::default()).unwrap();
    assert_eq!(
        folder.is_network(),
        expected,
        "the folder must carry the scan-time platform answer for its directory"
    );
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
    let bytes =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/demo.jpg")).unwrap();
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

    // Deleting the first file with Move Back keeps the new first file:
    // qView's goToFile(previous) clamps to index 0 instead of clearing.
    let mut folder = Folder::scan(&one, &Settings::default()).unwrap();
    assert_eq!(folder.remove_current(0, false).unwrap(), two);

    // Deleting the last file with Move Forward keeps the new last file.
    let mut folder = Folder::scan(&three, &Settings::default()).unwrap();
    assert_eq!(folder.remove_current(2, false).unwrap(), two);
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

#[test]
fn find_matches_ignores_case_and_matches_the_file_name_only() {
    let dir = TempDir::new();
    dir.touch("Alpha.JPG", b"x");
    dir.touch("beta.png", b"x");
    dir.touch("全家福.jpg", b"x");
    let folder = Folder::scan(&dir.path().join("Alpha.JPG"), &Settings::default()).unwrap();

    let names = |query: &str| -> Vec<String> {
        folder
            .find_matches(query, 10)
            .into_iter()
            .map(|index| {
                folder.entries()[index]
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    };

    assert_eq!(names("alpha"), vec!["Alpha.JPG".to_string()]);
    // A substring, not just a prefix.
    assert_eq!(names("PH"), vec!["Alpha.JPG".to_string()]);
    // Non-ASCII names go through the same lowercasing path.
    assert_eq!(names("全家"), vec!["全家福.jpg".to_string()]);
    // An empty query must not dump the whole folder.
    assert!(names("").is_empty());
    assert!(names("   ").is_empty());
    assert!(names("missing").is_empty());
}

#[test]
fn find_matches_stops_at_the_limit() {
    let dir = TempDir::new();
    dir.touch("a-one.png", b"x");
    dir.touch("a-two.png", b"x");
    dir.touch("a-three.png", b"x");
    let folder = Folder::scan(&dir.path().join("a-one.png"), &Settings::default()).unwrap();

    assert_eq!(folder.find_matches("a-", 2).len(), 2);
    assert_eq!(folder.find_matches("a-", 0).len(), 0);
    assert_eq!(folder.find_matches("a-", 10).len(), 3);
}

#[test]
fn ascii_names_match_whatever_the_case_of_either_side() {
    let dir = TempDir::new();
    dir.touch("Holiday-2019.JPG", b"x");
    let folder = Folder::scan(&dir.path().join("Holiday-2019.JPG"), &Settings::default()).unwrap();

    for query in ["holiday", "HOLIDAY", "Holiday", "DAY-2019", "y-2"] {
        assert_eq!(
            folder.find_matches(query, 8).len(),
            1,
            "{query} should match through the byte-wise path"
        );
    }
    // A non-ASCII needle never matches an ASCII name, even though the byte
    // comparison is case-insensitive.
    assert!(folder.find_matches("假日", 8).is_empty());
}

#[test]
fn byte_comparison_needs_the_whole_needle_to_fit() {
    assert!(contains_ignore_ascii_case(b"abc", b""));
    assert!(contains_ignore_ascii_case(b"abc", b"ABC"));
    assert!(contains_ignore_ascii_case(b"xABCy", b"abc"));
    assert!(
        !contains_ignore_ascii_case(b"ab", b"abc"),
        "needle longer than the name"
    );
    assert!(!contains_ignore_ascii_case(b"abc", b"abd"));
    // Multi-byte characters must not produce a false hit on a partial byte
    // sequence: 0xC3 0xA9 is "é", and "e" is not inside it.
    assert!(!contains_ignore_ascii_case("é".as_bytes(), b"e"));
}
