//! Process-wide decoded-image cache shared by every viewer window.
//!
//! The cache is UI-thread state: `ImageDocument` frames are `Arc`s, so a
//! window that takes an entry gets a cheap clone. Entries are keyed by path,
//! rotation and color mode, so two windows showing different orientations can
//! coexist. A displayed document pins its entry; pinned entries are never
//! evicted and are only removed by an explicit file-change/reload path.
//! Entries track every window that has reused them, are evicted in access
//! order, and charge their bytes to each owner so per-window budgets stay
//! honest across shared caches.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};

use crate::image_document::{ColorSpaceMode, ImageDocument};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct DocumentKey {
    path: PathBuf,
    rotation: u16,
    mode: ColorSpaceMode,
    size: u64,
    modified: Option<SystemTime>,
}

impl DocumentKey {
    fn from_document(path: impl Into<PathBuf>, rotation: u16, document: &ImageDocument) -> Self {
        Self {
            path: path.into(),
            rotation,
            mode: document.color_mode,
            size: document.meta.file_size,
            modified: document.meta.modified,
        }
    }

    fn base_matches(&self, path: &Path, rotation: u16, mode: ColorSpaceMode) -> bool {
        self.path == path && self.rotation == rotation && self.mode == mode
    }
}

struct CachedDocument {
    /// Windows that may still reuse this entry. Entry bytes are charged to
    /// every owner, so a second window cannot display another window's pixels
    /// without counting them against its own budget.
    owners: HashSet<u64>,
    document: ImageDocument,
    /// Live leases for this exact entry instance. The counter lives outside
    /// the cache `RefCell`, so dropping a lease never has to borrow the cache.
    pins: Rc<Cell<usize>>,
    bytes: u64,
    /// Access order for eviction; higher is newer.
    last_used: u64,
}

pub(crate) type SharedDocumentCache = Rc<RefCell<DocumentCache>>;

#[derive(Default)]
pub(crate) struct DocumentCache {
    entries: HashMap<DocumentKey, CachedDocument>,
    bytes: u64,
    owner_bytes: HashMap<u64, u64>,
    /// Bytes held by displayed/proxy documents that are not cache entries.
    /// Kept here so the process-wide budget has a single source of truth.
    external_bytes: u64,
    clock: u64,
}

/// Keeps a displayed document's cache entry from being evicted. Dropping the
/// lease releases the entry's pin count; if the entry was replaced meanwhile
/// the old counter is simply discarded with it.
pub(crate) struct CachePin {
    pins: Rc<Cell<usize>>,
}

impl CachePin {
    pub(crate) fn new(pins: Rc<Cell<usize>>) -> Self {
        Self { pins }
    }
}

impl Drop for CachePin {
    fn drop(&mut self) {
        self.pins.set(self.pins.get().saturating_sub(1));
    }
}

impl DocumentCache {
    fn next_stamp(&mut self) -> u64 {
        let stamp = self.clock;
        self.clock = self.clock.wrapping_add(1);
        stamp
    }

    fn add_owner_bytes(&mut self, owner: u64, bytes: u64) {
        let total = self.owner_bytes.entry(owner).or_default();
        *total = total.saturating_add(bytes);
    }

    fn subtract_owner_bytes(&mut self, owner: u64, bytes: u64) {
        let Some(total) = self.owner_bytes.get_mut(&owner) else {
            return;
        };
        *total = total.saturating_sub(bytes);
        if *total == 0 {
            self.owner_bytes.remove(&owner);
        }
    }

    /// Clone and pin an entry when it matches path/rotation/color mode. The
    /// taker becomes an owner and the entry is marked as most recently used.
    pub(crate) fn take_matching(
        &mut self,
        owner: u64,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<(ImageDocument, DocumentKey, Rc<Cell<usize>>)> {
        let key = self
            .entries
            .keys()
            .filter(|key| key.base_matches(path, rotation, mode))
            .max_by_key(|key| (key.modified, key.size))
            .cloned()?;
        let stamp = self.next_stamp();
        let (document, pins, bytes, new_owner) = {
            let entry = self.entries.get_mut(&key)?;
            entry.pins.set(entry.pins.get().saturating_add(1));
            entry.last_used = stamp;
            let new_owner = entry.owners.insert(owner);
            (
                entry.document.clone(),
                Rc::clone(&entry.pins),
                entry.bytes,
                new_owner,
            )
        };
        if new_owner {
            self.add_owner_bytes(owner, bytes);
        }
        Some((document, key, pins))
    }

    /// Insert or replace an entry. A preload (`pin == false`) leaves an
    /// existing pinned entry alone; a current document (`pin == true`) replaces
    /// the same key with fresh pixels. Returns `None` when skipped.
    pub(crate) fn insert(
        &mut self,
        owner: u64,
        path: PathBuf,
        rotation: u16,
        document: ImageDocument,
        pin: bool,
    ) -> Option<(u64, DocumentKey, Rc<Cell<usize>>)> {
        let key = DocumentKey::from_document(path, rotation, &document);
        if let Some(entry) = self.entries.get(&key)
            && entry.pins.get() > 0
            && !pin
        {
            return None;
        }
        let replaced = self.remove(&key);
        let bytes = document.memory_estimate();
        let pins = Rc::new(Cell::new(usize::from(pin)));
        let stamp = self.next_stamp();
        self.bytes = self.bytes.saturating_add(bytes);
        self.add_owner_bytes(owner, bytes);
        self.entries.insert(
            key.clone(),
            CachedDocument {
                owners: HashSet::from([owner]),
                document,
                pins: Rc::clone(&pins),
                bytes,
                last_used: stamp,
            },
        );
        Some((replaced, key, pins))
    }

    /// Force-remove one entry, regardless of pins. Used for file changes.
    pub(crate) fn remove(&mut self, key: &DocumentKey) -> u64 {
        let Some(entry) = self.entries.remove(key) else {
            return 0;
        };
        self.bytes = self.bytes.saturating_sub(entry.bytes);
        for owner in &entry.owners {
            self.subtract_owner_bytes(*owner, entry.bytes);
        }
        entry.bytes
    }

    /// Remove unpinned versions of one path; a displayed old version stays
    /// pinned until its owner releases the lease.
    pub(crate) fn remove_unpinned_path(&mut self, path: &Path) -> u64 {
        let keys: Vec<DocumentKey> = self
            .entries
            .iter()
            .filter(|(key, entry)| key.path == path && entry.pins.get() == 0)
            .map(|(key, _)| key.clone())
            .collect();
        let mut released: u64 = 0;
        for key in keys {
            released = released.saturating_add(self.remove(&key));
        }
        released
    }

    /// Drop one window's claims on its entries, returning the bytes released.
    /// A displayed entry keeps its claim until the lease is released; entries
    /// still referenced by another window keep their pixels.
    pub(crate) fn clear_owner(&mut self, owner: u64) -> u64 {
        let keys: Vec<DocumentKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.owners.contains(&owner) && entry.pins.get() == 0)
            .map(|(key, _)| key.clone())
            .collect();
        let mut released: u64 = 0;
        for key in keys {
            let (bytes, empty) = {
                let Some(entry) = self.entries.get_mut(&key) else {
                    continue;
                };
                entry.owners.remove(&owner);
                (entry.bytes, entry.owners.is_empty())
            };
            self.subtract_owner_bytes(owner, bytes);
            if empty {
                released = released.saturating_add(self.remove(&key));
            }
        }
        if self.owner_entries(owner) == 0 {
            self.owner_bytes.remove(&owner);
        }
        released
    }

    /// Forget a closed window without dropping cache entries: cached pixels
    /// stay available for other/new windows and only global LRU evicts them.
    pub(crate) fn detach_owner(&mut self, owner: u64) {
        for entry in self.entries.values_mut() {
            entry.owners.remove(&owner);
        }
        self.owner_bytes.remove(&owner);
    }

    /// Evict one window's least-recently-used unpinned entries until its budget
    /// and entry count hold, then evict global LRU entries until the process
    /// limit holds. Returns the bytes released.
    pub(crate) fn trim(
        &mut self,
        owner: u64,
        owner_budget: u64,
        max_owner_entries: usize,
        global_budget: u64,
    ) -> u64 {
        let mut released: u64 = 0;
        while self.owner_bytes.get(&owner).copied().unwrap_or(0) > owner_budget
            || self.owner_entries(owner) > max_owner_entries
        {
            let Some(key) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.pins.get() == 0 && entry.owners.contains(&owner))
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let (bytes, empty) = {
                let Some(entry) = self.entries.get_mut(&key) else {
                    continue;
                };
                entry.owners.remove(&owner);
                (entry.bytes, entry.owners.is_empty())
            };
            self.subtract_owner_bytes(owner, bytes);
            if empty {
                released = released.saturating_add(self.remove(&key));
            }
        }
        while self.bytes > global_budget {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.pins.get() == 0)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            released = released.saturating_add(self.remove(&oldest));
        }
        released
    }

    fn owner_entries(&self, owner: u64) -> usize {
        self.entries
            .values()
            .filter(|entry| entry.owners.contains(&owner))
            .count()
    }

    pub(crate) fn contains_path(&self, path: &Path) -> bool {
        self.entries.keys().any(|key| key.path == path)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Cache bytes plus displayed/proxy documents across every window.
    pub(crate) fn total_bytes(&self) -> u64 {
        self.bytes.saturating_add(self.external_bytes)
    }

    /// Replace one window's displayed/proxy bytes in the global total.
    pub(crate) fn adjust_external(&mut self, previous: u64, next: u64) {
        self.external_bytes = self
            .external_bytes
            .saturating_sub(previous)
            .saturating_add(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn demo_document() -> ImageDocument {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        ImageDocument::load(&path).expect("decode demo image")
    }

    fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn take_matching_pins_without_removing_the_entry() {
        let document = demo_document();
        let mode = document.color_mode;
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, key, _) = cache
            .borrow_mut()
            .insert(1, path("a.jpg"), 0, document.clone(), false)
            .unwrap();
        assert!(cache.borrow().contains_path(&path("a.jpg")));

        let (document, taken_key, pins) = cache
            .borrow_mut()
            .take_matching(1, &path("a.jpg"), 0, mode)
            .expect("cache hit");
        assert_eq!(taken_key, key);
        assert!(cache.borrow().contains_path(&path("a.jpg")));

        let pin = CachePin::new(pins);
        cache.borrow_mut().trim(1, 0, 10, u64::MAX);
        assert!(
            cache.borrow().contains_path(&path("a.jpg")),
            "a pinned entry must not be evicted"
        );
        drop(pin);
        cache.borrow_mut().trim(1, 0, 10, u64::MAX);
        assert!(!cache.borrow().contains_path(&path("a.jpg")));
        let _ = document;
    }

    #[test]
    fn dropping_a_pin_while_the_cache_is_borrowed_still_unpins() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, _key, pins) = cache
            .borrow_mut()
            .insert(1, path("borrowed-pin.jpg"), 0, document, true)
            .unwrap();
        let pin = CachePin::new(pins);

        // Holding a mutable borrow used to make the pin drop skip unpinning,
        // leaving the entry pinned forever.
        let guard = cache.borrow_mut();
        drop(pin);
        drop(guard);

        let released = cache
            .borrow_mut()
            .trim(1, bytes.saturating_sub(1), 10, u64::MAX);
        assert_eq!(released, bytes);
        assert!(!cache.borrow().contains_path(&path("borrowed-pin.jpg")));
    }

    #[test]
    fn a_cache_hit_refreshes_eviction_order() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        cache
            .insert(1, path("oldest.jpg"), 0, document.clone(), false)
            .unwrap();
        cache
            .insert(1, path("newer.jpg"), 0, document.clone(), false)
            .unwrap();

        let (_, _, pins) = cache
            .take_matching(1, &path("oldest.jpg"), 0, document.color_mode)
            .expect("cache hit");
        drop(CachePin::new(pins));

        // One entry over budget: the untouched entry is now the LRU victim.
        cache.trim(1, bytes, 10, u64::MAX);
        assert!(cache.contains_path(&path("oldest.jpg")));
        assert!(!cache.contains_path(&path("newer.jpg")));
    }

    #[test]
    fn a_second_window_owns_the_entry_it_reuses() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        cache
            .insert(1, path("shared.jpg"), 0, document.clone(), false)
            .unwrap();
        let (_, _, pins) = cache
            .take_matching(2, &path("shared.jpg"), 0, document.color_mode)
            .expect("second window reuses the entry");
        drop(CachePin::new(pins));

        // Clearing window 2 releases only its claim; window 1 still owns the
        // pixels, so the entry survives.
        assert_eq!(cache.trim(2, 0, 10, u64::MAX), 0);
        assert!(cache.contains_path(&path("shared.jpg")));
        assert_eq!(cache.bytes(), bytes);

        assert_eq!(cache.trim(1, 0, 10, u64::MAX), bytes);
        assert!(!cache.contains_path(&path("shared.jpg")));
    }

    #[test]
    fn detaching_a_closed_window_keeps_the_cache_for_reuse() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        cache
            .insert(7, path("reusable.jpg"), 0, document, false)
            .unwrap();

        cache.detach_owner(7);
        assert!(
            cache.contains_path(&path("reusable.jpg")),
            "a closed window must not throw away the shared cache"
        );
        assert_eq!(cache.bytes(), bytes);

        // The orphaned entry is still globally evictable.
        cache.trim(1, u64::MAX, usize::MAX, 0);
        assert!(!cache.contains_path(&path("reusable.jpg")));
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn rotations_are_separate_entries() {
        let document = demo_document();
        let mode = document.color_mode;
        let mut cache = DocumentCache::default();
        let (_, rotated_key, rotated_pins) = cache
            .insert(1, path("rot.jpg"), 0, document.clone(), true)
            .unwrap();

        assert!(cache.take_matching(1, &path("rot.jpg"), 90, mode).is_none());
        assert!(
            cache.contains_path(&path("rot.jpg")),
            "asking for another rotation must not drop the pinned entry"
        );
        assert!(cache.take_matching(1, &path("rot.jpg"), 0, mode).is_some());

        cache.remove(&rotated_key);
        assert_eq!(rotated_pins.get(), 2);
    }

    #[test]
    fn clear_owner_keeps_pinned_entries() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, _key, pins) = cache
            .borrow_mut()
            .insert(1, path("pinned-clear.jpg"), 0, document, true)
            .unwrap();
        let pin = CachePin::new(pins);

        assert_eq!(cache.borrow_mut().clear_owner(1), 0);
        assert_eq!(cache.borrow().bytes(), bytes);
        assert!(cache.borrow().contains_path(&path("pinned-clear.jpg")));

        drop(pin);
        assert_eq!(cache.borrow_mut().clear_owner(1), bytes);
        assert_eq!(cache.borrow().bytes(), 0);
    }

    #[test]
    fn mismatched_rotation_keeps_the_other_variant() {
        let document = demo_document();
        let mut cache = DocumentCache::default();
        cache
            .insert(1, path("rot-mismatch.jpg"), 0, document.clone(), false)
            .unwrap();
        assert!(
            cache
                .take_matching(1, &path("rot-mismatch.jpg"), 90, document.color_mode)
                .is_none()
        );
        assert!(cache.contains_path(&path("rot-mismatch.jpg")));
    }

    #[test]
    fn trim_evicts_oldest_until_the_limits_hold() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        for index in 0..4 {
            cache
                .insert(
                    1,
                    path(&format!("trim-{index}.jpg")),
                    0,
                    document.clone(),
                    false,
                )
                .unwrap();
        }
        let released = cache.trim(1, bytes * 2, 10, u64::MAX);
        assert_eq!(released, bytes * 2);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.bytes(), bytes * 2);

        cache.trim(1, u64::MAX, 1, u64::MAX);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn one_window_trim_does_not_evict_another_windows_entries() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        cache
            .insert(1, path("owner-a.jpg"), 0, document.clone(), false)
            .unwrap();
        cache
            .insert(2, path("owner-b.jpg"), 0, document.clone(), false)
            .unwrap();

        cache.trim(1, 0, 10, u64::MAX);
        assert!(!cache.contains_path(&path("owner-a.jpg")));
        assert!(cache.contains_path(&path("owner-b.jpg")));
        assert_eq!(cache.bytes(), bytes);
    }

    #[test]
    fn file_versions_coexist_and_take_prefers_the_newest() {
        use image::{ImageBuffer, Rgba};

        let dir = std::env::temp_dir().join(format!(
            "picviewer-cache-version-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let image_path = dir.join("versioned.png");
        ImageBuffer::from_pixel(2, 2, Rgba([200u8, 0, 0, 255]))
            .save(&image_path)
            .unwrap();
        let old = ImageDocument::load(&image_path).unwrap();
        ImageBuffer::from_pixel(4, 3, Rgba([0u8, 0, 200, 255]))
            .save(&image_path)
            .unwrap();
        let fresh = ImageDocument::load(&image_path).unwrap();

        let mut cache = DocumentCache::default();
        cache.insert(1, image_path.clone(), 0, old, false).unwrap();
        cache
            .insert(1, image_path.clone(), 0, fresh, false)
            .unwrap();
        assert_eq!(cache.len(), 2, "both file versions stay cached");

        let (taken, _, _) = cache
            .take_matching(1, &image_path, 0, demo_document().color_mode)
            .expect("cache hit");
        assert_eq!((taken.meta.width, taken.meta.height), (4, 3));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_unpinned_path_keeps_pinned_variants() {
        let document = demo_document();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, _key, pins) = cache
            .borrow_mut()
            .insert(1, path("old-version.jpg"), 0, document.clone(), true)
            .unwrap();
        let pin = CachePin::new(pins);
        cache
            .borrow_mut()
            .insert(1, path("old-version.jpg"), 90, document, false)
            .unwrap();

        cache
            .borrow_mut()
            .remove_unpinned_path(&path("old-version.jpg"));
        assert!(
            cache.borrow().contains_path(&path("old-version.jpg")),
            "the pinned old version must stay"
        );
        drop(pin);
        cache
            .borrow_mut()
            .remove_unpinned_path(&path("old-version.jpg"));
        assert!(!cache.borrow().contains_path(&path("old-version.jpg")));
    }
}
