//! Shared thumbnail cache for the sidebar strip and the guide page.
//!
//! Both surfaces decode the same way (mtime-keyed cover tiles, background
//! decode, failures remembered until the file changes), so the bookkeeping
//! lives here instead of being duplicated per controller.

use super::*;

/// Decoded tiles plus the per-path state that keeps them from being retried
/// on every frame. Cloning shares the cache: render closures can take a copy
/// without duplicating the map.
#[derive(Default, Clone)]
pub(super) struct ThumbnailCache {
    state: Rc<RefCell<ThumbnailState>>,
}

#[derive(Default)]
struct ThumbnailState {
    images: HashMap<PathBuf, (std::time::SystemTime, Arc<RenderImage>)>,
    pending: HashSet<PathBuf>,
    /// Files whose decode failed, keyed by the mtime at the failure. `None`
    /// means the file could not be stat'ed at all.
    failed: HashMap<PathBuf, Option<std::time::SystemTime>>,
    /// Lifetime decode attempts, used by regression tests.
    attempts: u64,
}

impl ThumbnailCache {
    pub(super) fn get(&self, path: &Path) -> Option<Arc<RenderImage>> {
        self.state
            .borrow()
            .images
            .get(path)
            .map(|(_, image)| image.clone())
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        self.state.borrow().images.contains_key(path)
    }

    pub(super) fn cached_at(&self, path: &Path, modified: std::time::SystemTime) -> bool {
        self.state
            .borrow()
            .images
            .get(path)
            .is_some_and(|(mtime, _)| *mtime == modified)
    }

    /// The mtime recorded for a failed decode, if this path is blocked.
    pub(super) fn failure(
        &self,
        path: &Path,
    ) -> Option<Option<std::time::SystemTime>> {
        self.state.borrow().failed.get(path).copied()
    }

    pub(super) fn mark_failed(&self, path: PathBuf, modified: Option<std::time::SystemTime>) {
        self.state.borrow_mut().failed.insert(path, modified);
    }

    pub(super) fn clear_failure(&self, path: &Path) {
        self.state.borrow_mut().failed.remove(path);
    }

    pub(super) fn begin(&self, path: &Path) -> bool {
        self.state.borrow_mut().pending.insert(path.to_path_buf())
    }

    pub(super) fn finish(&self, path: &Path) {
        self.state.borrow_mut().pending.remove(path);
    }

    pub(super) fn is_pending(&self, path: &Path) -> bool {
        self.state.borrow().pending.contains(path)
    }

    pub(super) fn pending_len(&self) -> usize {
        self.state.borrow().pending.len()
    }

    pub(super) fn bump_attempts(&self) {
        let mut state = self.state.borrow_mut();
        state.attempts = state.attempts.wrapping_add(1);
    }

    pub(super) fn attempts(&self) -> u64 {
        self.state.borrow().attempts
    }

    pub(super) fn store(
        &self,
        path: PathBuf,
        modified: std::time::SystemTime,
        image: Arc<RenderImage>,
    ) -> Option<Arc<RenderImage>> {
        let mut state = self.state.borrow_mut();
        state.failed.remove(&path);
        state
            .images
            .insert(path, (modified, image))
            .map(|(_, previous)| previous)
    }

    pub(super) fn remove(&self, path: &Path) -> Option<Arc<RenderImage>> {
        self.state
            .borrow_mut()
            .images
            .remove(path)
            .map(|(_, image)| image)
    }

    pub(super) fn drain(&self) -> Vec<Arc<RenderImage>> {
        self.state
            .borrow_mut()
            .images
            .drain()
            .map(|(_, (_, image))| image)
            .collect()
    }

    /// Drop tiles whose path fails `keep`, returning the textures to release.
    pub(super) fn retain(&self, mut keep: impl FnMut(&Path) -> bool) -> Vec<Arc<RenderImage>> {
        let mut removed = Vec::new();
        self.state.borrow_mut().images.retain(|path, (_, image)| {
            if keep(path) {
                true
            } else {
                removed.push(image.clone());
                false
            }
        });
        removed
    }

    pub(super) fn retain_failures(&self, mut keep: impl FnMut(&Path) -> bool) {
        self.state.borrow_mut().failed.retain(|path, _| keep(path));
    }

    pub(super) fn clear_failures(&self) {
        self.state.borrow_mut().failed.clear();
    }

    pub(super) fn clear(&self) {
        let mut state = self.state.borrow_mut();
        state.images.clear();
        state.pending.clear();
        state.failed.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.state.borrow().images.is_empty()
    }

    pub(super) fn failed_count(&self) -> usize {
        self.state.borrow().failed.len()
    }
}

/// Decode `path` straight to a cover-sized tile for the given device size.
pub(super) async fn decode_cover(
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
    use std::time::{Duration, SystemTime};

    fn path(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn pending_entries_are_per_path() {
        let cache = ThumbnailCache::default();
        assert!(cache.begin(Path::new("a.png")));
        assert!(!cache.begin(Path::new("a.png")));
        assert!(cache.is_pending(Path::new("a.png")));
        assert_eq!(cache.pending_len(), 1);
        cache.finish(Path::new("a.png"));
        assert!(!cache.is_pending(Path::new("a.png")));
    }

    #[test]
    fn failures_remember_the_mtime_and_can_be_swept() {
        let cache = ThumbnailCache::default();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        cache.mark_failed(path("a.png"), Some(modified));
        cache.mark_failed(path("b.png"), None);
        assert_eq!(cache.failure(Path::new("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(Path::new("b.png")), Some(None));
        assert_eq!(cache.failed_count(), 2);

        cache.retain_failures(|path| path == Path::new("a.png"));
        assert_eq!(cache.failure(Path::new("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(Path::new("b.png")), None);
    }

    #[test]
    fn attempts_are_lifetime_counters() {
        let cache = ThumbnailCache::default();
        cache.bump_attempts();
        cache.bump_attempts();
        cache.clear();
        assert_eq!(cache.attempts(), 2);
    }
}