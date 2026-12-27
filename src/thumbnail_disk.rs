//! On-disk cache for thumbnails decoded from network folders.
//!
//! Local folders re-decode a tile in microseconds (JPEG DCT or PNG row
//! streaming), so they stay fully in-process; writing them here would only wear
//! the SSD. A network tile costs a full round trip, so a decoded tile stays on
//! disk for five days: scrolling back, or reopening a share seen earlier in the
//! week, skips the transfer. The guide page's recent strip goes one step
//! further and stores its tile under a key without the mtime
//! ([`load_recent`] / [`store_recent`]), so coming back to the guide page
//! serves the icon from disk without even a `stat` on the share until the
//! five-day entry expires.
//!
//! Entries are raw pixels, not PNG: the decoded bytes already live in the
//! window's working colour space (Display P3 on macOS), and feeding a PNG back
//! through the decode pipeline would convert them a second time. Raw bytes keep
//! the round trip lossless and turn a hit into one file read.
//!
//! Disk use is bounded twice — the five-day TTL and a byte cap — and both are
//! enforced by a sweep that only ever runs on a background thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};

use crate::image_document::ColorSpaceMode;
use crate::platform;

/// How long an unused tile stays on disk: five days. Long enough that the
/// guide page's recent strip does not touch a share every time the app opens,
/// short enough that edited or removed files are eventually refreshed.
const TTL: Duration = Duration::from_secs(5 * 24 * 60 * 60);
/// Hard cap for the whole directory; the sweep evicts the oldest entries.
const MAX_BYTES: u64 = 48 * 1024 * 1024;
/// Entry cap so a folder of tiny tiles cannot exhaust inodes.
const MAX_FILES: usize = 4096;
/// Stores between sweeps. The first store of a process sweeps too, which is
/// where entries left by a previous run are cleared out.
const SWEEP_EVERY: u64 = 128;
const MAGIC: &[u8; 4] = b"PVTH";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 16;

/// Load a cached tile for a network folder, if one exists and is fresh.
///
/// Returns `None` for local folders, so callers can call it unconditionally.
pub(super) fn load(
    path: &Path,
    modified: SystemTime,
    device: u32,
    mode: ColorSpaceMode,
) -> Option<Arc<RenderImage>> {
    if !network_directory(path) {
        return None;
    }
    let dir = cache_dir()?;
    load_from(&dir, &key(path, modified, device, mode))
}

/// Load the guide page's recent-strip tile for a network file.
///
/// This entry is keyed by path alone (no mtime), so a hit needs no `stat` on
/// the share and no knowledge of when the file last changed. It is still
/// subject to the five-day [`TTL`], and a hit refreshes that deadline.
pub(crate) fn load_recent(
    path: &Path,
    device: u32,
    mode: ColorSpaceMode,
) -> Option<Arc<RenderImage>> {
    if !network_directory(path) {
        return None;
    }
    let dir = cache_dir()?;
    load_from(&dir, &path_key(path, device, mode))
}

/// The filesystem half of [`load`], separated so it can be tested against a
/// scratch directory.
fn load_from(dir: &Path, key: &str) -> Option<Arc<RenderImage>> {
    let file = dir.join(key);
    let meta = std::fs::metadata(&file).ok()?;
    let used = meta.modified().ok()?;
    if SystemTime::now().duration_since(used).unwrap_or_default() > TTL {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    let bytes = std::fs::read(&file).ok()?;
    let (width, height, pixels) = decode(&bytes)?;
    let buffer = RgbaImage::from_raw(width, height, pixels.to_vec())?;
    // The TTL counts time since the last *use*, so a hit refreshes the file
    // timestamp. Best effort: a read-only cache directory still serves hits.
    if let Ok(handle) = std::fs::File::open(&file) {
        let _ = handle.set_modified(SystemTime::now());
    }
    crate::log_debug!("thumbnail disk hit: {}", file.display());
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

/// Keep a decoded tile for a network folder. Runs on a background thread, right
/// after the decode produced the image and before its pixels reach the atlas.
pub(super) fn store(
    path: &Path,
    modified: SystemTime,
    device: u32,
    mode: ColorSpaceMode,
    image: &RenderImage,
) {
    if !network_directory(path) {
        return;
    }
    let Some(dir) = cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if store_into(&dir, &key(path, modified, device, mode), image) {
        maybe_sweep(&dir);
    }
}

/// Keep the guide page's recent-strip tile for a network file under the
/// path-only key (five-day TTL, same as any other network tile).
pub(crate) fn store_recent(path: &Path, device: u32, mode: ColorSpaceMode, image: &RenderImage) {
    if !network_directory(path) {
        return;
    }
    let Some(dir) = cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if store_into(&dir, &path_key(path, device, mode), image) {
        maybe_sweep(&dir);
    }
}

/// The filesystem half of [`store`]; `false` when nothing was written.
fn store_into(dir: &Path, key: &str, image: &RenderImage) -> bool {
    let Some(pixels) = image.as_bytes(0) else {
        return false;
    };
    let size = image.size(0);
    let (Ok(width), Ok(height)) = (u32::try_from(size.width.0), u32::try_from(size.height.0))
    else {
        return false;
    };
    if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
        return false;
    }
    std::fs::write(dir.join(key), encode(width, height, pixels)).is_ok()
}

/// Cache directory for this app, never created here (a miss must not touch the
/// disk on a share that turns out to be read-only).
fn cache_dir() -> Option<PathBuf> {
    let base = platform::current().cache_dir()?;
    Some(
        base.join(crate::settings::CONFIG_DIR_NAME)
            .join("thumbs-v1"),
    )
}

/// Whether a file's folder lives on a network volume, memoized per folder.
///
/// `Platform::is_network_path` can read the mount table on Linux, so it must
/// not run once per visible tile; a directory's answer does not change while
/// the app runs.
pub(crate) fn network_directory(path: &Path) -> bool {
    static DIRS: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let Some(dir) = path.parent() else {
        return false;
    };
    let dir = dir.to_path_buf();
    let dirs = DIRS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = dirs.lock()
        && let Some(cached) = map.get(&dir)
    {
        return *cached;
    }
    let network = platform::current().is_network_path(&dir);
    if let Ok(mut map) = dirs.lock() {
        if map.len() >= 256 {
            map.clear();
        }
        map.insert(dir, network);
    }
    network
}

/// Stable file name for one tile. FNV-1a over every input that changes the
/// pixels: path, mtime, device edge and colour mode.
fn key(path: &Path, modified: SystemTime, device: u32, mode: ColorSpaceMode) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(path.as_os_str().as_encoded_bytes());
    let since = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    feed(&since.as_secs().to_le_bytes());
    feed(&since.subsec_nanos().to_le_bytes());
    feed(&device.to_le_bytes());
    feed(&[mode as u8]);
    format!("{hash:016x}.pvth")
}

/// File name for the guide page's recent-strip entry. Same hash inputs as
/// [`key`] except the mtime is deliberately left out, so a fresh entry can be
/// found by path without first statting the file on the share. The `r` prefix
/// keeps the two namespaces apart and makes the files recognisable on disk.
fn path_key(path: &Path, device: u32, mode: ColorSpaceMode) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(path.as_os_str().as_encoded_bytes());
    feed(&device.to_le_bytes());
    feed(&[mode as u8]);
    format!("r{hash:016x}.pvth")
}

fn encode(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + pixels.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(pixels);
    out
}

/// Header plus pixels, or `None` for a truncated, foreign or corrupt file.
fn decode(bytes: &[u8]) -> Option<(u32, u32, &[u8])> {
    if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if version != VERSION {
        return None;
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    let pixels = &bytes[HEADER_LEN..];
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || pixels.len() != expected {
        return None;
    }
    Some((width, height, pixels))
}

fn maybe_sweep(dir: &Path) {
    static STORES: AtomicU64 = AtomicU64::new(0);
    let count = STORES.fetch_add(1, Ordering::Relaxed) + 1;
    if count != 1 && !count.is_multiple_of(SWEEP_EVERY) {
        return;
    }
    sweep(dir);
}

/// Delete expired entries, then evict oldest-first until both caps hold.
fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut live: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if now.duration_since(used).unwrap_or_default() > TTL {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        bytes = bytes.saturating_add(meta.len());
        live.push((entry.path(), used, meta.len()));
    }
    if bytes <= MAX_BYTES && live.len() <= MAX_FILES {
        return;
    }
    live.sort_by_key(|(_, used, _)| *used);
    let mut count = live.len();
    for (path, _, len) in live {
        if bytes <= MAX_BYTES && count <= MAX_FILES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            bytes = bytes.saturating_sub(len);
            count -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn key_is_stable_and_distinguishes_every_input() {
        let path = Path::new("/mnt/share/a.jpg");
        let base = key(path, stamp(1_000), 80, ColorSpaceMode::AutoDetect);
        assert_eq!(
            base,
            key(path, stamp(1_000), 80, ColorSpaceMode::AutoDetect)
        );
        assert_ne!(
            base,
            key(
                Path::new("/mnt/share/b.jpg"),
                stamp(1_000),
                80,
                ColorSpaceMode::AutoDetect
            )
        );
        assert_ne!(
            base,
            key(path, stamp(1_001), 80, ColorSpaceMode::AutoDetect)
        );
        assert_ne!(
            base,
            key(path, stamp(1_000), 128, ColorSpaceMode::AutoDetect)
        );
        assert_ne!(base, key(path, stamp(1_000), 80, ColorSpaceMode::Srgb));
        assert!(base.ends_with(".pvth"));
    }

    #[test]
    fn recent_path_key_ignores_mtime_and_distinguishes_every_input() {
        let path = Path::new("/mnt/share/a.jpg");
        let base = path_key(path, 80, ColorSpaceMode::AutoDetect);
        assert_eq!(
            base,
            path_key(path, 80, ColorSpaceMode::AutoDetect),
            "the key must be stable"
        );
        assert_ne!(
            base,
            path_key(
                Path::new("/mnt/share/b.jpg"),
                80,
                ColorSpaceMode::AutoDetect
            )
        );
        assert_ne!(base, path_key(path, 128, ColorSpaceMode::AutoDetect));
        assert_ne!(base, path_key(path, 80, ColorSpaceMode::Srgb));
        assert!(base.starts_with('r'));
        assert!(base.ends_with(".pvth"));
        // A stat-free recent tile and an mtime-keyed tile never collide.
        assert_ne!(
            base,
            key(path, stamp(1_000), 80, ColorSpaceMode::AutoDetect)
        );
    }

    #[test]
    fn a_recent_tile_round_trips_without_an_mtime() {
        let dir = scratch("recent");
        let image = tile();
        let entry = path_key(
            Path::new("/mnt/share/a.jpg"),
            80,
            ColorSpaceMode::AutoDetect,
        );
        assert!(store_into(&dir, &entry, &image));
        let loaded = load_from(&dir, &entry).expect("cache hit");
        assert_eq!(loaded.as_bytes(0).unwrap(), image.as_bytes(0).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_tile_ttl_is_five_days() {
        assert_eq!(TTL, Duration::from_secs(5 * 24 * 60 * 60));
    }

    #[test]
    fn entry_round_trips_pixels_and_rejects_corruption() {
        let pixels: Vec<u8> = (0..3 * 2 * 4).map(|value| value as u8).collect();
        let bytes = encode(3, 2, &pixels);
        let (width, height, decoded) = decode(&bytes).expect("header");
        assert_eq!((width, height), (3, 2));
        assert_eq!(decoded, pixels.as_slice());

        let mut truncated = bytes.clone();
        truncated.truncate(bytes.len() - 1);
        assert!(decode(&truncated).is_none());

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(decode(&bad_magic).is_none());

        let mut bad_version = bytes;
        bad_version[4] = VERSION as u8 + 1;
        assert!(decode(&bad_version).is_none());
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "picviewer-thumbs-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tile() -> RenderImage {
        let pixels: Vec<u8> = (0..2 * 2 * 4).map(|value| value as u8 * 3).collect();
        RenderImage::new(vec![Frame::new(RgbaImage::from_raw(2, 2, pixels).unwrap())])
    }

    /// Backdate a cache file. Returns `false` when the environment forbids
    /// `utimensat` (some sandboxes return EPERM), so the caller can skip the
    /// timestamp-dependent case instead of reporting a spurious failure.
    fn backdate(path: &std::path::Path, when: SystemTime) -> bool {
        // Windows needs FILE_WRITE_ATTRIBUTES to set a timestamp, so the
        // handle has to be opened for writing; a read-only one fails with
        // ERROR_ACCESS_DENIED (Unix accepts either).
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        match file.set_modified(when) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => false,
            Err(error) => panic!("could not backdate {}: {error}", path.display()),
        }
    }

    #[test]
    fn a_stored_tile_round_trips_through_the_filesystem() {
        let dir = scratch("roundtrip");
        let image = tile();
        assert!(store_into(&dir, "tile.pvth", &image));
        let loaded = load_from(&dir, "tile.pvth").expect("cache hit");
        assert_eq!(loaded.size(0).width.0, 2);
        assert_eq!(loaded.size(0).height.0, 2);
        assert_eq!(loaded.as_bytes(0).unwrap(), image.as_bytes(0).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_expired_tile_is_a_miss_and_gets_deleted() {
        let dir = scratch("expired");
        assert!(store_into(&dir, "old.pvth", &tile()));
        let file = dir.join("old.pvth");
        let long_ago = SystemTime::now() - TTL - Duration::from_secs(60);
        if !backdate(&file, long_ago) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        assert!(load_from(&dir, "old.pvth").is_none());
        assert!(!file.exists(), "an expired entry is removed on the miss");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sweep_drops_expired_files_and_keeps_fresh_ones() {
        let dir = scratch("sweep");
        assert!(store_into(&dir, "fresh.pvth", &tile()));
        assert!(store_into(&dir, "stale.pvth", &tile()));
        let long_ago = SystemTime::now() - TTL - Duration::from_secs(60);
        if !backdate(&dir.join("stale.pvth"), long_ago) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        sweep(&dir);
        assert!(dir.join("fresh.pvth").exists());
        assert!(!dir.join("stale.pvth").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
