//! Per-directory scan cache for network folders.
//!
//! Reading EXIF capture times (and content MIME probes when enabled) costs a
//! file open plus header reads per image — expensive on SMB. The results are
//! cached per directory on the local disk, keyed by file name + size + mtime,
//! so re-opening the folder, restarting the app or changing sort order skips
//! the per-file reads. Entries that no longer match are simply reprobed.
//!
//! Only network folders use this cache (see `Folder::scan_with_progress`), the
//! same split as the network thumbnail disk cache. The cache lives in its own
//! `scan-v1` directory with its own byte/file caps so it never evicts decoded
//! thumbnails.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 4] = b"PVSC";
const VERSION: u32 = 1;
/// Unused directory indexes are removed after two weeks; each open rewrites a
/// dirty index and refreshes its timestamp.
const TTL: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_FILES: usize = 256;
/// Stores between sweeps of the cache directory.
const SWEEP_EVERY: u64 = 32;
const MAX_ENTRIES: usize = 200_000;
const MAX_NAME_BYTES: usize = 4096;
const MAX_MIME_BYTES: usize = 64;

static STORE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Cached result of one content probe: detected MIME (when the header was
/// recognized) and whether the file passed image-content detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CachedProbe {
    pub mime: Option<String>,
    pub decodable: bool,
}

/// Cached facts for one file name.
#[derive(Clone, Debug, Default)]
pub(super) struct CacheEntry {
    pub size: u64,
    /// `(seconds, nanos)` since the Unix epoch; `None` entries are never
    /// matched (callers only record when a modified time is known).
    pub modified: Option<(i64, u32)>,
    /// `None` = not checked yet; `Some(None)` = checked, no usable date;
    /// `Some(Some(x))` = capture time in epoch seconds.
    pub capture: Option<Option<i64>>,
    /// `None` = not probed yet.
    pub probe: Option<CachedProbe>,
}

struct CacheState {
    entries: HashMap<String, CacheEntry>,
    dirty: bool,
}

/// Thread-safe index for one directory scan. Cloning/sharing is via `Arc`
/// outside; workers share `&ScanCache`.
pub(super) struct ScanCache {
    state: Mutex<CacheState>,
    dir: PathBuf,
    file: Option<PathBuf>,
}

impl ScanCache {
    /// Open (or start) the cache for `dir` in the default cache directory.
    pub(super) fn new(dir: &Path) -> Self {
        let file = cache_dir().map(|base| base.join(format!("{:016x}.pvsc", path_hash(dir))));
        Self::load(file, dir)
    }

    fn load(file: Option<PathBuf>, dir: &Path) -> Self {
        let entries = file
            .as_ref()
            .and_then(|path| load_file(path, dir))
            .unwrap_or_default();
        Self {
            state: Mutex::new(CacheState {
                entries,
                dirty: false,
            }),
            dir: dir.to_path_buf(),
            file,
        }
    }

    /// Cached entry for `name`, only when size and modified time still match.
    pub(super) fn get(&self, name: &str, size: u64, modified: (i64, u32)) -> Option<CacheEntry> {
        let state = self.state.lock().ok()?;
        state
            .entries
            .get(name)
            .filter(|entry| entry.size == size && entry.modified == Some(modified))
            .cloned()
    }

    pub(super) fn record_capture(
        &self,
        name: &str,
        size: u64,
        modified: (i64, u32),
        capture: Option<i64>,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let entry = state
            .entries
            .entry(name.to_string())
            .or_insert_with(|| CacheEntry {
                size,
                modified: Some(modified),
                ..Default::default()
            });
        if entry.size != size || entry.modified != Some(modified) {
            *entry = CacheEntry {
                size,
                modified: Some(modified),
                ..Default::default()
            };
        }
        if entry.capture != Some(capture) {
            entry.capture = Some(capture);
            state.dirty = true;
        }
    }

    pub(super) fn record_probe(
        &self,
        name: &str,
        size: u64,
        modified: (i64, u32),
        probe: CachedProbe,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let entry = state
            .entries
            .entry(name.to_string())
            .or_insert_with(|| CacheEntry {
                size,
                modified: Some(modified),
                ..Default::default()
            });
        if entry.size != size || entry.modified != Some(modified) {
            *entry = CacheEntry {
                size,
                modified: Some(modified),
                ..Default::default()
            };
        }
        if entry.probe.as_ref() != Some(&probe) {
            entry.probe = Some(probe);
            state.dirty = true;
        }
    }

    /// Persist the index when this scan learned anything new. Best effort:
    /// a read-only or full cache directory never fails the folder scan.
    pub(super) fn save_if_dirty(&self) {
        let Some(file) = self.file.as_ref() else {
            return;
        };
        let bytes = {
            let Ok(state) = self.state.lock() else {
                return;
            };
            if !state.dirty {
                return;
            }
            encode(&self.dir, &state.entries)
        };
        let Some(parent) = file.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        if store_atomic(file, &bytes) {
            let count = STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
            if count.is_multiple_of(SWEEP_EVERY) {
                sweep(parent);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn with_cache_dir(cache_dir: &Path, dir: &Path) -> Self {
        let file = Some(cache_dir.join(format!("{:016x}.pvsc", path_hash(dir))));
        Self::load(file, dir)
    }
}

fn cache_dir() -> Option<PathBuf> {
    let base = crate::platform::current().cache_dir()?;
    Some(base.join(crate::settings::CONFIG_DIR_NAME).join("scan-v1"))
}

fn path_hash(path: &Path) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in path.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn store_atomic(destination: &Path, bytes: &[u8]) -> bool {
    let Some(parent) = destination.parent() else {
        return false;
    };
    let sequence = STORE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        "{}.{}.{sequence}.tmp",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("scan"),
        std::process::id()
    ));
    if fs::write(&temp, bytes).is_err() {
        let _ = fs::remove_file(&temp);
        return false;
    }
    if fs::rename(&temp, destination).is_err() {
        let _ = fs::remove_file(&temp);
        return false;
    }
    true
}

/// Keep the cache directory bounded: drop expired indexes, then oldest ones
/// until both the file and byte caps are satisfied.
fn sweep(dir: &Path) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("pvsc") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        if SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default()
            > TTL
        {
            let _ = fs::remove_file(&path);
            continue;
        }
        files.push((modified, path, meta.len()));
    }
    if files.len() <= MAX_FILES && files.iter().map(|(_, _, len)| *len).sum::<u64>() <= MAX_BYTES {
        return;
    }
    files.sort_by_key(|(modified, _, _)| *modified);
    let mut total_bytes: u64 = files.iter().map(|(_, _, len)| *len).sum();
    let mut remaining = files.len();
    for (_, path, len) in files {
        if remaining <= MAX_FILES && total_bytes <= MAX_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            remaining -= 1;
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

fn load_file(path: &Path, dir: &Path) -> Option<HashMap<String, CacheEntry>> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    if SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default()
        > TTL
    {
        let _ = fs::remove_file(path);
        return None;
    }
    let bytes = fs::read(path).ok()?;
    decode(&bytes, dir)
}

fn encode(dir: &Path, entries: &HashMap<String, CacheEntry>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    let dir_text = dir.to_string_lossy();
    let dir_bytes = dir_text.as_bytes();
    out.extend_from_slice(&(dir_bytes.len().min(u16::MAX as usize) as u16).to_le_bytes());
    out.extend_from_slice(&dir_bytes[..dir_bytes.len().min(u16::MAX as usize)]);
    let count = entries.len().min(MAX_ENTRIES);
    out.extend_from_slice(&(count as u32).to_le_bytes());
    for (name, entry) in entries.iter().take(count) {
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len().min(MAX_NAME_BYTES);
        out.extend_from_slice(&(name_len as u16).to_le_bytes());
        out.extend_from_slice(&name_bytes[..name_len]);
        out.extend_from_slice(&entry.size.to_le_bytes());
        match entry.modified {
            Some((secs, nanos)) => {
                out.push(1);
                out.extend_from_slice(&secs.to_le_bytes());
                out.extend_from_slice(&nanos.to_le_bytes());
            }
            None => out.push(0),
        }
        match entry.capture {
            None => out.push(0),
            Some(None) => out.push(1),
            Some(Some(value)) => {
                out.push(2);
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        match &entry.probe {
            None => out.push(0),
            Some(probe) => {
                out.push(1);
                out.push(u8::from(probe.decodable));
                match &probe.mime {
                    Some(mime) => {
                        let bytes = mime.as_bytes();
                        let len = bytes.len().min(MAX_MIME_BYTES);
                        out.push(1);
                        out.extend_from_slice(&(len as u16).to_le_bytes());
                        out.extend_from_slice(&bytes[..len]);
                    }
                    None => out.push(0),
                }
            }
        }
    }
    out
}

fn decode(bytes: &[u8], dir: &Path) -> Option<HashMap<String, CacheEntry>> {
    let mut reader = Reader::new(bytes);
    if reader.take(4)? != MAGIC {
        return None;
    }
    if reader.u32()? != VERSION {
        return None;
    }
    let dir_len = usize::from(reader.u16()?);
    let dir_text = std::str::from_utf8(reader.take(dir_len)?).ok()?;
    if dir_text != dir.to_string_lossy() {
        return None;
    }
    let count = usize::try_from(reader.u32()?).ok()?;
    if count > MAX_ENTRIES {
        return None;
    }
    let mut entries = HashMap::new();
    for _ in 0..count {
        let name_len = usize::from(reader.u16()?);
        if name_len > MAX_NAME_BYTES {
            return None;
        }
        let name = String::from_utf8(reader.take(name_len)?.to_vec()).ok()?;
        let size = reader.u64()?;
        let modified = match reader.u8()? {
            0 => None,
            1 => Some((reader.i64()?, reader.u32()?)),
            _ => return None,
        };
        let capture = match reader.u8()? {
            0 => None,
            1 => Some(None),
            2 => Some(Some(reader.i64()?)),
            _ => return None,
        };
        let probe = match reader.u8()? {
            0 => None,
            1 => {
                let decodable = match reader.u8()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let mime = match reader.u8()? {
                    0 => None,
                    1 => {
                        let len = usize::from(reader.u16()?);
                        if len > MAX_MIME_BYTES {
                            return None;
                        }
                        Some(String::from_utf8(reader.take(len)?.to_vec()).ok()?)
                    }
                    _ => return None,
                };
                Some(CachedProbe { mime, decodable })
            }
            _ => return None,
        };
        entries.insert(
            name,
            CacheEntry {
                size,
                modified,
                capture,
                probe,
            },
        );
    }
    Some(entries)
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(len)?;
        let slice = self.data.get(self.position..end)?;
        self.position = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64 as TestCounter, Ordering as TestOrdering};

    static NEXT_DIR: TestCounter = TestCounter::new(0);

    fn scratch_dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "picviewer-scan-cache-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, TestOrdering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn roundtrips_capture_and_probe_entries() {
        let cache_dir = scratch_dir();
        let target = Path::new("//server/share/photos");
        let cache = ScanCache::with_cache_dir(&cache_dir, target);
        cache.record_capture("a.jpg", 100, (10, 5), Some(1_688_228_297));
        cache.record_capture("b.jpg", 200, (11, 0), None);
        cache.record_probe(
            "a.jpg",
            100,
            (10, 5),
            CachedProbe {
                mime: Some("image/jpeg".to_string()),
                decodable: true,
            },
        );
        cache.save_if_dirty();

        let reopened = ScanCache::with_cache_dir(&cache_dir, target);
        let a = reopened.get("a.jpg", 100, (10, 5)).unwrap();
        assert_eq!(a.capture, Some(Some(1_688_228_297)));
        assert_eq!(
            a.probe,
            Some(CachedProbe {
                mime: Some("image/jpeg".to_string()),
                decodable: true
            })
        );
        let b = reopened.get("b.jpg", 200, (11, 0)).unwrap();
        assert_eq!(b.capture, Some(None));
        assert_eq!(b.probe, None);
        // Size or mtime changes invalidate the entry.
        assert!(reopened.get("a.jpg", 99, (10, 5)).is_none());
        assert!(reopened.get("a.jpg", 100, (10, 6)).is_none());
        let _ = fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn ignores_cache_files_for_other_directories_or_garbage() {
        let cache_dir = scratch_dir();
        let target = Path::new("//server/share/photos");
        let cache = ScanCache::with_cache_dir(&cache_dir, target);
        cache.record_capture("a.jpg", 1, (1, 0), Some(5));
        cache.save_if_dirty();

        let other = ScanCache::with_cache_dir(&cache_dir, Path::new("//server/share/other"));
        assert!(other.get("a.jpg", 1, (1, 0)).is_none());

        let file = cache_dir.join(format!("{:016x}.pvsc", path_hash(target)));
        fs::write(&file, b"garbage").unwrap();
        let garbage = ScanCache::with_cache_dir(&cache_dir, target);
        assert!(garbage.get("a.jpg", 1, (1, 0)).is_none());
        let _ = fs::remove_dir_all(&cache_dir);
    }
}
