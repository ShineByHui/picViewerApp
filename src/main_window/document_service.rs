use super::*;

use crate::decode_jobs::JobStart;
use crate::document_cache::{CachePin, SharedDocumentCache};

pub(super) use crate::decode_jobs::{LoadKey, LoadPurpose, LoadResult};

// The probe exists only for the duration of a preload decision.
#[allow(clippy::large_enum_variant)]
pub(super) enum PreloadProbe {
    Decode(Option<ImageMeta>),
    Skip,
}

/// Process-wide cap for decoded-image caches. A single window may use its own
/// mode budget, but N windows must not multiply that into unbounded memory.
pub(super) const GLOBAL_CACHE_BUDGET: u64 = PRELOAD_EXTENDED_BUDGET;
/// Small-image entries a single window's budget may keep, matching the old
/// per-window cache bound.
const CACHE_ENTRIES_PER_WINDOW: usize = 32;
static GLOBAL_CACHE_BYTES: AtomicU64 = AtomicU64::new(0);

pub(super) fn global_cache_bytes() -> u64 {
    GLOBAL_CACHE_BYTES.load(Ordering::Relaxed)
}

fn subtract_global_cache(bytes: u64) {
    let _ = GLOBAL_CACHE_BYTES.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}

fn adjust_global(previous: u64, next: u64) {
    match next.cmp(&previous) {
        std::cmp::Ordering::Greater => {
            GLOBAL_CACHE_BYTES.fetch_add(next - previous, Ordering::Relaxed);
        }
        std::cmp::Ordering::Less => subtract_global_cache(previous - next),
        std::cmp::Ordering::Equal => {}
    }
}


pub(super) fn preload_budget(mode: i32) -> u64 {
    match mode {
        0 => 0,
        2 => PRELOAD_EXTENDED_BUDGET,
        _ => PRELOAD_ADJACENT_BUDGET,
    }
}

/// A metadata probe faster than this suggests the share answers quickly.
const FAST_NETWORK_PROBE_MS: f64 = 200.0;
/// Probe plus decode below this lets a network preload widen to two images
/// on each side and overlap three jobs.
const FAST_NETWORK_PRELOAD_MS: f64 = 500.0;
/// Above this a preload is too expensive to overlap at all.
const SLOW_NETWORK_PRELOAD_MS: f64 = 1_500.0;

/// How deep and how parallel the current preload window may be. Local folders
/// use the configured distance with no artificial limit; network shares derive
/// both from the measured cost of recent preloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreloadPlan {
    /// Neighbours to preload after the folder cursor.
    ahead: usize,
    /// Neighbours to preload before the folder cursor.
    behind: usize,
    /// Probes plus decodes allowed to overlap.
    in_flight: usize,
}

impl PreloadPlan {
    fn local(distance: isize) -> Self {
        let depth = distance.max(0) as usize;
        Self {
            ahead: depth,
            behind: depth,
            in_flight: usize::MAX,
        }
    }

    /// Measured latency picks a window:
    ///
    /// | probe + decode | ahead | behind | in flight |
    /// | -------------- | ----- | ------ | --------- |
    /// | none yet       | 1     | 0      | 1         |
    /// | probe only     | 1     | 1 if fast | 2 if fast |
    /// | <= 500 ms      | 2     | 2      | 3         |
    /// | <= 1500 ms     | 1     | 1      | 2         |
    /// | slower         | 1     | 0      | 1         |
    ///
    /// The depths are capped by the configured preload distance in
    /// [`preload_offsets`], so Adjacent mode still only looks one away.
    fn network(probe_ms: Option<f64>, decode_ms: Option<f64>) -> Self {
        let Some(probe_ms) = probe_ms else {
            return Self {
                ahead: 1,
                behind: 0,
                in_flight: 1,
            };
        };
        let Some(decode_ms) = decode_ms else {
            // A quick probe proves the share is reachable, but until one
            // decode has been measured keep the one-each-side window.
            let quick = probe_ms < FAST_NETWORK_PROBE_MS;
            return Self {
                ahead: 1,
                behind: usize::from(quick),
                in_flight: if quick { 2 } else { 1 },
            };
        };
        let cost = probe_ms + decode_ms;
        if cost <= FAST_NETWORK_PRELOAD_MS {
            Self {
                ahead: 2,
                behind: 2,
                in_flight: 3,
            }
        } else if cost <= SLOW_NETWORK_PRELOAD_MS {
            Self {
                ahead: 1,
                behind: 1,
                in_flight: 2,
            }
        } else {
            Self {
                ahead: 1,
                behind: 0,
                in_flight: 1,
            }
        }
    }
}

/// Offsets to preload around the folder cursor, nearest-first and forward
/// before backward.
///
/// Local folders use the configured distance on both sides. Network shares
/// use the measured window, never wider than the configured distance.
/// `direction` restricts the result to one side while a slideshow runs: it only
/// travels one way, and preloading the side it just left would re-decode images
/// it will not revisit.
fn preload_offsets(
    network: bool,
    distance: isize,
    plan: PreloadPlan,
    direction: Option<isize>,
) -> Vec<isize> {
    let mut offsets = if !network {
        (-distance..=distance)
            .filter(|offset| *offset != 0)
            .collect::<Vec<_>>()
    } else {
        let limit = distance.max(0) as usize;
        let ahead = plan.ahead.min(limit);
        let behind = plan.behind.min(limit);
        let mut offsets = Vec::with_capacity(ahead + behind);
        for step in 1..=ahead.max(behind) as isize {
            if step <= ahead as isize {
                offsets.push(step);
            }
            if step <= behind as isize {
                offsets.push(-step);
            }
        }
        offsets
    };
    if let Some(direction) = direction {
        offsets.retain(|offset| offset.signum() == direction);
    }
    offsets
}

/// Decoded-image cache view, in-flight decodes and preload bookkeeping for one
/// window. The cache itself is shared through [`AppState`]; the window only
/// owns its budget and the entries it contributed.
#[derive(Default)]
pub(super) struct DocumentService {
    /// Shared with every other main window.
    pub(super) cache: SharedDocumentCache,
    /// Entity id this window's preload budget is charged to.
    pub(super) owner: u64,
    pub(super) cache_budget: u64,
    /// Pin for a document taken from the cache, not yet committed.
    pending_pin: Option<CachePin>,
    /// Cache key selected for a pending open, kept so a stale version can be
    /// removed without touching another window's variants.
    pending_key: Option<crate::document_cache::DocumentKey>,
    /// Pin for the displayed document; when set, the cache owns its bytes.
    current_pin: Option<CachePin>,
    /// Pin for the proxy kept for zoom-out.
    backup_pin: Option<CachePin>,
    /// Bytes held by the currently displayed document (not the preload cache).
    pub(super) current_bytes: u64,
    /// Bytes held by the proxy kept for zoom-out (not the preload cache).
    pub(super) backup_bytes: u64,
    /// EWMA of metadata-probe duration; `None` until one has been measured.
    pub(super) preload_probe_ms: Option<f64>,
    /// EWMA of preload decode duration; `None` until one has completed.
    pub(super) preload_decode_ms: Option<f64>,
    /// Whether the last preload schedule targeted a network share.
    pub(super) preload_network: bool,
    pub(super) preload_mode: i32,
}

impl DocumentService {
    pub(super) fn new(cache: SharedDocumentCache, owner: u64) -> Self {
        let mut service = Self::default();
        service.cache = cache;
        service.owner = owner;
        service
    }

    /// Metadata probes plus preload decodes currently in flight, process-wide.
    pub(super) fn preloads_in_flight(&self, cx: &Context<MainWindow>) -> usize {
        cx.global::<AppState>().services.decode_jobs.preloads_in_flight()
    }

    /// Feed one probe duration into the EWMA used to throttle network
    /// preloads.
    pub(super) fn record_preload_probe(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.preload_probe_ms = Some(match self.preload_probe_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
    }

    /// Feed one preload decode duration into the same adaptive decision.
    pub(super) fn record_preload_decode(&mut self, elapsed: std::time::Duration) {
        let millis = elapsed.as_secs_f64() * 1000.0;
        self.preload_decode_ms = Some(match self.preload_decode_ms {
            Some(previous) => previous * 0.7 + millis * 0.3,
            None => millis,
        });
    }

    pub(super) fn has_load_job(&self, path: &Path, cx: &Context<MainWindow>) -> bool {
        cx.global::<AppState>().services.decode_jobs.has_preload_work(path)
    }

    /// Take a cached document if rotation and color mode still match.
    ///
    /// The caller must verify the file has not changed; `open_path` checks its
    /// size on the background executor so a slow or sleeping volume cannot
    /// stall the UI thread.
    pub(super) fn take_cached(
        &mut self,
        path: &Path,
        rotation: u16,
        mode: ColorSpaceMode,
    ) -> Option<ImageDocument> {
        let (document, key, id) = self
            .cache
            .borrow_mut()
            .take_matching(path, rotation, mode)?;
        self.pending_key = Some(key.clone());
        self.pending_pin = Some(CachePin::new(self.cache.clone(), key, id));
        Some(document)
    }

    pub(super) fn remove_cached(&mut self, path: &Path) {
        let bytes = self.cache.borrow_mut().remove_unpinned_path(path);
        subtract_global_cache(bytes);
    }

    /// Drop this window's cached neighbours; entries preloaded by other
    /// windows stay available to them.
    pub(super) fn clear_cache(&mut self) {
        let bytes = self.cache.borrow_mut().clear_owner(self.owner);
        subtract_global_cache(bytes);
    }

    /// Install the displayed document. A cache pin means the shared cache
    /// already counts these bytes, so `current_bytes` stays zero.
    pub(super) fn set_current_document(
        &mut self,
        document: &ImageDocument,
        pin: Option<CachePin>,
    ) {
        let bytes = if pin.is_some() {
            0
        } else {
            document.memory_estimate()
        };
        let previous = std::mem::replace(&mut self.current_bytes, bytes);
        self.current_pin = pin;
        adjust_global(previous, bytes);
    }

    pub(super) fn discard_pending_pin(&mut self) {
        self.pending_pin = None;
        self.pending_key = None;
    }

    /// Drop the pending lease and remove the exact cache version that failed
    /// the file-identity check. Other versions/rotations stay available.
    pub(super) fn discard_pending_entry(&mut self) {
        self.pending_pin = None;
        if let Some(key) = self.pending_key.take() {
            let bytes = self.cache.borrow_mut().remove(&key);
            subtract_global_cache(bytes);
        }
    }

    pub(super) fn take_pending_pin(&mut self) -> Option<CachePin> {
        self.pending_key = None;
        self.pending_pin.take()
    }

    pub(super) fn take_current_pin(&mut self) -> Option<CachePin> {
        self.current_pin.take()
    }

    pub(super) fn take_backup_pin(&mut self) -> Option<CachePin> {
        self.backup_pin.take()
    }

    pub(super) fn clear_current_and_backup(&mut self) {
        self.pending_pin = None;
        self.current_pin = None;
        self.backup_pin = None;
        let previous = std::mem::replace(&mut self.current_bytes, 0);
        adjust_global(previous, 0);
        let previous = std::mem::replace(&mut self.backup_bytes, 0);
        adjust_global(previous, 0);
    }

    /// Account the proxy kept for zoom-out. A pin means the cache counts it.
    pub(super) fn set_backup_document(
        &mut self,
        backup: Option<&ImageDocument>,
        pin: Option<CachePin>,
    ) {
        let bytes = if pin.is_some() {
            0
        } else {
            backup.map(ImageDocument::memory_estimate).unwrap_or(0)
        };
        let previous = std::mem::replace(&mut self.backup_bytes, bytes);
        self.backup_pin = pin;
        adjust_global(previous, bytes);
    }

    pub(super) fn insert_cache(
        &mut self,
        document: ImageDocument,
        rotation: u16,
        current_path: Option<&Path>,
    ) {
        let Some(path) = document.origin.file_path().map(Path::to_path_buf) else {
            return;
        };
        if self.cache_budget == 0 || current_path == Some(path.as_path()) {
            return;
        }
        if !self.cache_accepts(&document) {
            return;
        }
        let bytes = document.memory_estimate();
        let Some((replaced, _, _)) = self.cache.borrow_mut().insert(
            self.owner,
            path,
            rotation,
            document,
            false,
        ) else {
            return;
        };
        subtract_global_cache(replaced);
        GLOBAL_CACHE_BYTES.fetch_add(bytes, Ordering::Relaxed);
        self.trim_cache();
    }

    /// Insert the displayed document pinned, so other windows can reuse it and
    /// the LRU cannot evict it. Returns None when the cache does not take it.
    pub(super) fn insert_current_cache(
        &mut self,
        document: &ImageDocument,
        rotation: u16,
    ) -> Option<CachePin> {
        let path = document.origin.file_path().map(Path::to_path_buf)?;
        if self.cache_budget == 0 || !self.cache_accepts(document) {
            return None;
        }
        // A fresh decode replaces the same path/rotation/mode entry; other
        // rotations pinned by other windows stay available.
        let bytes = document.memory_estimate();
        let (replaced, key, id) = self.cache.borrow_mut().insert(
            self.owner,
            path,
            rotation,
            document.clone(),
            true,
        )?;
        subtract_global_cache(replaced);
        GLOBAL_CACHE_BYTES.fetch_add(bytes, Ordering::Relaxed);
        self.trim_cache();
        Some(CachePin::new(self.cache.clone(), key, id))
    }

    fn cache_accepts(&self, document: &ImageDocument) -> bool {
        let bytes = document.memory_estimate();
        // One document may use the whole budget: film-size photos decode to
        // more than half of Adjacent's 256 MiB, and rejecting them meant every
        // preload was decoded and thrown away again.
        if bytes == 0 || bytes > self.cache_budget {
            return false;
        }
        // Preloading a long animation would pin hundreds of megabytes for a
        // file the user may never open; above 32 MiB decoded it is re-decoded.
        const MAX_PRELOADED_ANIMATION_BYTES: u64 = 32 * 1024 * 1024;
        !(document.is_animated() && bytes > MAX_PRELOADED_ANIMATION_BYTES)
    }

    /// One-line cache snapshot for memory diagnosis (`PICVIEWER_LOG=debug`).
    pub(super) fn log_cache_stats(&self, event: &str) {
        // RSS is what the OS actually charges the process; comparing it with
        // the tracked bytes tells allocator retention apart from a leak.
        let rss_mib = crate::platform::current()
            .process_resident_bytes()
            .map(|bytes| bytes as f64 / 1_048_576.0)
            .unwrap_or(-1.0);
        let (entries, cache_bytes) = {
            let cache = self.cache.borrow();
            (cache.len(), cache.bytes())
        };
        crate::log_debug!(
            "cache [{}]: {} entries, {:.1} MiB cached + {:.1} MiB current + {:.1} MiB backup; {} live frame(s), {:.1} MiB global, {:.0} MiB budget; RSS {:.1} MiB",
            event,
            entries,
            cache_bytes as f64 / 1_048_576.0,
            self.current_bytes as f64 / 1_048_576.0,
            self.backup_bytes as f64 / 1_048_576.0,
            crate::frame_bridge::live_frame_count(),
            global_cache_bytes() as f64 / 1_048_576.0,
            self.cache_budget as f64 / 1_048_576.0,
            rss_mib,
        );
    }

    /// Trim this window's share, then the process-wide LRU. The displayed and
    /// proxy bytes of every window are part of the global budget, so the cache
    /// limit is reduced by whatever they already hold.
    pub(super) fn trim_cache(&mut self) {
        let cache_bytes = self.cache.borrow().bytes();
        let other_bytes = global_cache_bytes().saturating_sub(cache_bytes);
        let global_limit = GLOBAL_CACHE_BUDGET.saturating_sub(other_bytes);
        let released = self.cache.borrow_mut().trim(
            self.owner,
            self.cache_budget,
            CACHE_ENTRIES_PER_WINDOW,
            global_limit,
        );
        subtract_global_cache(released);
    }

    /// Join or start the shared decode for `path`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_load_job(
        &mut self,
        path: PathBuf,
        rotation: u16,
        mode: ColorSpaceMode,
        known_meta: Option<ImageMeta>,
        purpose: LoadPurpose,
        current_path: Option<PathBuf>,
        cx: &mut Context<MainWindow>,
    ) -> Option<oneshot::Receiver<LoadResult>> {
        let key = (path.clone(), rotation, mode);
        let start = cx.global_mut::<AppState>().services.decode_jobs.start_or_join(
            key.clone(),
            rotation,
            mode,
            purpose,
            self.owner,
            current_path,
        );
        let receiver = match start {
            JobStart::Joined { receiver } => return receiver,
            JobStart::Start { receiver } => receiver,
        };

        let background_path = path.clone();
        // The file the user is opening must not queue behind preloads or scans.
        let priority = if purpose == LoadPurpose::Open {
            Priority::High
        } else {
            Priority::Low
        };
        let task = cx
            .background_executor()
            .spawn_with_priority(priority, async move {
                let started = Instant::now();
                let loaded = match known_meta {
                    Some(meta) => ImageDocument::load_with_known_meta(&background_path, mode, meta),
                    None => ImageDocument::load_with(&background_path, mode),
                };
                let result = loaded.and_then(|document| document.rotated(rotation));
                let elapsed = started.elapsed();
                match &result {
                    Ok(document) => crate::log_debug!(
                        "decode {} ({}x{}, {} frame(s)) took {elapsed:?}",
                        background_path.display(),
                        document.meta.width,
                        document.meta.height,
                        document.meta.frames.max(1)
                    ),
                    Err(error) => crate::log_debug!(
                        "decode {} failed after {elapsed:?}: {error}",
                        background_path.display()
                    ),
                }
                (result, elapsed)
            });
        cx.spawn(async move |_this, cx| {
            let (result, elapsed) = task.await;
            cx.update(|cx| finish_load_job(cx, key, result, elapsed));
        })
        .detach();

        receiver
    }

    /// Preload `path` after a metadata probe decides whether it is worth it.
    pub(super) fn spawn_preload(
        &mut self,
        path: PathBuf,
        rotation: u16,
        mode: ColorSpaceMode,
        current_path: Option<PathBuf>,
        cx: &mut Context<MainWindow>,
    ) {
        if self.cache.borrow().contains_path(&path) || self.has_load_job(&path, cx) {
            return;
        }
        if !cx
            .global_mut::<AppState>()
            .services.decode_jobs
            .begin_probe(&path)
        {
            return;
        }

        let background_path = path.clone();
        let budget = self.cache_budget;
        let task = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let started = Instant::now();
                let probe = crate::image_document::ImageMeta::read(&background_path);
                let elapsed = started.elapsed();
                crate::log_debug!(
                    "preload probe {} took {elapsed:?}",
                    background_path.display()
                );
                let outcome = match probe {
                    Ok(meta) => {
                        if meta.file_size > budget / 2
                            || meta.width as u64 * meta.height as u64 * 4 > budget
                        {
                            PreloadProbe::Skip
                        } else {
                            const MAX_PRELOADED_ANIMATION_FILE: u64 = 16 * 1024 * 1024;
                            let extension = background_path
                                .extension()
                                .and_then(|extension| extension.to_str())
                                .map(|extension| extension.to_ascii_lowercase());
                            let animated = matches!(
                                meta.format,
                                image::ImageFormat::Gif | image::ImageFormat::WebP
                            ) || matches!(extension.as_deref(), Some("apng"));
                            if animated && meta.file_size > MAX_PRELOADED_ANIMATION_FILE {
                                PreloadProbe::Skip
                            } else {
                                PreloadProbe::Decode(Some(meta))
                            }
                        }
                    }
                    Err(_) => PreloadProbe::Decode(None),
                };
                (outcome, elapsed)
            });

        cx.spawn(async move |this, cx| {
            let (probe, elapsed) = task.await;
            // The probe marker must clear even if the owning window closed.
            cx.update(|cx| {
                cx.global_mut::<AppState>().services.decode_jobs.finish_probe(&path);
            });
            let _ = this.update(cx, |this, cx| {
                this.service.record_preload_probe(elapsed);
                let PreloadProbe::Decode(meta) = probe else {
                    return;
                };
                if this.service.cache_budget == 0
                    || this.service.cache.borrow().contains_path(&path)
                {
                    return;
                }
                cx.global_mut::<AppState>().services.decode_jobs.begin_decode(&path);
                this.service.start_load_job(
                    path,
                    rotation,
                    mode,
                    meta,
                    LoadPurpose::Preload,
                    current_path,
                    cx,
                );
            });
        })
        .detach();
    }

    /// Preload neighbors around the current folder cursor.
    ///
    /// `slideshow_direction` is `Some(1)`/`Some(-1)` while a slideshow runs so
    /// only the side it travels toward is preloaded; `None` preloads both ways
    /// (manual browsing, where the user may step back).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn schedule_preload(
        &mut self,
        folder: Option<&Folder>,
        settings: &Settings,
        rotation: u16,
        mode: ColorSpaceMode,
        current_path: Option<PathBuf>,
        slideshow_direction: Option<isize>,
        cx: &mut Context<MainWindow>,
    ) {
        if settings.preloading_mode <= 0 {
            return;
        }
        let Some(folder) = folder else {
            return;
        };
        let distance = if settings.preloading_mode >= 2 { 4 } else { 1 };
        let network = crate::platform::current().is_network_path(&folder.dir);
        if network && !self.preload_network {
            // Measurements from a local folder say nothing about this share.
            self.preload_probe_ms = None;
            self.preload_decode_ms = None;
        }
        self.preload_network = network;
        let plan = if network {
            PreloadPlan::network(self.preload_probe_ms, self.preload_decode_ms)
        } else {
            PreloadPlan::local(distance)
        };
        for offset in preload_offsets(network, distance, plan, slideshow_direction) {
            // A network share is a single link; keep the in-flight preload
            // count within the measured plan so it cannot compete with the
            // foreground load.
            if self.preloads_in_flight(cx) >= plan.in_flight {
                break;
            }
            let Some(path) = folder.peek(offset, settings.loop_folders_enabled).cloned() else {
                continue;
            };
            self.spawn_preload(path, rotation, mode, current_path.clone(), cx);
        }
    }
}

/// Drain a finished process-wide decode: cache it for the owning window when
/// requested, then hand the result to every waiter. Runs on the app context so
/// a closed owner window does not strand other windows' receivers.
fn finish_load_job(
    cx: &mut gpui_kit::App,
    key: LoadKey,
    result: LoadResult,
    elapsed: Duration,
) {
    let Some(job) = cx.global_mut::<AppState>().services.decode_jobs.complete(&key) else {
        return;
    };
    if job.cache_result {
        let current_mode = ColorSpaceMode::from_setting(
            cx.global::<AppState>()
                .settings()
                .color_space_conversion,
        );
        if job.mode == current_mode
            && let Ok(document) = &result
        {
            // The window that started the job may have closed. Fall back to
            // any live window so a joined waiter still gets the cache entry.
            let owner = job.owner;
            let views = cx.global::<AppState>().windows.main_windows.clone();
            let mut ordered: Vec<_> = views
                .iter()
                .filter(|view| view.entity_id().as_u64() == owner)
                .cloned()
                .collect();
            ordered.extend(
                views
                    .into_iter()
                    .filter(|view| view.entity_id().as_u64() != owner),
            );
            for view in ordered {
                let inserted = view
                    .downgrade()
                    .update(cx, |window, _cx| {
                        if window.service.cache_budget == 0 {
                            return false;
                        }
                        window.service.record_preload_decode(elapsed);
                        window.service.insert_cache(
                            document.clone(),
                            job.rotation,
                            job.current_path.as_deref(),
                        );
                        true
                    })
                    .unwrap_or(false);
                if inserted {
                    break;
                }
            }
        }
    }
    for waiter in job.waiters {
        let _ = waiter.send(result.clone());
    }
}

impl Drop for DocumentService {
    fn drop(&mut self) {
        // Cached entries belong to the process-wide cache and stay available
        // to other windows; only this window's displayed/proxy bytes go away.
        subtract_global_cache(self.current_bytes.saturating_add(self.backup_bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo_document() -> (PathBuf, ImageDocument) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/demo.jpg");
        let document = ImageDocument::load(&path).expect("decode demo image");
        (path, document)
    }

    #[test]
    fn cache_hit_returns_and_removes_the_document() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        service
            .cache
            .borrow_mut()
            .insert(service.owner, path.clone(), 0, document.clone(), false);

        let cached = service.take_cached(&path, 0, document.color_mode);
        assert!(cached.is_some());
        assert_eq!(service.cache.borrow().len(), 1);
        assert!(service.pending_pin.is_some());
    }

    #[test]
    fn rotation_and_color_mode_mismatches_keep_other_variants() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        let _ = service
            .cache
            .borrow_mut()
            .insert(service.owner, path.clone(), 0, document.clone(), false);
        assert!(
            service
                .take_cached(&path, 90, document.color_mode)
                .is_none()
        );
        assert_eq!(
            service.cache.borrow().len(),
            1,
            "another rotation must not drop the existing variant"
        );

        let other_mode = match document.color_mode {
            ColorSpaceMode::Disabled => ColorSpaceMode::Srgb,
            _ => ColorSpaceMode::Disabled,
        };
        assert!(service.take_cached(&path, 0, other_mode).is_none());
        assert_eq!(service.cache.borrow().len(), 1);
    }

    #[test]
    fn clear_cache_empties_entries_and_accounting() {
        let (path, document) = demo_document();
        let mut service = DocumentService::default();
        service
            .cache
            .borrow_mut()
            .insert(service.owner, path.clone(), 0, document, false);

        service.clear_cache();

        assert_eq!(service.cache.borrow().len(), 0);
        assert_eq!(service.cache.borrow().bytes(), 0);
    }

    #[test]
    fn backup_document_bytes_replace_instead_of_accumulating() {
        let (_, document) = demo_document();
        let bytes = document.memory_estimate();
        let mut service = DocumentService::default();
        service.set_backup_document(Some(&document), None);
        assert_eq!(service.backup_bytes, bytes);
        service.set_backup_document(None, None);
        assert_eq!(service.backup_bytes, 0);
    }

    #[test]
    fn fresh_decoded_document_replaces_a_stale_cache_entry() {
        use image::{ImageBuffer, Rgba};

        let dir = std::env::temp_dir().join(format!(
            "picviewer-stale-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("changed.png");
        ImageBuffer::from_pixel(2, 2, Rgba([200u8, 0, 0, 255]))
            .save(&path)
            .unwrap();
        let old = ImageDocument::load(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        ImageBuffer::from_pixel(4, 3, Rgba([0u8, 0, 200, 255]))
            .save(&path)
            .unwrap();
        let fresh = ImageDocument::load(&path).unwrap();
        assert_ne!(old.meta.width, fresh.meta.width);

        let mut service = DocumentService::default();
        service.cache_budget = 1 << 40;
        service
            .cache
            .borrow_mut()
            .insert(service.owner, path.clone(), 0, old, false);
        let pin = service
            .insert_current_cache(&fresh, 0)
            .expect("fresh document replaces the entry");
        drop(pin);

        let (cached, _, _) = service
            .cache
            .borrow_mut()
            .take_matching(&path, 0, fresh.color_mode)
            .expect("cache still holds the path");
        assert_eq!(
            (cached.meta.width, cached.meta.height),
            (4, 3),
            "the fresh decode must replace the stale pixels"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clearing_one_window_cache_keeps_another_windows_pinned_document() {
        let (path, document) = demo_document();
        let mode = document.color_mode;
        let cache = Rc::new(RefCell::new(crate::document_cache::DocumentCache::default()));
        let mut first = DocumentService::new(cache.clone(), 1);
        first.cache_budget = 1 << 40;
        let first_pin = first
            .insert_current_cache(&document, 0)
            .expect("first window pins the document");

        let mut second = DocumentService::new(cache.clone(), 2);
        let pinned = second
            .take_cached(&path, 0, mode)
            .expect("second window shares the entry");
        let bytes = cache.borrow().bytes();

        first.clear_cache();
        assert!(
            cache.borrow().contains_path(&path),
            "the other window's pinned entry must survive"
        );
        assert_eq!(cache.borrow().bytes(), bytes);

        drop(first_pin);
        drop(pinned);
        drop(second);
        first.clear_cache();
        assert!(!cache.borrow().contains_path(&path));
        assert_eq!(cache.borrow().bytes(), 0);
    }

    #[test]
    fn pinned_current_document_is_counted_by_the_cache() {
        let (_, document) = demo_document();
        let bytes = document.memory_estimate();
        let mut service = DocumentService::default();
        service.cache_budget = bytes * 2;
        let pin = service
            .insert_current_cache(&document, 0)
            .expect("cache accepts the document");
        service.set_current_document(&document, Some(pin));
        assert_eq!(service.current_bytes, 0);
        assert_eq!(service.cache.borrow().bytes(), bytes);

        service.clear_current_and_backup();
        assert_eq!(service.current_bytes, 0);
    }

    fn preload_plan(ahead: usize, behind: usize, in_flight: usize) -> PreloadPlan {
        PreloadPlan {
            ahead,
            behind,
            in_flight,
        }
    }

    #[test]
    fn network_plan_starts_conservative() {
        let plan = PreloadPlan::network(None, None);
        assert_eq!(plan, preload_plan(1, 0, 1));
        assert_eq!(preload_offsets(true, 1, plan, None), vec![1]);
        assert_eq!(preload_offsets(true, 4, plan, None), vec![1]);
    }

    #[test]
    fn network_plan_keeps_one_each_side_until_a_decode_is_measured() {
        assert_eq!(
            PreloadPlan::network(Some(100.0), None),
            preload_plan(1, 1, 2)
        );
        assert_eq!(
            PreloadPlan::network(Some(300.0), None),
            preload_plan(1, 0, 1)
        );
    }

    #[test]
    fn network_plan_widens_and_narrows_with_measured_cost() {
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(fast, preload_plan(2, 2, 3));
        // Extended mode looks two ahead each way, forward before backward.
        assert_eq!(preload_offsets(true, 4, fast, None), vec![1, -1, 2, -2]);
        // Adjacent mode still only looks one image away.
        assert_eq!(preload_offsets(true, 1, fast, None), vec![1, -1]);

        let moderate = PreloadPlan::network(Some(150.0), Some(600.0));
        assert_eq!(moderate, preload_plan(1, 1, 2));
        assert_eq!(preload_offsets(true, 4, moderate, None), vec![1, -1]);

        let slow = PreloadPlan::network(Some(300.0), Some(2_000.0));
        assert_eq!(slow, preload_plan(1, 0, 1));
        assert_eq!(preload_offsets(true, 4, slow, None), vec![1]);
    }

    #[test]
    fn local_preload_checks_both_directions() {
        assert_eq!(
            preload_offsets(false, 1, PreloadPlan::local(1), None),
            vec![-1, 1]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), None),
            vec![-4, -3, -2, -1, 1, 2, 3, 4]
        );
    }

    #[test]
    fn slideshow_preloads_only_the_travel_direction() {
        // Forward slideshow: keep the ahead side, drop the side just left.
        assert_eq!(
            preload_offsets(false, 1, PreloadPlan::local(1), Some(1)),
            vec![1]
        );
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(1)),
            vec![1, 2, 3, 4]
        );
        // Reversed slideshow mirrors it.
        assert_eq!(
            preload_offsets(false, 4, PreloadPlan::local(4), Some(-1)),
            vec![-4, -3, -2, -1]
        );
        // Network shares are filtered the same way.
        let fast = PreloadPlan::network(Some(100.0), Some(300.0));
        assert_eq!(preload_offsets(true, 4, fast, Some(1)), vec![1, 2]);
        assert_eq!(preload_offsets(true, 4, fast, Some(-1)), vec![-1, -2]);
    }

    #[test]
    fn preload_decode_ewma_smooths_the_measurement() {
        let mut service = DocumentService::default();
        service.record_preload_decode(std::time::Duration::from_millis(100));
        assert_eq!(service.preload_decode_ms, Some(100.0));
        service.record_preload_decode(std::time::Duration::from_millis(200));
        let value = service.preload_decode_ms.unwrap();
        assert!((value - 130.0).abs() < 0.001);
    }

    #[test]
    fn preload_probe_ewma_smooths_the_measurement() {
        let mut service = DocumentService::default();
        service.record_preload_probe(std::time::Duration::from_millis(100));
        assert_eq!(service.preload_probe_ms, Some(100.0));
        service.record_preload_probe(std::time::Duration::from_millis(200));
        let value = service.preload_probe_ms.unwrap();
        assert!((value - 130.0).abs() < 0.001);
    }
}
