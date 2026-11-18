//! Process-wide thumbnail cache for the sidebar strip and the guide page.
//!
//! Tiles are keyed by path plus target device size: the sidebar decodes 40 px
//! squares and the guide page 64 px ones, and two windows showing the same
//! folder reuse each other's tiles. Entries remember the window that created
//! them so one window changing folders does not evict the other's strip.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::SystemTime,
};

use gpui_kit::RenderImage;

use crate::frame_bridge::gpu;
use crate::image_document::{ColorSpaceMode, ImageDocument};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ThumbKey {
    pub(crate) path: PathBuf,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl ThumbKey {
    pub(crate) fn new(path: impl Into<PathBuf>, width: u32, height: u32) -> Self {
        Self {
            path: path.into(),
            width,
            height,
        }
    }
}

struct ThumbEntry {
    owner: u64,
    modified: SystemTime,
    image: Arc<RenderImage>,
}

/// Decoded tiles plus the per-key state that keeps them from being retried on
/// every frame. Cloning shares the cache.
#[derive(Default, Clone)]
pub(crate) struct ThumbnailCache {
    state: Rc<RefCell<ThumbnailState>>,
}

#[derive(Default)]
struct ThumbnailState {
    images: HashMap<ThumbKey, ThumbEntry>,
    pending: HashMap<ThumbKey, u64>,
    /// Failed decodes keyed by the mtime at the failure. `None` means stat
    /// itself failed. Owner-scoped so one window's sweep keeps the other's.
    failed: HashMap<ThumbKey, (u64, Option<SystemTime>)>,
    /// Lifetime decode attempts per owner, used by regression tests.
    attempts: HashMap<u64, u64>,
}

impl ThumbnailCache {
    pub(crate) fn get(&self, key: &ThumbKey) -> Option<Arc<RenderImage>> {
        self.state
            .borrow()
            .images
            .get(key)
            .map(|entry| entry.image.clone())
    }

    pub(crate) fn contains(&self, key: &ThumbKey) -> bool {
        self.state.borrow().images.contains_key(key)
    }

    pub(crate) fn cached_at(&self, key: &ThumbKey, modified: SystemTime) -> bool {
        self.state
            .borrow()
            .images
            .get(key)
            .is_some_and(|entry| entry.modified == modified)
    }

    pub(crate) fn failure(&self, key: &ThumbKey) -> Option<Option<SystemTime>> {
        self.state
            .borrow()
            .failed
            .get(key)
            .map(|(_, modified)| *modified)
    }

    pub(crate) fn mark_failed(&self, owner: u64, key: ThumbKey, modified: Option<SystemTime>) {
        self.state
            .borrow_mut()
            .failed
            .insert(key, (owner, modified));
    }

    pub(crate) fn clear_failure(&self, key: &ThumbKey) {
        self.state.borrow_mut().failed.remove(key);
    }

    pub(crate) fn begin(&self, owner: u64, key: &ThumbKey) -> bool {
        self.state
            .borrow_mut()
            .pending
            .insert(key.clone(), owner)
            .is_none()
    }

    pub(crate) fn finish(&self, key: &ThumbKey) {
        self.state.borrow_mut().pending.remove(key);
    }

    pub(crate) fn is_pending(&self, key: &ThumbKey) -> bool {
        self.state.borrow().pending.contains_key(key)
    }

    pub(crate) fn pending_len(&self, owner: u64) -> usize {
        self.state
            .borrow()
            .pending
            .values()
            .filter(|candidate| **candidate == owner)
            .count()
    }

    pub(crate) fn bump_attempts(&self, owner: u64) {
        let mut state = self.state.borrow_mut();
        let attempts = state.attempts.entry(owner).or_default();
        *attempts = attempts.wrapping_add(1);
    }

    pub(crate) fn attempts(&self, owner: u64) -> u64 {
        self.state
            .borrow()
            .attempts
            .get(&owner)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn store(
        &self,
        owner: u64,
        key: ThumbKey,
        modified: SystemTime,
        image: Arc<RenderImage>,
    ) -> Option<Arc<RenderImage>> {
        let mut state = self.state.borrow_mut();
        state.failed.remove(&key);
        state
            .images
            .insert(
                key,
                ThumbEntry {
                    owner,
                    modified,
                    image,
                },
            )
            .map(|entry| entry.image)
    }

    pub(crate) fn remove(&self, key: &ThumbKey) -> Option<Arc<RenderImage>> {
        self.state
            .borrow_mut()
            .images
            .remove(key)
            .map(|entry| entry.image)
    }

    /// Drop one window's tiles whose key fails `keep`, returning the textures.
    pub(crate) fn retain_owner(
        &self,
        owner: u64,
        mut keep: impl FnMut(&ThumbKey) -> bool,
    ) -> Vec<Arc<RenderImage>> {
        let mut state = self.state.borrow_mut();
        let stale: Vec<ThumbKey> = state
            .images
            .iter()
            .filter(|(key, entry)| entry.owner == owner && !keep(key))
            .map(|(key, _)| key.clone())
            .collect();
        stale
            .into_iter()
            .filter_map(|key| state.images.remove(&key).map(|entry| entry.image))
            .collect()
    }

    pub(crate) fn retain_failures_owner(
        &self,
        owner: u64,
        mut keep: impl FnMut(&ThumbKey) -> bool,
    ) {
        let mut state = self.state.borrow_mut();
        state
            .failed
            .retain(|key, (candidate, _)| *candidate != owner || keep(key));
    }

    pub(crate) fn clear_failures_owner(&self, owner: u64) {
        self.state
            .borrow_mut()
            .failed
            .retain(|_, (candidate, _)| *candidate != owner);
    }

    /// Drop every entry, pending marker and failure belonging to `owner`.
    pub(crate) fn clear_owner(&self, owner: u64) -> Vec<Arc<RenderImage>> {
        let mut state = self.state.borrow_mut();
        let keys: Vec<ThumbKey> = state
            .images
            .iter()
            .filter(|(_, entry)| entry.owner == owner)
            .map(|(key, _)| key.clone())
            .collect();
        let images = keys
            .into_iter()
            .filter_map(|key| state.images.remove(&key).map(|entry| entry.image))
            .collect();
        state
            .pending
            .retain(|_, candidate| *candidate != owner);
        state
            .failed
            .retain(|_, (candidate, _)| *candidate != owner);
        images
    }

    pub(crate) fn failed_count(&self, owner: u64) -> usize {
        self.state
            .borrow()
            .failed
            .values()
            .filter(|(candidate, _)| *candidate == owner)
            .count()
    }
}

/// Decode `path` straight to a cover-sized tile for the given device size.
pub(crate) async fn decode_cover(
    path: PathBuf,
    mode: ColorSpaceMode,
    thumb_pixels: u64,
    device_width: u32,
    device_height: u32,
) -> Option<Arc<RenderImage>> {
    let document = ImageDocument::load_thumbnail(&path, mode, thumb_pixels).ok()?;
    let frame = document.first_render()?;
    let (iw, ih) = frame.size();
    if iw == 0 || ih == 0 {
        return None;
    }
    // Cover-size at the source aspect; the tile centre-crops it, so
    // non-matching photos are never stretched.
    let scale = (device_width as f32 / iw as f32).max(device_height as f32 / ih as f32);
    let tw = ((iw as f32 * scale).round() as u32).max(1);
    let th = ((ih as f32 * scale).round() as u32).max(1);
    let resized =
        crate::resample::resize_frame_image(&*frame, tw, th, crate::resample::Resample::Smooth)?;
    Some(gpu(&resized))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn key(name: &str) -> ThumbKey {
        ThumbKey::new(name, 40, 40)
    }

    #[test]
    fn pending_entries_are_per_key_and_owner() {
        let cache = ThumbnailCache::default();
        assert!(cache.begin(1, &key("a.png")));
        assert!(!cache.begin(1, &key("a.png")));
        assert!(cache.is_pending(&key("a.png")));
        assert_eq!(cache.pending_len(1), 1);
        assert_eq!(cache.pending_len(2), 0);
        cache.finish(&key("a.png"));
        assert!(!cache.is_pending(&key("a.png")));
    }

    #[test]
    fn failures_remember_the_mtime_and_can_be_swept_per_owner() {
        let cache = ThumbnailCache::default();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        cache.mark_failed(1, key("a.png"), Some(modified));
        cache.mark_failed(2, key("b.png"), None);
        assert_eq!(cache.failure(&key("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(&key("b.png")), Some(None));
        assert_eq!(cache.failed_count(1), 1);
        assert_eq!(cache.failed_count(2), 1);

        cache.retain_failures_owner(2, |_| false);
        assert_eq!(cache.failure(&key("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(&key("b.png")), None);
    }

    #[test]
    fn attempts_are_lifetime_counters_per_owner() {
        let cache = ThumbnailCache::default();
        cache.bump_attempts(1);
        cache.bump_attempts(1);
        cache.bump_attempts(2);
        cache.clear_owner(1);
        assert_eq!(cache.attempts(1), 2);
        assert_eq!(cache.attempts(2), 1);
    }
}