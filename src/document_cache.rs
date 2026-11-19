//! Process-wide decoded-image cache shared by every viewer window.
//!
//! The cache is UI-thread state: `ImageDocument` frames are `Arc`s, so a
//! window that takes an entry gets a cheap clone. A displayed document pins its
//! entry so it is not evicted, and several windows can share the same pixels;
//! the cache keeps the only byte accounting for pinned entries. Each entry
//! remembers the window that preloaded it so that window's preload budget
//! keeps its old meaning.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::image_document::{ColorSpaceMode, ImageDocument};

#[derive(Clone)]
pub(crate) struct CachedDocument {
    pub(crate) owner: u64,
    pub(crate) rotation: u16,
    pub(crate) document: ImageDocument,
    pins: usize,
    id: u64,
}

pub(crate) type SharedDocumentCache = Rc<RefCell<DocumentCache>>;

#[derive(Default)]
pub(crate) struct DocumentCache {
    entries: HashMap<PathBuf, CachedDocument>,
    order: VecDeque<PathBuf>,
    bytes: u64,
    owner_bytes: HashMap<u64, u64>,
    next_id: u64,
}

/// Keeps a displayed document's cache entry from being evicted. Dropping the
/// lease unpins it; if the entry was replaced meanwhile the id no longer
/// matches and the drop is a no-op.
pub(crate) struct CachePin {
    cache: SharedDocumentCache,
    path: PathBuf,
    id: u64,
}

impl CachePin {
    pub(crate) fn new(cache: SharedDocumentCache, path: PathBuf, id: u64) -> Self {
        Self { cache, path, id }
    }
}

impl Drop for CachePin {
    fn drop(&mut self) {
        if let Ok(mut cache) = self.cache.try_borrow_mut() {
            cache.unpin(&self.path, self.id);
        }
    }
}

impl DocumentCache {
    /// Take the entry for `path` when it was decoded with the same rotation and
    /// color mode. Mismatches are dropped, since the cache is keyed by path.
    pub(crate) fn take_matching(
        &mut self,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> (Option<(ImageDocument, u64)>, u64) {
        let Some(entry) = self.entries.get_mut(path) else {
            return (None, 0);
        };
        if entry.rotation != rotation || entry.document.color_mode != mode {
            return (None, self.remove(path));
        }
        entry.pins = entry.pins.saturating_add(1);
        let id = entry.id;
        let document = entry.document.clone();
        (Some((document, id)), 0)
    }

    /// Pin an entry that already holds matching pixels, so a second window
    /// showing the same image does not replace the first window's lease.
    pub(crate) fn pin_matching(
        &mut self,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<u64> {
        let entry = self.entries.get_mut(path)?;
        if entry.rotation != rotation || entry.document.color_mode != mode {
            return None;
        }
        entry.pins = entry.pins.saturating_add(1);
        Some(entry.id)
    }

    /// Insert or replace an entry, returning the bytes of the replaced entry.
    pub(crate) fn insert(
        &mut self,
        owner: u64,
        path: PathBuf,
        rotation: u16,
        document: ImageDocument,
        pin: bool,
    ) -> (u64, u64) {
        let bytes = document.memory_estimate();
        let replaced = self.remove(&path);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        *self.owner_bytes.entry(owner).or_default() += bytes;
        self.entries.insert(
            path.clone(),
            CachedDocument {
                owner,
                rotation,
                document,
                pins: usize::from(pin),
                id,
            },
        );
        self.order.push_back(path);
        (replaced, id)
    }

    fn unpin(&mut self, path: &Path, id: u64) {
        if let Some(entry) = self.entries.get_mut(path)
            && entry.id == id
        {
            entry.pins = entry.pins.saturating_sub(1);
        }
    }

    /// Remove one entry, returning its accounted bytes.
    pub(crate) fn remove(&mut self, path: &Path) -> u64 {
        self.order.retain(|entry| entry.as_path() != path);
        let Some(entry) = self.entries.remove(path) else {
            return 0;
        };
        let bytes = entry.document.memory_estimate();
        self.bytes = self.bytes.saturating_sub(bytes);
        if let Some(owner) = self.owner_bytes.get_mut(&entry.owner) {
            *owner = owner.saturating_sub(bytes);
        }
        bytes
    }

    /// Drop one window's entries, returning the total bytes released.
    pub(crate) fn clear_owner(&mut self, owner: u64) -> u64 {
        let paths: Vec<PathBuf> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(path, _)| path.clone())
            .collect();
        let mut released: u64 = 0;
        for path in paths {
            released = released.saturating_add(self.remove(&path));
        }
        released
    }

    /// Evict one window's least-recently-used entries until its budget and
    /// entry count hold, then evict global LRU entries until the process limit
    /// holds. Returns the bytes released.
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
            let Some(path) = self
                .order
                .iter()
                .find(|path| {
                    self.entries.get(*path).is_some_and(|entry| {
                        entry.owner == owner && entry.pins == 0
                    })
                })
                .cloned()
            else {
                break;
            };
            released = released.saturating_add(self.remove(&path));
        }
        while self.bytes > global_budget {
            let Some(oldest) = self
                .order
                .iter()
                .find(|path| self.entries.get(*path).is_some_and(|entry| entry.pins == 0))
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

    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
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
        cache
            .borrow_mut()
            .insert(1, path("a.jpg"), 0, document.clone(), false);
        assert!(cache.borrow().contains(&path("a.jpg")));

        let (taken, bytes) = cache
            .borrow_mut()
            .take_matching(&path("a.jpg"), 0, mode);
        let (_, id) = taken.expect("cache hit");
        assert_eq!(bytes, 0);
        assert!(cache.borrow().contains(&path("a.jpg")));

        let pin = CachePin::new(cache.clone(), path("a.jpg"), id);
        cache.borrow_mut().trim(1, 0, 10, u64::MAX);
        assert!(
            cache.borrow().contains(&path("a.jpg")),
            "a pinned entry must not be evicted"
        );
        drop(pin);
        cache.borrow_mut().trim(1, 0, 10, u64::MAX);
        assert!(!cache.borrow().contains(&path("a.jpg")));
    }

    #[test]
    fn pinning_matching_entry_keeps_the_original_id() {
        let document = demo_document();
        let cache = Rc::new(RefCell::new(DocumentCache::default()));
        let (_, id) = cache
            .borrow_mut()
            .insert(1, path("shared.jpg"), 0, document.clone(), true);
        let second = cache
            .borrow_mut()
            .pin_matching(&path("shared.jpg"), 0, document.color_mode);
        assert_eq!(second, Some(id));
        drop(CachePin::new(cache.clone(), path("shared.jpg"), id));
        cache.borrow_mut().trim(1, 0, 10, u64::MAX);
        assert!(
            cache.borrow().contains(&path("shared.jpg")),
            "the second window must still pin the entry"
        );
    }

    #[test]
    fn mismatched_rotation_drops_the_entry() {
        let document = demo_document();
        let mut cache = DocumentCache::default();
        cache.insert(1, path("b.jpg"), 0, document.clone(), false);
        let (taken, _) = cache.take_matching(&path("b.jpg"), 90, document.color_mode);
        assert!(taken.is_none());
        assert!(!cache.contains(&path("b.jpg")));
    }

    #[test]
    fn trim_evicts_oldest_until_the_limits_hold() {
        let document = demo_document();
        let bytes = document.memory_estimate();
        let mut cache = DocumentCache::default();
        for index in 0..4 {
            cache.insert(1, path(&format!("trim-{index}.jpg")), 0, document.clone(), false);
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
        cache.insert(1, path("owner-a.jpg"), 0, document.clone(), false);
        cache.insert(2, path("owner-b.jpg"), 0, document.clone(), false);

        cache.trim(1, 0, 10, u64::MAX);
        assert!(!cache.contains(&path("owner-a.jpg")));
        assert!(cache.contains(&path("owner-b.jpg")));
        assert_eq!(cache.bytes(), bytes);
    }
}
