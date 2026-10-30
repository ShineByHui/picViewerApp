use super::*;

pub(super) type LoadResult = Result<ImageDocument, ImageError>;
pub(super) type LoadKey = (PathBuf, u16, ColorSpaceMode);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadPurpose {
    Open,
    Preload,
}

/// One in-flight decode. Open and preload both join the same job, so a file
/// that is already being preloaded is not decoded twice.
pub(super) struct LoadJob {
    pub(super) waiters: Vec<oneshot::Sender<LoadResult>>,
    pub(super) cache_result: bool,
}

pub(super) enum PreloadProbe {
    Decode(Option<ImageMeta>),
    Skip,
}

/// A prefetched document plus the rotation it was decoded with. Rotating the
/// viewer invalidates every entry, because the cache stores rotated pixels.
#[derive(Clone)]
pub(super) struct CachedDocument {
    pub(super) rotation: u16,
    pub(super) document: ImageDocument,
}

/// Process-wide cap for decoded-image caches. A single window may use its own
/// mode budget, but N windows must not multiply that into unbounded memory.
pub(super) const GLOBAL_CACHE_BUDGET: u64 = PRELOAD_EXTENDED_BUDGET;
static GLOBAL_CACHE_BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) fn global_cache_bytes() -> u64 {
    GLOBAL_CACHE_BYTES.load(Ordering::Relaxed)
}

fn subtract_global_cache(bytes: u64) {
    let _ = GLOBAL_CACHE_BYTES.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}

pub(super) fn cache_over_global_budget() -> bool {
    global_cache_bytes() > GLOBAL_CACHE_BUDGET
}

pub(super) fn preload_budget(mode: i32) -> u64 {
    match mode {
        0 => 0,
        2 => PRELOAD_EXTENDED_BUDGET,
        _ => PRELOAD_ADJACENT_BUDGET,
    }
}

/// Decoded-image cache, in-flight decodes and preload bookkeeping for one
/// window. It owns the byte accounting; the window only decides what to load.
#[derive(Default)]
pub(super) struct DocumentService {
    pub(super) load_jobs: HashMap<LoadKey, LoadJob>,
    pub(super) cache: HashMap<PathBuf, CachedDocument>,
    pub(super) cache_order: VecDeque<PathBuf>,
    pub(super) cache_bytes: u64,
    pub(super) cache_budget: u64,
    /// Paths currently probing metadata before a preload decode starts.
    pub(super) preload_inflight: HashSet<PathBuf>,
    pub(super) preload_mode: i32,
}

impl DocumentService {
    pub(super) fn has_load_job(&self, path: &Path) -> bool {
        self.load_jobs
            .keys()
            .any(|(job_path, _, _)| job_path == path)
    }

    pub(super) fn take_cached(
        &mut self,
        path: &PathBuf,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<ImageDocument> {
        let cached = self.cache.get(path)?;
        if cached.rotation != rotation {
            self.remove_cached(path);
            return None;
        }
        let document = cached.document.clone();
        let current_size = std::fs::metadata(path).ok().map(|metadata| metadata.len());
        if current_size != Some(document.meta.file_size) {
            self.remove_cached(path);
            return None;
        }
        if document.color_mode != mode {
            self.remove_cached(path);
            return None;
        }
        self.remove_cached(path);
        Some(document)
    }

    pub(super) fn remove_cached(&mut self, path: &PathBuf) {
        if let Some(cached) = self.cache.remove(path) {
            let bytes = cached.document.memory_estimate();
            self.cache_bytes = self.cache_bytes.saturating_sub(bytes);
            subtract_global_cache(bytes);
        }
        self.cache_order.retain(|entry| entry != path);
    }

    pub(super) fn clear_cache(&mut self) {
        subtract_global_cache(self.cache_bytes);
        self.cache.clear();
        self.cache_order.clear();
        self.cache_bytes = 0;
    }

    pub(super) fn insert_cache(
        &mut self,
        document: ImageDocument,
        rotation: u16,
        current_path: Option<&Path>,
        cx: &mut Context<MainWindow>,
    ) {
        if self.cache_budget == 0 || current_path == Some(document.path.as_path()) {
            return;
        }
        let bytes = document.memory_estimate();
        if bytes == 0 || bytes > self.cache_budget / 2 {
            return;
        }
        // Preloading a long animation would pin hundreds of megabytes for a
        // file the user may never open; above 32 MiB decoded it is re-decoded.
        const MAX_PRELOADED_ANIMATION_BYTES: u64 = 32 * 1024 * 1024;
        if document.is_animated() && bytes > MAX_PRELOADED_ANIMATION_BYTES {
            return;
        }
        self.remove_cached(&document.path);
        let path = document.path.clone();
        self.cache_bytes = self.cache_bytes.saturating_add(bytes);
        GLOBAL_CACHE_BYTES.fetch_add(bytes, Ordering::Relaxed);
        self.cache
            .insert(path.clone(), CachedDocument { rotation, document });
        self.cache_order.push_back(path);
        self.trim_cache();

        if cache_over_global_budget() {
            let entity_id = cx.entity().entity_id();
            cx.defer(move |cx| crate::windows::trim_other_window_caches(cx, entity_id));
        }
    }

    pub(super) fn trim_cache(&mut self) {
        while self.cache_bytes > self.cache_budget
            || self.cache.len() > 32
            || cache_over_global_budget()
        {
            let Some(oldest) = self.cache_order.pop_front() else {
                break;
            };
            if let Some(cached) = self.cache.remove(&oldest) {
                let bytes = cached.document.memory_estimate();
                self.cache_bytes = self.cache_bytes.saturating_sub(bytes);
                subtract_global_cache(bytes);
            }
        }
    }
}

impl Drop for DocumentService {
    fn drop(&mut self) {
        subtract_global_cache(self.cache_bytes);
    }
}
