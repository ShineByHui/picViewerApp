//! Process-wide thumbnail cache for the sidebar strip and the guide page.
//!
//! Tiles are keyed by path, color mode and target device size: the sidebar
//! decodes 40 px squares and the guide page 64 px ones, and two windows
//! showing the same folder reuse each other's tiles. Entries remember the
//! window that created them so one window changing folders does not evict the
//! other's strip.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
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
    /// Decoding converts into the window's working space, so tiles decoded for
    /// another color mode are not interchangeable (the document cache keys on
    /// the mode for the same reason).
    pub(crate) mode: ColorSpaceMode,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl ThumbKey {
    pub(crate) fn new(
        path: impl Into<PathBuf>,
        mode: ColorSpaceMode,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            path: path.into(),
            mode,
            width,
            height,
        }
    }
}

/// A window can own several thumbnail surfaces; sidebar and guide page must
/// not clear each other when one changes folders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ThumbOwner {
    window: u64,
    surface: u8,
}

impl ThumbOwner {
    pub(crate) fn sidebar(window: u64) -> Self {
        Self { window, surface: 0 }
    }

    pub(crate) fn guide(window: u64) -> Self {
        Self { window, surface: 1 }
    }

    pub(crate) fn gallery(window: u64) -> Self {
        Self { window, surface: 2 }
    }

    pub(crate) fn culling(window: u64) -> Self {
        Self { window, surface: 3 }
    }

    fn window(self) -> u64 {
        self.window
    }
}

impl From<u64> for ThumbOwner {
    fn from(window: u64) -> Self {
        Self::sidebar(window)
    }
}

/// Process-wide thumbnail limits. Entries are small (a few KB each), but
/// closed windows must not leave their strips cached forever.
const MAX_ENTRIES: usize = 512;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FAILURES: usize = 256;

fn image_bytes(image: &Arc<RenderImage>) -> u64 {
    image
        .as_bytes(0)
        .map(|bytes| bytes.len() as u64)
        .unwrap_or_else(|| {
            let size = image.size(0);
            (size.width.0.max(0) as u64)
                .saturating_mul(size.height.0.max(0) as u64)
                .saturating_mul(4)
        })
}

struct ThumbEntry {
    /// Every window currently displaying this tile.
    owners: HashSet<ThumbOwner>,
    modified: SystemTime,
    image: Arc<RenderImage>,
    bytes: u64,
    last_used: u64,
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
    /// Monotonic stamp used for access-order eviction.
    clock: u64,
    bytes: u64,
    /// One in-flight decode per key: (owner, request token).
    pending: HashMap<ThumbKey, (ThumbOwner, u64)>,
    next_request: u64,
    /// Failed decodes keyed by the mtime at the failure. `None` means stat
    /// itself failed. Per-owner so one window's failure never blocks another
    /// window showing the same tile.
    failed: HashMap<ThumbOwner, HashMap<ThumbKey, (Option<SystemTime>, u64)>>,
    fail_clock: u64,
    /// Lifetime decode attempts per owner, used by regression tests.
    #[cfg(debug_assertions)]
    attempts: HashMap<ThumbOwner, u64>,
}

impl ThumbnailCache {
    pub(crate) fn get(
        &self,
        owner: impl Into<ThumbOwner>,
        key: &ThumbKey,
    ) -> Option<Arc<RenderImage>> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        let image = state.images.get(key).map(|entry| entry.image.clone())?;
        let stamp = next_stamp(&mut state);
        if let Some(entry) = state.images.get_mut(key) {
            entry.last_used = stamp;
            entry.owners.insert(owner);
        }
        Some(image)
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, key: &ThumbKey) -> bool {
        self.state.borrow().images.contains_key(key)
    }

    #[cfg(test)]
    pub(crate) fn failure(
        &self,
        owner: impl Into<ThumbOwner>,
        key: &ThumbKey,
    ) -> Option<Option<SystemTime>> {
        let owner = owner.into();
        self.state
            .borrow()
            .failed
            .get(&owner)
            .and_then(|failures| failures.get(key))
            .map(|(modified, _)| *modified)
    }

    pub(crate) fn mark_failed(
        &self,
        owner: impl Into<ThumbOwner>,
        key: ThumbKey,
        modified: Option<SystemTime>,
    ) {
        record_failure(&mut self.state.borrow_mut(), owner.into(), key, modified);
    }

    pub(crate) fn clear_failures_owner(&self, owner: impl Into<ThumbOwner>) {
        let owner = owner.into();
        self.state.borrow_mut().failed.remove(&owner);
    }

    /// Start a decode and return its request token, or None when another
    /// request already owns this key.
    #[cfg(test)]
    pub(crate) fn begin(&self, owner: impl Into<ThumbOwner>, key: &ThumbKey) -> Option<u64> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        if state.pending.contains_key(key) {
            return None;
        }
        let token = state.next_request;
        state.next_request = state.next_request.wrapping_add(1);
        state.pending.insert(key.clone(), (owner, token));
        Some(token)
    }

    /// Claim a tile for decoding when it is neither cached at `modified` nor
    /// already failed at it. A successful claim clears the owner's stale
    /// failure record; the completion callback re-records it on error.
    pub(crate) fn request(
        &self,
        owner: impl Into<ThumbOwner>,
        key: &ThumbKey,
        modified: SystemTime,
    ) -> Option<u64> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        if state.pending.contains_key(key) {
            return None;
        }
        if state
            .images
            .get(key)
            .is_some_and(|entry| entry.modified == modified)
        {
            return None;
        }
        if state
            .failed
            .get(&owner)
            .and_then(|failures| failures.get(key))
            .is_some_and(|(failed_at, _)| *failed_at == Some(modified))
        {
            return None;
        }
        let token = state.next_request;
        state.next_request = state.next_request.wrapping_add(1);
        state.pending.insert(key.clone(), (owner, token));
        let empty = match state.failed.get_mut(&owner) {
            Some(failures) => {
                failures.remove(key);
                failures.is_empty()
            }
            None => false,
        };
        if empty {
            state.failed.remove(&owner);
        }
        #[cfg(debug_assertions)]
        {
            *state.attempts.entry(owner).or_default() += 1;
        }
        Some(token)
    }

    /// Whether a tile can be trusted without a `stat`: it is in flight, already
    /// cached, or failed for this owner. Used to keep steady-state frames off
    /// the filesystem between revalidation ticks.
    pub(crate) fn trust_without_stat(&self, owner: impl Into<ThumbOwner>, key: &ThumbKey) -> bool {
        let owner = owner.into();
        let state = self.state.borrow();
        state.pending.contains_key(key)
            || state.images.contains_key(key)
            || state
                .failed
                .get(&owner)
                .is_some_and(|failures| failures.contains_key(key))
    }

    /// Atomically accept a finished decode and store it. A stale owner/token
    /// leaves the newer request and cache untouched.
    pub(crate) fn complete(
        &self,
        owner: impl Into<ThumbOwner>,
        token: u64,
        key: ThumbKey,
        modified: SystemTime,
        image: Arc<RenderImage>,
    ) -> Option<Vec<Arc<RenderImage>>> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        if state.pending.get(&key) != Some(&(owner, token)) {
            return None;
        }
        state.pending.remove(&key);
        Some(store_locked(&mut state, owner, key, modified, image))
    }

    /// Record a failed decode only when the owner/token still own the key.
    pub(crate) fn fail(
        &self,
        owner: impl Into<ThumbOwner>,
        token: u64,
        key: ThumbKey,
        modified: Option<SystemTime>,
    ) -> bool {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        if state.pending.get(&key) != Some(&(owner, token)) {
            return false;
        }
        state.pending.remove(&key);
        record_failure(&mut state, owner, key, modified);
        true
    }

    #[cfg(test)]
    pub(crate) fn is_pending(&self, key: &ThumbKey) -> bool {
        self.state.borrow().pending.contains_key(key)
    }

    pub(crate) fn pending_len(&self, owner: impl Into<ThumbOwner>) -> usize {
        let owner = owner.into();
        self.state
            .borrow()
            .pending
            .values()
            .filter(|(candidate, _)| *candidate == owner)
            .count()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn attempts(&self, owner: impl Into<ThumbOwner>) -> u64 {
        let owner = owner.into();
        self.state
            .borrow()
            .attempts
            .get(&owner)
            .copied()
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn store_for_test(
        &self,
        owner: impl Into<ThumbOwner>,
        key: ThumbKey,
        modified: SystemTime,
        image: Arc<RenderImage>,
    ) -> Vec<Arc<RenderImage>> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        store_locked(&mut state, owner, key, modified, image)
    }

    pub(crate) fn remove(&self, key: &ThumbKey) -> Option<Arc<RenderImage>> {
        remove_entry(&mut self.state.borrow_mut(), key)
    }

    /// Drop one window's tiles whose key fails `keep`, returning the textures.
    pub(crate) fn retain_owner(
        &self,
        owner: impl Into<ThumbOwner>,
        mut keep: impl FnMut(&ThumbKey) -> bool,
    ) -> Vec<Arc<RenderImage>> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        let stale: Vec<ThumbKey> = state
            .images
            .iter()
            .filter(|(key, entry)| entry.owners.contains(&owner) && !keep(key))
            .map(|(key, _)| key.clone())
            .collect();
        let mut released = Vec::new();
        for key in stale {
            let empty = {
                let Some(entry) = state.images.get_mut(&key) else {
                    continue;
                };
                entry.owners.remove(&owner);
                entry.owners.is_empty()
            };
            if empty && let Some(image) = remove_entry(&mut state, &key) {
                released.push(image);
            }
        }
        released
    }

    pub(crate) fn retain_failures_owner(
        &self,
        owner: impl Into<ThumbOwner>,
        mut keep: impl FnMut(&ThumbKey) -> bool,
    ) {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        let empty = match state.failed.get_mut(&owner) {
            Some(failures) => {
                failures.retain(|key, _| keep(key));
                failures.is_empty()
            }
            None => false,
        };
        if empty {
            state.failed.remove(&owner);
        }
    }

    /// Stop one window's interest in its tiles. A tile still referenced by
    /// another window stays cached; only an empty owner set removes it.
    pub(crate) fn clear_owner(&self, owner: impl Into<ThumbOwner>) -> Vec<Arc<RenderImage>> {
        let owner = owner.into();
        let mut state = self.state.borrow_mut();
        let keys: Vec<ThumbKey> = state
            .images
            .iter()
            .filter(|(_, entry)| entry.owners.contains(&owner))
            .map(|(key, _)| key.clone())
            .collect();
        let mut images = Vec::new();
        for key in keys {
            let empty = {
                let Some(entry) = state.images.get_mut(&key) else {
                    continue;
                };
                entry.owners.remove(&owner);
                entry.owners.is_empty()
            };
            if empty && let Some(image) = remove_entry(&mut state, &key) {
                images.push(image);
            }
        }
        state
            .pending
            .retain(|_, (candidate, _)| *candidate != owner);
        state.failed.remove(&owner);
        images
    }

    /// Remove everything owned by windows that no longer exist.
    pub(crate) fn clear_owners_not(&self, alive: &HashSet<u64>) -> Vec<Arc<RenderImage>> {
        let mut state = self.state.borrow_mut();
        let keys: Vec<ThumbKey> = state.images.keys().cloned().collect();
        let mut images = Vec::new();
        for key in keys {
            let empty = {
                let Some(entry) = state.images.get_mut(&key) else {
                    continue;
                };
                entry.owners.retain(|owner| alive.contains(&owner.window()));
                entry.owners.is_empty()
            };
            if empty && let Some(image) = remove_entry(&mut state, &key) {
                images.push(image);
            }
        }
        state
            .pending
            .retain(|_, (owner, _)| alive.contains(&owner.window()));
        state
            .failed
            .retain(|owner, _| alive.contains(&owner.window()));
        #[cfg(debug_assertions)]
        state
            .attempts
            .retain(|owner, _| alive.contains(&owner.window()));
        images
    }

    #[cfg(test)]
    fn trim_to(&self, max_bytes: u64, max_entries: usize) -> Vec<Arc<RenderImage>> {
        trim_locked(&mut self.state.borrow_mut(), max_bytes, max_entries)
    }

    /// Cached entries currently owned by `owner`, used by UI tests.
    #[doc(hidden)]
    pub(crate) fn owner_len(&self, owner: impl Into<ThumbOwner>) -> usize {
        let owner = owner.into();
        self.state
            .borrow()
            .images
            .values()
            .filter(|entry| entry.owners.contains(&owner))
            .count()
    }

    pub(crate) fn failed_count(&self, owner: impl Into<ThumbOwner>) -> usize {
        let owner = owner.into();
        self.state
            .borrow()
            .failed
            .get(&owner)
            .map_or(0, |failures| failures.len())
    }
}

fn store_locked(
    state: &mut ThumbnailState,
    owner: ThumbOwner,
    key: ThumbKey,
    modified: SystemTime,
    image: Arc<RenderImage>,
) -> Vec<Arc<RenderImage>> {
    // A successful decode invalidates every owner's failure for this tile.
    state.failed.retain(|_, failures| {
        failures.remove(&key);
        !failures.is_empty()
    });
    let mut owners = HashSet::from([owner]);
    if let Some(previous) = state.images.get(&key) {
        owners.extend(previous.owners.iter().copied());
    }
    let mut released = Vec::new();
    if let Some(previous) = remove_entry(state, &key) {
        released.push(previous);
    }
    let bytes = image_bytes(&image);
    let last_used = next_stamp(state);
    state.bytes = state.bytes.saturating_add(bytes);
    state.images.insert(
        key,
        ThumbEntry {
            owners,
            modified,
            image,
            bytes,
            last_used,
        },
    );
    released.extend(trim_locked(state, MAX_BYTES, MAX_ENTRIES));
    released
}

fn remove_entry(state: &mut ThumbnailState, key: &ThumbKey) -> Option<Arc<RenderImage>> {
    let entry = state.images.remove(key)?;
    state.bytes = state.bytes.saturating_sub(entry.bytes);
    Some(entry.image)
}

fn record_failure(
    state: &mut ThumbnailState,
    owner: ThumbOwner,
    key: ThumbKey,
    modified: Option<SystemTime>,
) {
    let stamp = state.fail_clock;
    state.fail_clock = state.fail_clock.wrapping_add(1);
    state
        .failed
        .entry(owner)
        .or_default()
        .insert(key, (modified, stamp));
    while state
        .failed
        .values()
        .map(|failures| failures.len())
        .sum::<usize>()
        > MAX_FAILURES
    {
        let Some(oldest) = state
            .failed
            .iter()
            .flat_map(|(owner, failures)| {
                failures
                    .iter()
                    .map(move |(key, (_, stamp))| ((*owner, key.clone()), *stamp))
            })
            .min_by_key(|(_, stamp)| *stamp)
            .map(|(entry, _)| entry)
        else {
            break;
        };
        let empty = match state.failed.get_mut(&oldest.0) {
            Some(failures) => {
                failures.remove(&oldest.1);
                failures.is_empty()
            }
            None => false,
        };
        if empty {
            state.failed.remove(&oldest.0);
        }
    }
}

fn next_stamp(state: &mut ThumbnailState) -> u64 {
    let stamp = state.clock;
    state.clock = state.clock.wrapping_add(1);
    stamp
}

fn trim_locked(
    state: &mut ThumbnailState,
    max_bytes: u64,
    max_entries: usize,
) -> Vec<Arc<RenderImage>> {
    let mut evicted = Vec::new();
    while state.images.len() > max_entries || state.bytes > max_bytes {
        let Some(key) = state
            .images
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(entry) = state.images.remove(&key) {
            state.bytes = state.bytes.saturating_sub(entry.bytes);
            evicted.push(entry.image);
        }
    }
    evicted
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

    use gpui_kit::RenderImage;
    use image::{Frame, Rgba, RgbaImage};

    fn key(name: &str) -> ThumbKey {
        ThumbKey::new(name, ColorSpaceMode::Disabled, 40, 40)
    }

    fn image(fill: u8) -> Arc<RenderImage> {
        Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::from_pixel(
            2,
            2,
            Rgba([fill, 0, 0, 255]),
        ))]))
    }

    #[test]
    fn store_evicts_oldest_when_the_entry_limit_is_hit() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        for index in 0..4 {
            cache.store_for_test(1, key(&format!("{index}.png")), epoch, image(index));
        }
        let evicted = cache.trim_to(u64::MAX, 2);
        assert_eq!(evicted.len(), 2);
        assert!(!cache.contains(&key("0.png")));
        assert!(!cache.contains(&key("1.png")));
        assert!(cache.contains(&key("2.png")));
        assert!(cache.contains(&key("3.png")));
    }

    #[test]
    fn recently_viewed_tile_survives_eviction() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        for index in 0..3 {
            cache.store_for_test(1, key(&format!("{index}.png")), epoch, image(index));
        }
        // Touching the oldest entry makes the middle one the LRU victim.
        assert!(cache.get(1, &key("0.png")).is_some());
        let evicted = cache.trim_to(u64::MAX, 2);
        assert_eq!(evicted.len(), 1);
        assert!(cache.contains(&key("0.png")));
        assert!(!cache.contains(&key("1.png")));
        assert!(cache.contains(&key("2.png")));
    }

    #[test]
    fn sidebar_clear_does_not_remove_guide_tiles() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        let sidebar = ThumbOwner::sidebar(7);
        let guide = ThumbOwner::guide(7);
        cache.store_for_test(
            sidebar,
            ThumbKey::new("side.png", ColorSpaceMode::Disabled, 40, 40),
            epoch,
            image(1),
        );
        cache.store_for_test(
            guide,
            ThumbKey::new("guide.png", ColorSpaceMode::Disabled, 64, 64),
            epoch,
            image(2),
        );

        cache.clear_owner(sidebar);
        assert!(!cache.contains(&ThumbKey::new("side.png", ColorSpaceMode::Disabled, 40, 40)));
        assert!(
            cache.contains(&ThumbKey::new(
                "guide.png",
                ColorSpaceMode::Disabled,
                64,
                64
            )),
            "the guide page must keep its own surface"
        );
    }

    #[test]
    fn shared_tile_survives_one_owner_clear() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        cache.store_for_test(1, key("shared.png"), epoch, image(1));
        // The second window renders the tile and registers interest.
        assert!(cache.get(2, &key("shared.png")).is_some());

        assert!(cache.clear_owner(1).is_empty());
        assert!(
            cache.contains(&key("shared.png")),
            "the second window still references the tile"
        );
        let released = cache.clear_owner(2);
        assert_eq!(released.len(), 1);
        assert!(!cache.contains(&key("shared.png")));
    }

    #[test]
    fn dead_owners_are_swept_with_their_pending_and_failures() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        cache.store_for_test(1, key("dead.png"), epoch, image(1));
        cache.store_for_test(2, key("alive.png"), epoch, image(2));
        cache.mark_failed(1, key("dead-fail.png"), None);
        cache.begin(1, &key("dead-pending.png"));
        cache.begin(2, &key("alive-pending.png"));

        let alive = HashSet::from([2]);
        let released = cache.clear_owners_not(&alive);
        assert_eq!(released.len(), 1);
        assert!(!cache.contains(&key("dead.png")));
        assert!(cache.contains(&key("alive.png")));
        assert_eq!(cache.failure(1, &key("dead-fail.png")), None);
        assert!(!cache.is_pending(&key("dead-pending.png")));
        assert!(cache.is_pending(&key("alive-pending.png")));
    }

    #[test]
    fn pending_entries_are_per_key_and_owner() {
        let cache = ThumbnailCache::default();
        let token = cache.begin(1, &key("a.png")).expect("first request starts");
        assert!(cache.begin(1, &key("a.png")).is_none());
        assert!(cache.is_pending(&key("a.png")));
        assert_eq!(cache.pending_len(1), 1);
        assert_eq!(cache.pending_len(2), 0);
        assert!(
            cache
                .complete(1, token, key("a.png"), SystemTime::UNIX_EPOCH, image(1))
                .is_some()
        );
        assert!(!cache.is_pending(&key("a.png")));
    }

    #[test]
    fn stale_request_cannot_clear_or_replace_a_newer_one() {
        let cache = ThumbnailCache::default();
        let key = key("shared.png");
        let old = cache.begin(1, &key).expect("old request starts");
        // The same window changed folders and starts the key again.
        cache.clear_owner(1);
        let current = cache.begin(1, &key).expect("new request starts");

        assert!(
            cache
                .complete(1, old, key.clone(), SystemTime::UNIX_EPOCH, image(1))
                .is_none(),
            "a stale result must not be stored"
        );
        assert!(!cache.contains(&key));
        assert!(cache.is_pending(&key));
        assert!(!cache.fail(1, old, key.clone(), None));

        assert!(
            cache
                .complete(1, current, key.clone(), SystemTime::UNIX_EPOCH, image(2))
                .is_some()
        );
        assert!(cache.contains(&key));
    }

    #[test]
    fn another_windows_late_finish_keeps_the_new_pending() {
        let cache = ThumbnailCache::default();
        let key = key("other.png");
        let old = cache.begin(1, &key).expect("old request starts");
        cache.clear_owner(1);
        let current = cache.begin(2, &key).expect("new request starts");

        assert!(!cache.fail(1, old, key.clone(), None));
        assert!(cache.is_pending(&key));
        assert_eq!(cache.pending_len(2), 1);
        assert!(
            cache
                .complete(2, current, key, SystemTime::UNIX_EPOCH, image(2))
                .is_some()
        );
    }

    #[test]
    fn failures_remember_the_mtime_and_can_be_swept_per_owner() {
        let cache = ThumbnailCache::default();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        cache.mark_failed(1, key("a.png"), Some(modified));
        cache.mark_failed(2, key("b.png"), None);
        assert_eq!(cache.failure(1, &key("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(2, &key("b.png")), Some(None));
        assert_eq!(cache.failed_count(1), 1);
        assert_eq!(cache.failed_count(2), 1);

        cache.retain_failures_owner(2, |_| false);
        assert_eq!(cache.failure(1, &key("a.png")), Some(Some(modified)));
        assert_eq!(cache.failure(2, &key("b.png")), None);
    }

    #[test]
    fn one_owners_failure_does_not_block_another_window() {
        let cache = ThumbnailCache::default();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(5);
        cache.mark_failed(1, key("shared.png"), Some(modified));

        assert_eq!(cache.failure(1, &key("shared.png")), Some(Some(modified)));
        assert_eq!(
            cache.failure(2, &key("shared.png")),
            None,
            "a second window must retry the tile instead of inheriting the first failure"
        );

        // A successful decode by either owner clears every failure for the
        // tile, because the pixels are now known to be readable.
        let token = cache.begin(2, &key("shared.png")).expect("retry starts");
        assert!(
            cache
                .complete(2, token, key("shared.png"), modified, image(1))
                .is_some()
        );
        assert_eq!(cache.failure(1, &key("shared.png")), None);
    }

    #[test]
    fn attempts_are_lifetime_counters_per_owner() {
        let cache = ThumbnailCache::default();
        let epoch = SystemTime::UNIX_EPOCH;
        cache.request(1, &key("a.png"), epoch);
        cache.request(1, &key("b.png"), epoch);
        cache.request(2, &key("c.png"), epoch);
        cache.clear_owner(1);
        assert_eq!(cache.attempts(1), 2);
        assert_eq!(cache.attempts(2), 1);
    }
}
