//! Process-wide decoded-image cache shared by every viewer window.
//!
//! The cache is UI-thread state: `ImageDocument` frames are `Arc`s, so a
//! window that takes an entry gets a cheap clone. Entries are keyed by path,
//! rotation and color mode, so two windows showing different orientations can
//! coexist. A displayed document pins its entry; pinned entries are never
//! evicted and are only removed by an explicit file-change/reload path.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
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
    fn from_document(
        path: impl Into<PathBuf>,
        rotation: u16,
        document: &ImageDocument,
    ) -> Self {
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
    owner: u64,
    document: ImageDocument,
    pins: usize,
    id: u64,
}

pub(crate) type SharedDocumentCache = Rc<RefCell<DocumentCache>>;

#[derive(Default)]
pub(crate) struct DocumentCache {
    entries: HashMap<DocumentKey, CachedDocument>,
    order: VecDeque<DocumentKey>,
    bytes: u64,
    owner_bytes: HashMap<u64, u64>,
    next_id: u64,
}

/// Keeps a displayed document's cache entry from being evicted. Dropping the
/// lease unpins it; if the entry was replaced meanwhile the id no longer
/// matches and the drop is a no-op.
pub(crate) struct CachePin {
    cache: SharedDocumentCache,
    key: DocumentKey,
    id: u64,
}

impl CachePin {
    pub(crate) fn new(cache: SharedDocumentCache, key: DocumentKey, id: u64) -> Self {
        Self { cache, key, id }
    }
}

impl Drop for CachePin {
    fn drop(&mut self) {
        if let Ok(mut cache) = self.cache.try_borrow_mut() {
            cache.unpin(&self.key, self.id);
        }
    }
}

impl DocumentCache {
    /// Clone and pin an entry when it matches path/rotation/color mode.
    pub(crate) fn take_matching(
        &mut self,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<(ImageDocument, DocumentKey, u64)> {
        let key = self
            .entries
            .keys()
            .filter(|key| key.base_matches(path, rotation, mode))
            .max_by_key(|key| (key.modified, key.size))
            .cloned()?;
        let entry = self.entries.get_mut(&key)?;
        entry.pins = entry.pins.saturating_add(1);
        Some((entry.document.clone(), key, entry.id))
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
    ) -> Option<(u64, DocumentKey, u64)> {
        let key = DocumentKey::from_document(path, rotation, &document);
        if let Some(entry) = self.entries.get(&key)
            && entry.pins > 0
            && !pin
        {
            return None;
        }
        let replaced = self.remove(&key);
        let bytes = document.memory_estimate();
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        *self.owner_bytes.entry(owner).or_default() += bytes;
        self.entries.insert(
            key.clone(),
            CachedDocument {
                owner,
                document,
                pins: usize::from(pin),
                id,
            },
        );
        self.order.push_back(key.clone());
        Some((replaced, key, id))
    }

    /// Force-remove one entry, regardless of pins. Used for file changes.
    pub(crate) fn remove(&mut self, key: &DocumentKey) -> u64 {
        self.order.retain(|candidate| candidate != key);
        let Some(entry) = self.entries.remove(key) else {
            return 0;
        };
        let bytes = entry.document.memory_estimate();
        self.bytes = self.bytes.saturating_sub(bytes);
        if let Some(owner) = self.owner_bytes.get_mut(&entry.owner) {
            *owner = owner.saturating_sub(bytes);
        }
        bytes
    }

    /// Remove unpinned versions of one path; a displayed old version stays
    /// pinned until its owner releases the lease.
    pub(crate) fn remove_unpinned_path(&mut self, path: &Path) -> u64 {
        let keys: Vec<DocumentKey> = self
            .entries
            .iter()
            .filter(|(key, entry)| key.path == path && entry.pins == 0)
            .map(|(key, _)| key.clone())
            .collect();
        let mut released: u64 = 0;
        for key in keys {
            released = released.saturating_add(self.remove(&key));
        }
        released
    }

    /// Drop one window's unpinned entries, returning the bytes released.
    /// A displayed document keeps its pinned entry.
    pub(crate) fn clear_owner(&mut self, owner: u64) -> u64 {
        let keys: Vec<DocumentKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.owner == owner && entry.pins == 0)
            .map(|(key, _)| key.clone())
            .collect();
        let mut released: u64 = 0;
        for key in keys {
            released = released.saturating_add(self.remove(&key));
        }
        released
    }

    fn unpin(&mut self, key: &DocumentKey, id: u64) {
        if let Some(entry) = self.entries.get_mut(key)
            && entry.id == id
        {
            entry.pins = entry.pins.saturating_sub(1);
        }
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
        while self
            .owner_bytes
            .get(&owner)
            .copied()
            .unwrap_or(0)
            > owner_budget
            || self.owner_entries(owner) > max_owner_entries
        {
            let Some(key) = self
                .order
                .iter()
                .find(|key| {
                    self.entries.get(*key).is_some_and(|entry| {
                        entry.owner == owner && entry.pins == 0
                    })
                })
                .cloned()
            else {
                break;
            };
            released = released.saturating_add(self.remove(&key));
        }
        while self.bytes > global_budget {
            let Some(oldest) = self
                .order
                .iter()
                .find(|key| self.entries.get(*key).is_some_and(|entry| entry.pins == 0))
                .cloned()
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
            .filter(|entry| entry.owner == owner)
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

        let (document, taken_key, id) = cache
            .borrow_mut()
            .take_matching(&path("a.jpg"), 0, mode)
            .expect("cache hit");
        assert_eq!(taken_key, key);
        assert!(cache.borrow().contains_path(&path("a.jpg")));

        let pin = CachePin::new(cache.clone(), taken_key, id);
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
    fn rotations_are_separate_entries() {
        let document = demo_document();
        let mode = document.color_mode;
        let mut cache = DocumentCache::default();
        let (_, rotated_key, rotated_id) = cache
            .insert(1, path("rot.jpg"), 0, document.clone(), true)
            .unwrap();

        assert!(
            cache
                .take_matching(&path("rot.jpg"), 90, mode)
                .is_none()
        );
        assert!(
            cache.contains_path(&path("rot.jpg")),
            "asking for another rotation must not drop the pinned entry"
        );
        assert!(cache.take_matching(&path("rot.jpg"), 0, mode).is_some());

        cache.remove(&rotated_key);
        assert_eq!(rotated_id, rotated_id);
    }

    #[test]
    fn clear_owner_keeps_pinned_entries() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, key, id) = cache
            .borrow_mut()
            .insert(1, path("pinned-clear.jpg"), 0, document, true)
            .unwrap();
        let pin = CachePin::new(cache.clone(), key, id);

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
                .take_matching(&path("rot-mismatch.jpg"), 90, document.color_mode)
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
        cache
            .insert(1, image_path.clone(), 0, old, false)
            .unwrap();
        cache
            .insert(1, image_path.clone(), 0, fresh, false)
            .unwrap();
        assert_eq!(cache.len(), 2, "both file versions stay cached");

        let (taken, _, _) = cache
            .take_matching(&image_path, 0, demo_document().color_mode)
            .expect("cache hit");
        assert_eq!((taken.meta.width, taken.meta.height), (4, 3));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_unpinned_path_keeps_pinned_variants() {
        let document = demo_document();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, key, id) = cache
            .borrow_mut()
            .insert(1, path("old-version.jpg"), 0, document.clone(), true)
            .unwrap();
        let pin = CachePin::new(cache.clone(), key, id);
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
